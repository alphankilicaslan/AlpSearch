#![windows_subsystem = "windows"]
//! AlpSearch - Windows Arama yerine anlık NTFS arama başlatıcısı.
mod apps;
mod calc;
mod index;
mod search;
mod settings;
mod text;
mod ui;

pub use alp_common::wide;
use alp_common::{autostart, elevation, single_instance, tray, update};
use settings::{History, Settings};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Console::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const APP: &str = "AlpSearch";

pub static HISTORY: LazyLock<Mutex<History>> = LazyLock::new(|| Mutex::new(History::load()));
pub static SETTINGS: LazyLock<Mutex<Settings>> = LazyLock::new(|| Mutex::new(Settings::load()));
static ELEVATED: AtomicBool = AtomicBool::new(false);
static WIN_S: AtomicBool = AtomicBool::new(false);
static WIN_DOWN: AtomicBool = AtomicBool::new(false);
static S_SWALLOWED: AtomicBool = AtomicBool::new(false);
static HOOK: AtomicIsize = AtomicIsize::new(0);
static TRAY: OnceLock<tray::TrayHandle> = OnceLock::new();
static LAST_SNAPSHOT: AtomicU64 = AtomicU64::new(0);

pub fn log_info(cat: &str, msg: &str) {
    alp_common::log::info(cat, msg);
}
pub fn log_warn(cat: &str, msg: &str) {
    alp_common::log::warn(cat, msg);
}
pub fn toast(title: &str, body: &str) {
    alp_common::toast::show(title, body, None);
}

// ------------------------------------------------------------------ CLI yardımcıları
fn attach_console() {
    unsafe {
        let ok = |h: &windows::core::Result<HANDLE>| h.as_ref().map(|h| !h.is_invalid() && !h.0.is_null()).unwrap_or(false);
        let cur = GetStdHandle(STD_OUTPUT_HANDLE);
        if ok(&cur) {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_ok() {
            let out = CreateFileW(w!("CONOUT$"), 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None);
            if let Ok(h) = out {
                let _ = SetStdHandle(STD_OUTPUT_HANDLE, h);
                let _ = SetStdHandle(STD_ERROR_HANDLE, h);
            }
        }
    }
}

fn mem_mb() -> (f64, f64) {
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS::default();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
        (c.WorkingSetSize as f64 / 1048576.0, c.PeakWorkingSetSize as f64 / 1048576.0)
    }
}

fn arg_after(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a.eq_ignore_ascii_case(flag)).and_then(|i| args.get(i + 1).cloned())
}

fn cli_index_test(args: &[String]) {
    attach_console();
    let elevated = elevation::is_elevated();
    let drive = arg_after(args, "--index-test").filter(|d| d.len() >= 2 && d.as_bytes()[1] == b':').unwrap_or_else(|| "C:".into());
    let letter = drive.chars().next().unwrap_or('C').to_ascii_uppercase();
    let excl = index::Excl::from(&Settings::load());
    let ntfs = index::fixed_drives().iter().any(|d| d.letter == letter && d.ntfs);
    let t = std::time::Instant::now();
    let (vol, mode) = if elevated && ntfs {
        match index::build_mft(letter, &excl) {
            Ok(v) => (v, "NTFS MFT (yönetici)"),
            Err(e) => {
                println!("MFT hatası: {e}; yürüyüşe düşülüyor");
                (index::build_walk(&format!("{letter}:\\"), &excl), "Dizin yürüyüşü (yedek)")
            }
        }
    } else {
        (index::build_walk(&format!("{letter}:\\"), &excl), "Dizin yürüyüşü (yönetici değil)")
    };
    let ms = t.elapsed().as_millis();
    let (ws, peak) = mem_mb();
    println!("Mod: {mode}");
    println!("Sürücü: {letter}:  Öğe sayısı: {}", text::fmt_num(vol.len() as u64));
    println!("Süre: {ms} ms");
    println!("Bellek (çalışma kümesi): {ws:.1} MB  zirve: {peak:.1} MB  arena: {:.1} MB", vol.data.len() as f64 / 1048576.0);
    if vol.len() > 0 {
        println!("Örnek: {}", vol.path(vol.len() / 2));
    }
}

fn cli_query(args: &[String]) {
    attach_console();
    let q = arg_after(args, "--query").unwrap_or_default();
    let elevated = elevation::is_elevated();
    let t = std::time::Instant::now();
    if let Some((_m, vols)) = index::load_snapshot() {
        if let Ok(mut l) = index::INDEX.volumes.write() {
            for v in vols {
                l.push(std::sync::Arc::new(std::sync::RwLock::new(v)));
            }
        }
        println!("Dizin anlık görüntüden yüklendi: {} öğe ({} ms)", text::fmt_num(index::total_count()), t.elapsed().as_millis());
    } else {
        println!("Anlık görüntü yok; dizin kuruluyor ({})...", if elevated { "NTFS MFT" } else { "dizin yürüyüşü" });
        let excl = index::Excl::from(&Settings::load());
        for d in index::fixed_drives() {
            let v = if elevated && d.ntfs { index::build_mft(d.letter, &excl).unwrap_or_else(|_| index::build_walk(&format!("{}:\\", d.letter), &excl)) } else { index::build_walk(&format!("{}:\\", d.letter), &excl) };
            if let Ok(mut l) = index::INDEX.volumes.write() {
                l.push(std::sync::Arc::new(std::sync::RwLock::new(v)));
            }
        }
        println!("Dizin hazır: {} öğe ({} ms)", text::fmt_num(index::total_count()), t.elapsed().as_millis());
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    apps::refresh_blocking();
    let cur = AtomicU64::new(1);
    for round in 1..=2 {
        let t = std::time::Instant::now();
        let r = search::run_query(&q, 1, &cur);
        let us = t.elapsed().as_micros();
        if round == 2 {
            println!("Sorgu \"{q}\": {} sonuç, {:.2} ms (ikinci/sıcak çalıştırma)", r.len(), us as f64 / 1000.0);
            for (i, it) in r.iter().take(20).enumerate() {
                let tag = match it.kind {
                    search::Kind::Calc => "HESAP",
                    search::Kind::App => "UYG",
                    search::Kind::Uwp => "STORE",
                    search::Kind::Setting => "AYAR",
                    search::Kind::File => "DOSYA",
                    search::Kind::Dir => "KLASÖR",
                };
                println!("{:>2}. [{tag}] {}  —  {}", i + 1, it.title, if it.kind == search::Kind::Calc { it.sub.clone() } else { it.path.clone() });
            }
        } else {
            println!("Sorgu ilk çalıştırma: {:.2} ms", us as f64 / 1000.0);
        }
    }
}

// ------------------------------------------------------------------ otomatik başlatma / yönetici modu
fn task_exists() -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("schtasks.exe").args(["/Query", "/TN", APP]).creation_flags(0x0800_0000).output().map(|o| o.status.success()).unwrap_or(false)
}

fn apply_autostart_inner(s: &Settings) -> alp_common::Result<()> {
    match (s.autostart, s.admin_mode) {
        (true, true) => {
            autostart::install_logon_task(APP, "--background", true)?;
            let _ = autostart::set_run_key(APP, false, "");
        }
        (true, false) => {
            let _ = autostart::remove_logon_task(APP);
            autostart::set_run_key(APP, true, "--background")?;
        }
        (false, _) => {
            let _ = autostart::remove_logon_task(APP);
            let _ = autostart::set_run_key(APP, false, "");
        }
    }
    Ok(())
}

fn apply_autostart() -> alp_common::Result<()> {
    let s = SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if ELEVATED.load(Ordering::SeqCst) || !(s.admin_mode || task_exists()) {
        return apply_autostart_inner(&s);
    }
    elevation::relaunch_elevated("--admin-setup apply")?;
    let ok = task_exists() == (s.autostart && s.admin_mode);
    if ok { Ok(()) } else { Err("Yönetici işlemi tamamlanamadı".into()) }
}

fn sc(args: &[&str]) -> String {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("sc.exe").args(args).creation_flags(0x0800_0000).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

fn wsearch_apply(disable: bool) {
    let mut s = Settings::load();
    if disable {
        let q = sc(&["qc", "WSearch"]);
        let prev = if q.contains("DELAYED") && q.contains("AUTO_START") {
            "delayed-auto"
        } else if q.contains("AUTO_START") {
            "auto"
        } else if q.contains("DEMAND_START") {
            "demand"
        } else if q.contains("DISABLED") {
            "disabled"
        } else {
            "delayed-auto"
        };
        if !s.wsearch_disabled {
            s.wsearch_prev_start = Some(prev.to_string());
        }
        sc(&["stop", "WSearch"]);
        sc(&["config", "WSearch", "start=", "disabled"]);
        s.wsearch_disabled = true;
    } else {
        let prev = s.wsearch_prev_start.clone().unwrap_or_else(|| "delayed-auto".into());
        sc(&["config", "WSearch", "start=", &prev]);
        if prev != "disabled" {
            sc(&["start", "WSearch"]);
        }
        s.wsearch_disabled = false;
    }
    s.save();
}

fn restart_into_mode(admin: bool) {
    use std::os::windows::process::CommandExt;
    if admin && !ELEVATED.load(Ordering::SeqCst) {
        let _ = std::process::Command::new("cmd.exe").args(["/c", &format!("ping -n 3 127.0.0.1 >nul & schtasks /Run /TN {APP}")]).creation_flags(0x0800_0000 | 0x0000_0008).spawn();
        quit();
    } else if !admin && ELEVATED.load(Ordering::SeqCst) {
        let exe = alp_common::paths::exe_path();
        let _ = elevation::shell_execute_unelevated(&exe.to_string_lossy(), "--background --restarted", None);
        quit();
    }
}

// ------------------------------------------------------------------ tepsi
fn tray_items() -> Vec<tray::TrayItem> {
    let s = SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    vec![
        tray::TrayItem::new(1, &format!("Ara ({})", s.hotkey), false),
        tray::TrayItem::separator(),
        tray::TrayItem::new(2, "Win+S kısayolunu devral", s.win_s),
        tray::TrayItem::new(3, "Yönetici modu (NTFS hızlı dizin)", s.admin_mode),
        tray::TrayItem::new(4, "Hariç tutulan klasörler…", false),
        tray::TrayItem::new(5, "Dizini yeniden oluştur", false),
        tray::TrayItem::new(6, "Başlangıçta çalıştır", s.autostart),
        tray::TrayItem::new(10, "Windows Arama hizmetini kapat (WSearch)", s.wsearch_disabled),
        tray::TrayItem::separator(),
        tray::TrayItem::new(7, "Güncellemeleri denetle", false),
        tray::TrayItem::new(8, &format!("Sürüm {VERSION}"), false),
        tray::TrayItem::separator(),
        tray::TrayItem::new(9, "Çıkış", false),
    ]
}

fn refresh_tray() {
    if let Some(t) = TRAY.get() {
        t.set_items(tray_items());
    }
}

fn save_settings(f: impl FnOnce(&mut Settings)) {
    let mut s = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut s);
    s.save();
    drop(s);
    refresh_tray();
}

fn pick_folder(owner: HWND) -> Option<String> {
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS).ok()?;
        dlg.SetTitle(w!("Aramadan hariç tutulacak klasörü seçin")).ok()?;
        dlg.Show(Some(owner)).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

fn handle_cmd(id: usize) {
    let hw = ui::hwnd();
    match id {
        1 => ui::toggle(1),
        2 => {
            let on = !SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).win_s;
            save_settings(|s| s.win_s = on);
            WIN_S.store(on, Ordering::SeqCst);
            toast(APP, if on { "Win+S artık AlpSearch'i açıyor" } else { "Win+S Windows'a geri verildi" });
        }
        3 => {
            let (new, prev) = {
                let s = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
                (!s.admin_mode, (s.admin_mode, s.autostart))
            };
            save_settings(|s| {
                s.admin_mode = new;
                if new {
                    s.autostart = true;
                }
            });
            match apply_autostart() {
                Ok(()) => {
                    toast(APP, if new { "Yönetici modu etkin; yeniden başlatılıyor" } else { "Yönetici modu kapatıldı" });
                    restart_into_mode(new);
                }
                Err(e) => {
                    log_warn("admin", &format!("yönetici modu değiştirilemedi: {e}"));
                    save_settings(|s| {
                        s.admin_mode = prev.0;
                        s.autostart = prev.1;
                    });
                    toast(APP, "Yönetici izni verilmedi; değişiklik yapılmadı");
                }
            }
        }
        4 => {
            let r = unsafe {
                let t = wide("Evet: klasör ekle / kaldır\nHayır: ayar dosyasını aç (ad desenlerini düzenle)\nİptal: vazgeç");
                MessageBoxW(Some(hw), PCWSTR(t.as_ptr()), w!("Hariç tutulan klasörler"), MB_YESNOCANCEL | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND)
            };
            if r == IDYES {
                if let Some(p) = pick_folder(hw) {
                    let p = p.trim_end_matches('\\').to_string();
                    let mut added = true;
                    save_settings(|s| {
                        if let Some(i) = s.exclude_folders.iter().position(|f| f.eq_ignore_ascii_case(&p)) {
                            s.exclude_folders.remove(i);
                            added = false;
                        } else {
                            s.exclude_folders.push(p.clone());
                        }
                    });
                    toast(APP, if added { "Klasör hariç tutuldu; dizin yenileniyor" } else { "Klasör artık dizinde; dizin yenileniyor" });
                    index::rebuild_all(ELEVATED.load(Ordering::SeqCst));
                }
            } else if r == IDNO {
                let p = settings::data_dir().join("settings.json");
                let _ = elevation::shell_execute_unelevated(&p.to_string_lossy(), "", None);
            }
        }
        5 => {
            toast(APP, "Dizin yeniden oluşturuluyor…");
            index::rebuild_all(ELEVATED.load(Ordering::SeqCst));
        }
        6 => {
            let new = !SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).autostart;
            save_settings(|s| {
                s.autostart = new;
                if !new {
                    s.admin_mode = false;
                }
            });
            match apply_autostart() {
                Ok(()) => toast(APP, if new { "Başlangıçta çalışacak" } else { "Başlangıçta çalışmayacak" }),
                Err(_) => toast(APP, "Başlangıç ayarı değiştirilemedi"),
            }
        }
        7 => check_updates(true),
        8 => toast(APP, &format!("AlpSearch {VERSION}")),
        9 => quit(),
        10 => {
            let disable = !SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).wsearch_disabled;
            if ELEVATED.load(Ordering::SeqCst) {
                wsearch_apply(disable);
            } else {
                let _ = elevation::relaunch_elevated(if disable { "--admin-setup wsearch-off" } else { "--admin-setup wsearch-on" });
            }
            let fresh = Settings::load();
            let done = fresh.wsearch_disabled == disable;
            *SETTINGS.lock().unwrap_or_else(|e| e.into_inner()) = fresh;
            refresh_tray();
            toast(APP, if !done { "Yönetici izni verilmedi; WSearch değişmedi" } else if disable { "Windows Arama hizmeti kapatıldı" } else { "Windows Arama hizmeti geri açıldı" });
        }
        _ => {}
    }
}

fn check_updates(verbose: bool) {
    let _ = std::thread::Builder::new().name("alp-update".into()).spawn(move || match update::check("alpsearch", VERSION) {
        Some(info) => {
            toast(APP, &format!("Yeni sürüm {} indiriliyor…", info.latest_version));
            match update::apply_self_update(&info, true) {
                Ok(true) => std::process::exit(0),
                _ => toast(APP, "Güncelleme uygulanamadı"),
            }
        }
        None => {
            if verbose {
                toast(APP, &format!("Güncelsiniz (sürüm {VERSION})"));
            }
        }
    });
}

pub fn quit() {
    index::INDEX.stop.store(true, Ordering::SeqCst);
    let h = HOOK.swap(0, Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(h as *mut _));
        }
    }
    if index::INDEX.dirty.load(Ordering::SeqCst) {
        index::save_snapshot();
    }
    if let Some(t) = TRAY.get() {
        t.remove();
    }
    std::process::exit(0);
}

/// ui.rs pencere yordamından önce çağrılır.
pub fn main_message(msg: u32, wp: WPARAM) -> Option<LRESULT> {
    match msg {
        WM_HOTKEY => {
            ui::toggle(0);
            Some(LRESULT(0))
        }
        ui::WM_CMD => {
            // UAC/hizmet işlemleri ileti döngüsünü (ve düşük düzey klavye kancasını) bloklamasın.
            if matches!(wp.0, 3 | 6 | 10) {
                let id = wp.0;
                let _ = std::thread::Builder::new().name("alp-cmd".into()).spawn(move || {
                    unsafe {
                        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                    }
                    handle_cmd(id);
                });
            } else {
                handle_cmd(wp.0);
            }
            Some(LRESULT(0))
        }
        _ => None,
    }
}

// ------------------------------------------------------------------ Win+S kancası
unsafe extern "system" fn ll_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
            if k.flags.0 & 0x10 == 0 {
                let down = wp.0 as u32 == WM_KEYDOWN || wp.0 as u32 == WM_SYSKEYDOWN;
                let up = wp.0 as u32 == WM_KEYUP || wp.0 as u32 == WM_SYSKEYUP;
                match k.vkCode {
                    0x5B | 0x5C => {
                        if down {
                            WIN_DOWN.store(true, Ordering::SeqCst);
                        } else if up {
                            WIN_DOWN.store(false, Ordering::SeqCst);
                        }
                    }
                    0x53 if WIN_S.load(Ordering::SeqCst) => {
                        let mod_down = |vk: VIRTUAL_KEY| (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0;
                        // Önbellek yerine gerçek tuş durumu: Win+L gibi durumlarda "Win bırakıldı" olayı kaçabilir.
                        let win_now = mod_down(VK_LWIN) || mod_down(VK_RWIN);
                        if !win_now {
                            WIN_DOWN.store(false, Ordering::SeqCst);
                        }
                        if down && win_now {
                            if !mod_down(VK_CONTROL) && !mod_down(VK_MENU) && !mod_down(VK_SHIFT) {
                                if !S_SWALLOWED.swap(true, Ordering::SeqCst) {
                                    // Başlat menüsünün Win bırakılınca açılmasını engelle.
                                    let mk = |flags: KEYBD_EVENT_FLAGS| INPUT {
                                        r#type: INPUT_KEYBOARD,
                                        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
                                    };
                                    let inp = [mk(KEYBD_EVENT_FLAGS(0)), mk(KEYEVENTF_KEYUP)];
                                    SendInput(&inp, std::mem::size_of::<INPUT>() as i32);
                                    ui::post(ui::WM_TOGGLE, 0);
                                }
                                return LRESULT(1);
                            }
                        } else if up && S_SWALLOWED.swap(false, Ordering::SeqCst) {
                            return LRESULT(1);
                        }
                    }
                    _ => {}
                }
            }
        }
        CallNextHookEx(None, code, wp, lp)
    }
}

fn install_hook() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_proc), Some(hinst.into()), 0) {
            Ok(h) => HOOK.store(h.0 as isize, Ordering::SeqCst),
            Err(e) => log_warn("hook", &format!("klavye kancası kurulamadı: {e}")),
        }
    }
}

fn parse_hotkey(s: &str) -> (HOT_KEY_MODIFIERS, u32) {
    let mut m = MOD_NOREPEAT;
    let mut vk = 0x20u32;
    for p in s.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        match p.as_str() {
            "alt" => m |= MOD_ALT,
            "ctrl" | "control" => m |= MOD_CONTROL,
            "shift" => m |= MOD_SHIFT,
            "win" => m |= MOD_WIN,
            "space" | "boşluk" => vk = 0x20,
            x if x.len() == 1 => vk = x.as_bytes()[0].to_ascii_uppercase() as u32,
            x if x.starts_with('f') && x[1..].parse::<u32>().is_ok() => vk = 0x6F + x[1..].parse::<u32>().unwrap_or(1),
            _ => {}
        }
    }
    (m, vk)
}

// ------------------------------------------------------------------ uygulama
fn run_app(args: &[String]) {
    let background = args.iter().any(|a| a.eq_ignore_ascii_case("--background"));
    let restarted = args.iter().any(|a| a.eq_ignore_ascii_case("--restarted"));
    alp_common::log::install_crash_guard("AlpSearch", APP);
    // Çökerse arka planda kendini yeniden başlatır (pencere açmadan).
    alp_common::log::set_restart_on_crash("--background");
    let mut guard = single_instance::acquire(APP);
    if guard.is_none() && restarted {
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            guard = single_instance::acquire(APP);
            if guard.is_some() {
                break;
            }
        }
    }
    let Some(_guard) = guard else {
        if !background {
            single_instance::send_to_running(APP, "show");
        }
        return;
    };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let elevated = elevation::is_elevated();
    ELEVATED.store(elevated, Ordering::SeqCst);
    log_info("app", &format!("AlpSearch {VERSION} başladı (yönetici: {elevated})"));
    let s = SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    WIN_S.store(s.win_s, Ordering::SeqCst);

    index::start(elevated);
    apps::refresh();
    let Some(hw) = ui::create(s.mica) else {
        log_warn("app", "pencere oluşturulamadı");
        return;
    };

    // Kısayol
    let (m, vk) = parse_hotkey(&s.hotkey);
    unsafe {
        if RegisterHotKey(Some(hw), 1, m, vk).is_err() {
            log_warn("hotkey", &format!("{} kaydedilemedi (başka uygulama kullanıyor olabilir)", s.hotkey));
            toast(APP, &format!("{} başka bir uygulama tarafından kullanılıyor", s.hotkey));
        }
    }
    install_hook();

    // Tepsi
    let tip = if elevated { format!("AlpSearch {VERSION} — NTFS hızlı mod") } else { format!("AlpSearch {VERSION} — standart mod (hızlı NTFS dizini için tepsi menüsünden Yönetici modunu açın)") };
    let h = tray::spawn(&tip, tray_items(), |ev| match ev {
        tray::TrayEvent::LeftClick | tray::TrayEvent::DoubleClick => ui::post(ui::WM_TOGGLE, 0),
        tray::TrayEvent::Menu(id) => ui::post(ui::WM_CMD, id as usize),
    });
    if let Some(h) = h {
        let _ = TRAY.set(h);
    }

    single_instance::listen(APP, |msg| {
        if let Some(q) = msg.strip_prefix("query:") {
            if let Ok(mut p) = ui::PENDING_QUERY.lock() {
                *p = Some(q.to_string());
            }
        }
        ui::post(ui::WM_TOGGLE, 1);
    });

    // Bakım iş parçacığı: anlık görüntü + uygulama listesi
    let _ = std::thread::Builder::new().name("alp-maint".into()).spawn(move || {
        let mut ticks = 0u64;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(30));
            if index::INDEX.stop.load(Ordering::SeqCst) {
                break;
            }
            ticks += 1;
            if index::INDEX.dirty.load(Ordering::SeqCst) && index::INDEX.building.load(Ordering::SeqCst) == 0 {
                let now = text::now_secs();
                if now.saturating_sub(LAST_SNAPSHOT.load(Ordering::SeqCst)) > 300 || LAST_SNAPSHOT.load(Ordering::SeqCst) == 0 {
                    LAST_SNAPSHOT.store(now, Ordering::SeqCst);
                    index::save_snapshot();
                }
            }
            if ticks % 30 == 0 {
                apps::refresh();
            }
            if !ui::is_visible() && index::INDEX.building.load(Ordering::SeqCst) == 0 {
                // Boştayken çalışma kümesini küçült (RAM kullanımı düşük görünsün).
                unsafe {
                    let _ = EmptyWorkingSet(GetCurrentProcess());
                }
            }
        }
    });

    // Sürekli açık kalan uygulama: açılışta ve 6 saatte bir güncelleme denetimi (oyun sırasında uygulanmaz).
    std::thread::spawn(|| loop {
        update::spawn_auto_update("alpsearch", VERSION, true);
        std::thread::sleep(std::time::Duration::from_secs(6 * 3600));
    });

    if !background {
        ui::post(ui::WM_TOGGLE, 1);
    }

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    quit();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a.eq_ignore_ascii_case(f));
    if has("--version") {
        attach_console();
        println!("AlpSearch {VERSION}");
        return;
    }
    if has("--index-test") {
        cli_index_test(&args);
        return;
    }
    if has("--query") {
        cli_query(&args);
        return;
    }
    if let Some(a) = arg_after(&args, "--admin-setup") {
        let s = Settings::load();
        match a.as_str() {
            "apply" => {
                let _ = apply_autostart_inner(&s);
            }
            "wsearch-off" => wsearch_apply(true),
            "wsearch-on" => wsearch_apply(false),
            _ => {}
        }
        return;
    }
    if has("--install") || has("--uninstall") {
        attach_console();
        let install = has("--install");
        ELEVATED.store(elevation::is_elevated(), Ordering::SeqCst);
        save_settings(|s| s.autostart = install);
        if !install {
            save_settings(|s| s.admin_mode = false);
        }
        match apply_autostart() {
            Ok(()) => println!("{}", if install { "Başlangıçta çalışacak şekilde kaydedildi." } else { "Başlangıç kaydı kaldırıldı." }),
            Err(e) => println!("Başarısız: {e}"),
        }
        if !install && Settings::load().wsearch_disabled {
            println!("Not: Windows Arama (WSearch) hizmeti kapalı; tepsi menüsünden geri açabilirsiniz.");
        }
        return;
    }
    run_app(&args);
}
