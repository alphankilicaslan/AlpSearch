//! Win32 + GDI arayüzü: kenarlıksız, ortalanmış arama penceresi (süreç bellekte kalır, gizlenir/gösterilir).
use crate::search::{Kind, ResultItem};
use crate::text::{fmt_date, fmt_size};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

pub const WM_TOGGLE: u32 = WM_APP + 10; // wParam: 0 değiştir, 1 göster, 2 gizle
pub const WM_RESULTS: u32 = WM_APP + 12;
pub const WM_ICON: u32 = WM_APP + 13;
pub const WM_CMD: u32 = WM_APP + 14; // wParam = tepsi komut kimliği
pub const WM_STATUS: u32 = WM_APP + 15;

const EM_SETSEL: u32 = 0x00B1;
const EM_GETSEL: u32 = 0x00B0;
const W96: i32 = 700;
const HEAD: i32 = 64;
const ROW_H: i32 = 52;
const MAX_ROWS: usize = 8;
const FOOT_H: i32 = 32;

const BG: u32 = rgb(32, 32, 38);
const BG_FOOT: u32 = rgb(26, 26, 31);
const FG: u32 = rgb(240, 240, 244);
const FG_SUB: u32 = rgb(150, 150, 162);
const SEL: u32 = rgb(58, 60, 76);
const ACCENT: u32 = rgb(96, 165, 250);
const LINE: u32 = rgb(58, 58, 66);

const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
static HWND_EDIT: AtomicIsize = AtomicIsize::new(0);
pub static CUR_GEN: AtomicU64 = AtomicU64::new(0);
pub static BLOCK_DEACTIVATE: AtomicBool = AtomicBool::new(false);
static QTX: OnceLock<Sender<(u64, String)>> = OnceLock::new();
static RESULTS: Mutex<Option<(u64, Vec<ResultItem>)>> = Mutex::new(None);
static ICON_TX: OnceLock<Sender<(String, String, i32)>> = OnceLock::new();
static ICONS_READY: Mutex<Vec<(String, isize)>> = Mutex::new(Vec::new());
pub static PENDING_QUERY: Mutex<Option<String>> = Mutex::new(None);

pub fn hwnd() -> HWND {
    HWND(HWND_MAIN.load(Ordering::SeqCst) as *mut _)
}
fn edit() -> HWND {
    HWND(HWND_EDIT.load(Ordering::SeqCst) as *mut _)
}
pub fn post(msg: u32, wp: usize) {
    let h = HWND_MAIN.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), msg, WPARAM(wp), LPARAM(0));
        }
    }
}

struct Ui {
    dpi: u32,
    results: Vec<ResultItem>,
    sel: usize,
    scroll: usize,
    has_query: bool,
    f_title: HFONT,
    f_sub: HFONT,
    f_small: HFONT,
    f_icon: HFONT,
    f_edit: HFONT,
    br_edit: HBRUSH,
    icons: HashMap<String, HBITMAP>,
    requested: HashSet<String>,
    footer: String,
    mica: bool,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|u| u.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

impl Ui {
    fn s(&self, v: i32) -> i32 {
        v * self.dpi as i32 / 96
    }
    fn rows(&self) -> usize {
        self.results.len().min(MAX_ROWS)
    }
    fn list_h(&self) -> i32 {
        if self.rows() > 0 {
            self.rows() as i32 * ROW_H + 8
        } else if self.has_query {
            44
        } else {
            0
        }
    }
    fn total_h(&self) -> i32 {
        self.s(HEAD + self.list_h() + FOOT_H)
    }
    fn make_fonts(&mut self) {
        unsafe {
            for f in [self.f_title, self.f_sub, self.f_small, self.f_icon, self.f_edit] {
                if !f.is_invalid() {
                    let _ = DeleteObject(f.into());
                }
            }
            let mk = |px: i32, weight: i32, face: PCWSTR| {
                CreateFontW(-(px * self.dpi as i32 / 96), 0, 0, 0, weight, 0, 0, 0, FONT_CHARSET(1), FONT_OUTPUT_PRECISION(0), FONT_CLIP_PRECISION(0), CLEARTYPE_QUALITY, 0, face)
            };
            self.f_title = mk(16, 400, w!("Segoe UI"));
            self.f_sub = mk(12, 400, w!("Segoe UI"));
            self.f_small = mk(12, 400, w!("Segoe UI"));
            self.f_icon = mk(20, 400, w!("Segoe Fluent Icons"));
            self.f_edit = mk(22, 400, w!("Segoe UI"));
        }
    }
}

// ------------------------------------------------------------------ oluşturma
pub fn create(mica: bool) -> Option<HWND> {
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let class = w!("AlpSearchWnd");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            hIcon: LoadIconW(Some(hinst.into()), PCWSTR(1 as *const u16)).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, class, w!("AlpSearch"), WS_POPUP | WS_CLIPCHILDREN, 0, 0, W96, 120, None, None, Some(hinst.into()), None).ok()?;
        HWND_MAIN.store(hwnd.0 as isize, Ordering::SeqCst);
        let ed = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), w!(""), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32), 56, 16, 600, 32, Some(hwnd), Some(HMENU(100 as *mut _)), Some(hinst.into()), None).ok()?;
        HWND_EDIT.store(ed.0 as isize, Ordering::SeqCst);
        let _ = SetWindowSubclass(ed, Some(edit_proc), 1, 0);
        let cue = crate::wide("Uygulama, dosya, klasör veya ayar ara…");
        SendMessageW(ed, 0x1501, Some(WPARAM(1)), Some(LPARAM(cue.as_ptr() as isize)));

        let dpi = GetDpiForWindow(hwnd).max(96);
        let mut ui = Ui {
            dpi,
            results: Vec::new(),
            sel: 0,
            scroll: 0,
            has_query: false,
            f_title: HFONT::default(),
            f_sub: HFONT::default(),
            f_small: HFONT::default(),
            f_icon: HFONT::default(),
            f_edit: HFONT::default(),
            br_edit: CreateSolidBrush(COLORREF(if mica { 0 } else { BG })),
            icons: HashMap::new(),
            requested: HashSet::new(),
            footer: String::new(),
            mica,
        };
        ui.make_fonts();
        SendMessageW(ed, WM_SETFONT, Some(WPARAM(ui.f_edit.0 as usize)), Some(LPARAM(1)));
        UI.with(|u| *u.borrow_mut() = Some(ui));

        let one: i32 = 1;
        let corner: i32 = 2;
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(20), &one as *const _ as *const _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(33), &corner as *const _ as *const _, 4);
        let border: u32 = LINE;
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(34), &border as *const _ as *const _, 4);
        if mica {
            let bt: i32 = 3;
            let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(38), &bt as *const _ as *const _, 4);
            let m = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &m);
        }
        layout(hwnd, false);
        spawn_worker();
        spawn_icon_loader();
        Some(hwnd)
    }
}

fn spawn_worker() {
    let (tx, rx) = channel::<(u64, String)>();
    let _ = QTX.set(tx);
    let _ = std::thread::Builder::new().name("alp-search".into()).spawn(move || {
        while let Ok((mut g, mut t)) = rx.recv() {
            while let Ok(n) = rx.try_recv() {
                g = n.0;
                t = n.1;
            }
            if CUR_GEN.load(Ordering::SeqCst) != g {
                continue;
            }
            let r = crate::search::run_query(&t, g, &CUR_GEN);
            if CUR_GEN.load(Ordering::SeqCst) == g {
                if let Ok(mut s) = RESULTS.lock() {
                    *s = Some((g, r));
                }
                post(WM_RESULTS, 0);
            }
        }
    });
}

fn spawn_icon_loader() {
    let (tx, rx) = channel::<(String, String, i32)>();
    let _ = ICON_TX.set(tx);
    let _ = std::thread::Builder::new().name("alp-icons".into()).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        while let Ok((key, path, size)) = rx.recv() {
            let wp = crate::wide(&path);
            let bmp = (|| -> Option<HBITMAP> {
                let f: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(wp.as_ptr()), None).ok()?;
                f.GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK).ok()
            })();
            if let Ok(mut v) = ICONS_READY.lock() {
                v.push((key, bmp.map(|b| b.0 as isize).unwrap_or(0)));
            }
            post(WM_ICON, 0);
        }
    });
}

fn layout(hwnd: HWND, keep_pos: bool) {
    let Some((h, wpx, s16, s56, s18)) = with(|ui| (ui.total_h(), ui.s(W96), ui.s(16), ui.s(56), ui.s(18))) else { return };
    unsafe {
        let ed = edit();
        let ew = wpx - s56 - ui_s(20);
        let eh = ui_s(34);
        let _ = (s16, s18);
        let _ = MoveWindow(ed, s56, (ui_s(HEAD) - eh) / 2, ew, eh, true);
        let mut flags = SWP_NOACTIVATE | SWP_NOZORDER;
        if keep_pos {
            flags |= SWP_NOMOVE;
        }
        let _ = SetWindowPos(hwnd, None, 0, 0, wpx, h, flags | SWP_NOMOVE);
    }
}

fn ui_s(v: i32) -> i32 {
    with(|ui| ui.s(v)).unwrap_or(v)
}

// ------------------------------------------------------------------ göster / gizle
pub fn is_visible() -> bool {
    unsafe { IsWindowVisible(hwnd()).as_bool() }
}

pub fn toggle(mode: usize) {
    match mode {
        1 => show(),
        2 => hide(),
        _ => {
            if is_visible() {
                hide()
            } else {
                show()
            }
        }
    }
}

pub fn hide() {
    unsafe {
        CUR_GEN.fetch_add(1, Ordering::SeqCst);
        let _ = ShowWindow(hwnd(), SW_HIDE);
    }
}

/// DPI değişince yazı tiplerini/simgeleri yeniler; edit denetimi yazı tipini günceller.
fn apply_dpi(dpi: u32) {
    let f = with(|ui| {
        if ui.dpi == dpi {
            return None;
        }
        ui.dpi = dpi;
        ui.make_fonts();
        unsafe {
            for (_, b) in ui.icons.drain() {
                if !b.is_invalid() {
                    let _ = DeleteObject(b.into());
                }
            }
        }
        ui.requested.clear();
        Some(ui.f_edit)
    })
    .flatten();
    if let Some(f) = f {
        unsafe {
            SendMessageW(edit(), WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
        }
    }
}

pub fn show() {
    unsafe {
        let hw = hwnd();
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        apply_dpi(dx.max(96));
        with(|ui| {
            ui.results.clear();
            ui.sel = 0;
            ui.scroll = 0;
            ui.has_query = false;
        });
        layout(hw, false);
        let (wpx, hpx) = with(|ui| (ui.s(W96), ui.total_h())).unwrap_or((W96, 200));
        let wa = mi.rcWork;
        let x = wa.left + ((wa.right - wa.left) - wpx) / 2;
        let y = wa.top + (wa.bottom - wa.top) * 22 / 100;
        let _ = SetWindowPos(hw, Some(HWND_TOPMOST), x, y, wpx, hpx, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let pend = PENDING_QUERY.lock().ok().and_then(|mut p| p.take());
        let txt = crate::wide(pend.as_deref().unwrap_or(""));
        let _ = SetWindowTextW(edit(), PCWSTR(txt.as_ptr()));
        force_foreground(hw);
        let _ = SetFocus(Some(edit()));
        SendMessageW(edit(), EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        let _ = SetTimer(Some(hw), 2, 1000, None);
        // Boş sorguda son kullanılanları getir.
        if pend.is_none() {
            on_text_changed();
        }
    }
}

fn force_foreground(hw: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let ft = if fg.0.is_null() { 0 } else { GetWindowThreadProcessId(fg, None) };
        let me = GetCurrentThreadId();
        let attach = ft != 0 && ft != me;
        if attach {
            let _ = AttachThreadInput(me, ft, true);
        }
        let _ = BringWindowToTop(hw);
        let _ = SetForegroundWindow(hw);
        if attach {
            let _ = AttachThreadInput(me, ft, false);
        }
    }
}

// ------------------------------------------------------------------ metin değişimi
fn edit_text() -> String {
    unsafe {
        let ed = edit();
        let n = GetWindowTextLengthW(ed);
        let mut b = vec![0u16; n as usize + 2];
        let got = GetWindowTextW(ed, &mut b);
        String::from_utf16_lossy(&b[..got.max(0) as usize])
    }
}

fn on_text_changed() {
    let t = edit_text();
    let g = CUR_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    with(|ui| ui.has_query = !t.trim().is_empty());
    if let Some(tx) = QTX.get() {
        let _ = tx.send((g, t));
    }
}

fn take_results() {
    let r = RESULTS.lock().ok().and_then(|mut s| s.take());
    let Some((g, items)) = r else { return };
    if g != CUR_GEN.load(Ordering::SeqCst) {
        return;
    }
    with(|ui| {
        ui.results = items;
        ui.sel = 0;
        ui.scroll = 0;
    });
    layout(hwnd(), true);
    unsafe {
        let _ = InvalidateRect(Some(hwnd()), None, false);
    }
}

fn take_icons() {
    let ready: Vec<(String, isize)> = ICONS_READY.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default();
    with(|ui| {
        for (k, b) in ready {
            if b != 0 {
                ui.icons.insert(k, HBITMAP(b as *mut _));
            }
        }
    });
    unsafe {
        let _ = InvalidateRect(Some(hwnd()), None, false);
    }
}

// ------------------------------------------------------------------ eylemler
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Open,
    Folder,
    Admin,
    Props,
    CopyPath,
}

fn current_item() -> Option<ResultItem> {
    with(|ui| ui.results.get(ui.sel).cloned()).flatten()
}

pub fn set_clipboard(text: &str) {
    unsafe {
        if OpenClipboard(Some(hwnd())).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        let wv = crate::wide(text);
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, wv.len() * 2) {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wv.as_ptr(), p, wv.len());
                let _ = GlobalUnlock(h);
                let _ = SetClipboardData(13, Some(HANDLE(h.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

pub fn activate(act: Act) {
    let Some(it) = current_item() else { return };
    if act == Act::CopyPath {
        set_clipboard(if it.kind == Kind::Calc { &it.path } else { &it.path });
        return;
    }
    if it.kind == Kind::Calc {
        set_clipboard(&it.path);
        hide();
        crate::toast("AlpSearch", &format!("Sonuç kopyalandı: {}", it.path));
        return;
    }
    hide();
    {
        let mut h = crate::HISTORY.lock().unwrap_or_else(|e| e.into_inner());
        h.record(&it.hist_key(), &it.title);
    }
    let _ = std::thread::Builder::new().name("alp-launch".into()).spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let is_file = matches!(it.kind, Kind::File | Kind::Dir | Kind::App);
        let r = match act {
            Act::Open => {
                let dir = if it.kind == Kind::File { it.path.rsplit_once('\\').map(|x| x.0.to_string()) } else { None };
                alp_common::elevation::shell_execute_unelevated(&it.path, &it.args, dir.as_deref())
            }
            Act::Folder if is_file => alp_common::elevation::shell_execute_unelevated("explorer.exe", &format!("/select,\"{}\"", it.path), None),
            Act::Folder => alp_common::elevation::shell_execute_unelevated(&it.path, &it.args, None),
            Act::Admin => shell_verb(&it.path, &it.args, "runas"),
            Act::Props => shell_verb(&it.path, "", "properties"),
            Act::CopyPath => Ok(()),
        };
        if let Err(e) = r {
            alp_common::log::error("launch", &format!("açılamadı: {}", it.path), Some(e.as_ref()));
            crate::toast("AlpSearch", "Öğe açılamadı");
        }
    });
}

fn shell_verb(path: &str, args: &str, verb: &str) -> alp_common::Result<()> {
    let p = crate::wide(path);
    let a = crate::wide(args);
    let v = crate::wide(verb);
    unsafe {
        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: if verb == "properties" { SEE_MASK_INVOKEIDLIST | SEE_MASK_NOCLOSEPROCESS } else { 0 },
            lpVerb: PCWSTR(v.as_ptr()),
            lpFile: PCWSTR(p.as_ptr()),
            lpParameters: if args.is_empty() { PCWSTR::null() } else { PCWSTR(a.as_ptr()) },
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut sei)?;
        if verb == "properties" {
            // Özellikler penceresi süreç sonlanana kadar canlı kalmalı: kısa bekleme.
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ edit alt sınıfı
unsafe extern "system" fn edit_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _d: usize) -> LRESULT {
    unsafe {
        let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
        let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
        let alt = GetKeyState(VK_MENU.0 as i32) < 0;
        match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = wp.0 as u16;
                match VIRTUAL_KEY(vk) {
                    VK_DOWN | VK_TAB => {
                        move_sel(1);
                        return LRESULT(0);
                    }
                    VK_UP => {
                        move_sel(-1);
                        return LRESULT(0);
                    }
                    VK_NEXT => {
                        move_sel(MAX_ROWS as i32);
                        return LRESULT(0);
                    }
                    VK_PRIOR => {
                        move_sel(-(MAX_ROWS as i32));
                        return LRESULT(0);
                    }
                    VK_RETURN => {
                        let act = if alt {
                            Act::Props
                        } else if ctrl && shift {
                            Act::Admin
                        } else if ctrl {
                            Act::Folder
                        } else {
                            Act::Open
                        };
                        activate(act);
                        return LRESULT(0);
                    }
                    VK_ESCAPE => {
                        hide();
                        return LRESULT(0);
                    }
                    VK_C if ctrl => {
                        let sel = SendMessageW(h, EM_GETSEL, None, None).0 as u32;
                        if (sel & 0xFFFF) == (sel >> 16) {
                            activate(Act::CopyPath);
                            return LRESULT(0);
                        }
                    }
                    VK_A if ctrl => {
                        SendMessageW(h, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
            WM_CHAR | WM_SYSCHAR => {
                if matches!(wp.0, 13 | 27 | 9 | 1) || (alt && wp.0 == 13) {
                    return LRESULT(0);
                }
            }
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

fn move_sel(d: i32) {
    with(|ui| {
        let n = ui.results.len();
        if n == 0 {
            return;
        }
        let cur = ui.sel as i32 + d;
        ui.sel = if d.abs() == 1 { cur.rem_euclid(n as i32) as usize } else { cur.clamp(0, n as i32 - 1) as usize };
        ensure_visible(ui);
    });
    unsafe {
        let _ = InvalidateRect(Some(hwnd()), None, false);
    }
}

fn ensure_visible(ui: &mut Ui) {
    if ui.sel < ui.scroll {
        ui.scroll = ui.sel;
    } else if ui.sel >= ui.scroll + MAX_ROWS {
        ui.scroll = ui.sel + 1 - MAX_ROWS;
    }
}

// ------------------------------------------------------------------ pencere yordamı
unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if let Some(r) = crate::main_message(msg, wp) {
            return r;
        }
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(h, &mut ps);
                with(|ui| paint(h, hdc, ui));
                let _ = EndPaint(h, &ps);
                return LRESULT(0);
            }
            WM_CTLCOLOREDIT => {
                let hdc = HDC(wp.0 as *mut _);
                SetTextColor(hdc, COLORREF(FG));
                let mica = with(|u| u.mica).unwrap_or(false);
                SetBkColor(hdc, COLORREF(if mica { 0 } else { BG }));
                if let Some(b) = with(|u| u.br_edit) {
                    return LRESULT(b.0 as isize);
                }
            }
            WM_COMMAND => {
                if (wp.0 >> 16) as u32 == 0x0300 {
                    on_text_changed();
                    return LRESULT(0);
                }
            }
            WM_ACTIVATE => {
                if (wp.0 & 0xFFFF) == 0 && !BLOCK_DEACTIVATE.load(Ordering::SeqCst) && is_visible() {
                    hide();
                }
                return LRESULT(0);
            }
            WM_TOGGLE => {
                toggle(wp.0);
                return LRESULT(0);
            }
            WM_RESULTS => {
                take_results();
                return LRESULT(0);
            }
            WM_ICON => {
                take_icons();
                return LRESULT(0);
            }
            WM_STATUS => {
                let _ = InvalidateRect(Some(h), None, false);
                return LRESULT(0);
            }
            WM_TIMER => {
                if wp.0 == 2 {
                    if !is_visible() {
                        let _ = KillTimer(Some(h), 2);
                    } else {
                        let st = crate::index::status_text();
                        let ch = with(|u| {
                            let c = u.footer != st;
                            u.footer = st;
                            c
                        })
                        .unwrap_or(false);
                        if ch {
                            let _ = InvalidateRect(Some(h), None, false);
                        }
                    }
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
                let changed = with(|ui| {
                    let idx = row_at(ui, y);
                    match idx {
                        Some(i) if i != ui.sel => {
                            ui.sel = i;
                            true
                        }
                        _ => false,
                    }
                })
                .unwrap_or(false);
                if changed {
                    let _ = InvalidateRect(Some(h), None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
                let hit = with(|ui| {
                    if let Some(i) = row_at(ui, y) {
                        ui.sel = i;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if hit {
                    activate(Act::Open);
                }
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
                with(|ui| {
                    let n = ui.results.len();
                    if n > MAX_ROWS {
                        let max = n - MAX_ROWS;
                        if delta > 0 {
                            ui.scroll = ui.scroll.saturating_sub(1);
                        } else {
                            ui.scroll = (ui.scroll + 1).min(max);
                        }
                    }
                });
                let _ = InvalidateRect(Some(h), None, false);
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                // Önerilen dikdörtgeni kullanma (boyutu biz hesaplıyoruz): yeni DPI'ya göre yeniden diz.
                apply_dpi((wp.0 & 0xFFFF) as u32);
                layout(h, true);
                let _ = InvalidateRect(Some(h), None, false);
                return LRESULT(0);
            }
            WM_CLOSE => {
                hide();
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(h, msg, wp, lp)
    }
}

fn row_at(ui: &Ui, y: i32) -> Option<usize> {
    let top = ui.s(HEAD + 4);
    if y < top {
        return None;
    }
    let r = ((y - top) / ui.s(ROW_H)) as usize;
    if r < ui.rows() && ui.scroll + r < ui.results.len() { Some(ui.scroll + r) } else { None }
}

// ------------------------------------------------------------------ çizim
fn icon_key(it: &ResultItem) -> (String, String) {
    match it.kind {
        Kind::Calc => ("calc".into(), String::new()),
        Kind::Dir => ("<dir>".into(), it.path.clone()),
        Kind::File => {
            let ext = it.title.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()).unwrap_or_default();
            if ext.is_empty() || matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "scr" | "msi" | "appref-ms" | "cpl" | "msc") {
                (it.path.clone(), it.path.clone())
            } else {
                (format!(".{ext}"), it.path.clone())
            }
        }
        _ => (it.icon_path.clone(), it.icon_path.clone()),
    }
}

unsafe fn text(hdc: HDC, font: HFONT, color: u32, s: &str, r: &mut RECT, flags: DRAW_TEXT_FORMAT) {
    unsafe {
        SelectObject(hdc, font.into());
        SetTextColor(hdc, COLORREF(color));
        let mut w: Vec<u16> = s.encode_utf16().collect();
        DrawTextW(hdc, &mut w, r, flags | DT_NOPREFIX | DT_SINGLELINE | DT_END_ELLIPSIS);
    }
}

unsafe fn paint(h: HWND, dc: HDC, ui: &mut Ui) {
    unsafe {
        let mut cr = RECT::default();
        let _ = GetClientRect(h, &mut cr);
        let (cw, ch) = (cr.right, cr.bottom);
        let mem = CreateCompatibleDC(Some(dc));
        let bmp = CreateCompatibleBitmap(dc, cw, ch);
        let old = SelectObject(mem, bmp.into());
        let bgc = if ui.mica { 0 } else { BG };
        let brush = CreateSolidBrush(COLORREF(bgc));
        FillRect(mem, &cr, brush);
        let _ = DeleteObject(brush.into());
        SetBkMode(mem, TRANSPARENT);

        // arama simgesi
        let mut ir = RECT { left: ui.s(18), top: 0, right: ui.s(52), bottom: ui.s(HEAD) };
        text(mem, ui.f_icon, FG_SUB, "\u{E721}", &mut ir, DT_VCENTER);

        let line = CreatePen(PS_SOLID, 1, COLORREF(LINE));
        let oldpen = SelectObject(mem, line.into());
        let _ = MoveToEx(mem, 0, ui.s(HEAD), None);
        let _ = LineTo(mem, cw, ui.s(HEAD));
        SelectObject(mem, oldpen);
        let _ = DeleteObject(line.into());

        let rows = ui.rows();
        let top0 = ui.s(HEAD + 4);
        let rh = ui.s(ROW_H);
        let isz = ui.s(32);
        if rows == 0 && ui.has_query {
            let mut r = RECT { left: ui.s(20), top: ui.s(HEAD), right: cw - ui.s(20), bottom: ui.s(HEAD + 44) };
            text(mem, ui.f_title, FG_SUB, "Sonuç bulunamadı", &mut r, DT_VCENTER);
        }
        let mut to_request: Vec<(String, String)> = Vec::new();
        for r in 0..rows {
            let idx = ui.scroll + r;
            let Some(it) = ui.results.get(idx) else { break };
            let y = top0 + r as i32 * rh;
            if idx == ui.sel {
                let sb = CreateSolidBrush(COLORREF(SEL));
                let ob = SelectObject(mem, sb.into());
                let np = CreatePen(PS_NULL, 0, COLORREF(0));
                let op = SelectObject(mem, np.into());
                let _ = RoundRect(mem, ui.s(8), y, cw - ui.s(8), y + rh - ui.s(2), ui.s(10), ui.s(10));
                SelectObject(mem, op);
                SelectObject(mem, ob);
                let _ = DeleteObject(np.into());
                let _ = DeleteObject(sb.into());
                let ab = CreateSolidBrush(COLORREF(ACCENT));
                let ar = RECT { left: ui.s(8), top: y + ui.s(12), right: ui.s(11), bottom: y + rh - ui.s(14) };
                FillRect(mem, &ar, ab);
                let _ = DeleteObject(ab.into());
            }
            // simge
            let ix = ui.s(20);
            let iy = y + (rh - isz) / 2 - ui.s(1);
            let (key, path) = icon_key(it);
            if key == "calc" {
                let ab = CreateSolidBrush(COLORREF(ACCENT));
                let ar = RECT { left: ix, top: iy, right: ix + isz, bottom: iy + isz };
                FillRect(mem, &ar, ab);
                let _ = DeleteObject(ab.into());
                let mut r2 = ar;
                text(mem, ui.f_title, rgb(20, 20, 24), "=", &mut r2, DT_CENTER | DT_VCENTER);
            } else if let Some(&b) = ui.icons.get(&key) {
                if !b.is_invalid() {
                    let src = CreateCompatibleDC(Some(mem));
                    let o2 = SelectObject(src, b.into());
                    let mut bm = BITMAP::default();
                    GetObjectW(b.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _));
                    let bf = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: 1 };
                    let _ = AlphaBlend(mem, ix, iy, isz, isz, src, 0, 0, bm.bmWidth, bm.bmHeight, bf);
                    SelectObject(src, o2);
                    let _ = DeleteDC(src);
                }
            } else if !path.is_empty() && !ui.requested.contains(&key) {
                ui.requested.insert(key.clone());
                to_request.push((key, path));
            }
            // metin
            let meta = match it.kind {
                Kind::File => {
                    let d = fmt_date(it.mtime);
                    if it.size > 0 { format!("{}  ·  {}", fmt_size(it.size), d) } else { d }
                }
                Kind::Dir => format!("Klasör  ·  {}", fmt_date(it.mtime)),
                Kind::App | Kind::Uwp => "Uygulama".to_string(),
                Kind::Setting => "Ayar".to_string(),
                Kind::Calc => "Hesap makinesi".to_string(),
            };
            let meta_w = ui.s(170);
            let mut mr = RECT { left: cw - meta_w - ui.s(16), top: y, right: cw - ui.s(18), bottom: y + rh - ui.s(2) };
            text(mem, ui.f_small, FG_SUB, &meta, &mut mr, DT_RIGHT | DT_VCENTER);
            let tx = ix + isz + ui.s(14);
            let mut tr = RECT { left: tx, top: y + ui.s(6), right: cw - meta_w - ui.s(24), bottom: y + ui.s(28) };
            text(mem, ui.f_title, FG, &it.title, &mut tr, DT_LEFT | DT_VCENTER);
            let mut sr = RECT { left: tx, top: y + ui.s(28), right: cw - meta_w - ui.s(24), bottom: y + ui.s(46) };
            text(mem, ui.f_sub, FG_SUB, &it.sub, &mut sr, DT_LEFT | DT_PATH_ELLIPSIS_FIX);
        }
        if let Some(tx) = ICON_TX.get() {
            let sz = isz;
            for (k, p) in to_request {
                let _ = tx.send((k, p, sz));
            }
        }
        // alt çubuk
        let fy = ui.s(HEAD + ui.list_h());
        let fr = RECT { left: 0, top: fy, right: cw, bottom: ch };
        let fb = CreateSolidBrush(COLORREF(if ui.mica { 0 } else { BG_FOOT }));
        FillRect(mem, &fr, fb);
        let _ = DeleteObject(fb.into());
        if ui.footer.is_empty() {
            ui.footer = crate::index::status_text();
        }
        let mut l = RECT { left: ui.s(18), top: fy, right: cw / 2 + ui.s(40), bottom: ch };
        text(mem, ui.f_small, FG_SUB, &ui.footer.clone(), &mut l, DT_LEFT | DT_VCENTER);
        let mut r = RECT { left: cw / 2 + ui.s(40), top: fy, right: cw - ui.s(18), bottom: ch };
        text(mem, ui.f_small, FG_SUB, "Enter aç · Ctrl+Enter klasör · Alt+Enter özellikler", &mut r, DT_RIGHT | DT_VCENTER);

        let _ = BitBlt(dc, 0, 0, cw, ch, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
    }
}

const DT_PATH_ELLIPSIS_FIX: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(0x4000); // DT_PATH_ELLIPSIS
