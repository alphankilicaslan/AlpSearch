//! Başlat menüsü kısayolları, Store (UWP) uygulamaları ve Türkçe ayar/araç kısayolları.
use crate::search::{Kind, ResultItem};
use crate::text::fold;
use std::sync::RwLock;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows::core::{Interface, PCWSTR};

pub struct AppItem {
    pub kind: Kind,
    pub title: String,
    pub fold_title: String,
    pub fold: String,
    pub target: String,
    pub args: String,
    pub sub: String,
    pub icon_path: String,
}

impl AppItem {
    pub fn to_result(&self, score: u32) -> ResultItem {
        ResultItem {
            kind: self.kind,
            title: self.title.clone(),
            sub: self.sub.clone(),
            path: self.target.clone(),
            args: self.args.clone(),
            icon_path: self.icon_path.clone(),
            size: 0,
            mtime: 0,
            score,
        }
    }
}

pub static APPS: RwLock<Vec<AppItem>> = RwLock::new(Vec::new());

fn mk(kind: Kind, title: &str, keywords: &str, target: &str, args: &str, sub: &str, icon: &str) -> AppItem {
    let ft = fold(title);
    AppItem { kind, title: title.to_string(), fold: format!("{ft} {}", fold(keywords)), fold_title: ft, target: target.to_string(), args: args.to_string(), sub: sub.to_string(), icon_path: icon.to_string() }
}

const SETTINGS: &[(&str, &str, &str)] = &[
    ("Bluetooth ve cihazlar", "bluetooth cihaz eşleştir", "ms-settings:bluetooth"),
    ("Ekran ayarları", "ekran görüntü parlaklık çözünürlük monitör display", "ms-settings:display"),
    ("Ses ayarları", "ses hoparlör mikrofon ses düzeyi sound", "ms-settings:sound"),
    ("Ağ ve İnternet", "ağ internet bağlantı network", "ms-settings:network"),
    ("Wi-Fi ayarları", "wifi wi-fi kablosuz ağ", "ms-settings:network-wifi"),
    ("Ethernet ayarları", "ethernet kablolu ağ", "ms-settings:network-ethernet"),
    ("VPN ayarları", "vpn", "ms-settings:network-vpn"),
    ("Proxy ayarları", "proxy vekil", "ms-settings:network-proxy"),
    ("Mobil erişim noktası", "hotspot erişim noktası paylaş", "ms-settings:network-mobilehotspot"),
    ("Uçak modu", "uçak modu airplane", "ms-settings:network-airplanemode"),
    ("Windows Update", "güncelleme update windows güncelle", "ms-settings:windowsupdate"),
    ("Varsayılan uygulamalar", "varsayılan uygulamalar default apps", "ms-settings:defaultapps"),
    ("Yüklü uygulamalar", "uygulamalar özellikler program kaldır uygulama ekle", "ms-settings:appsfeatures"),
    ("Başlangıç uygulamaları", "başlangıç startup açılışta çalışan", "ms-settings:startupapps"),
    ("Kişiselleştirme", "kişiselleştirme tema görünüm", "ms-settings:personalization"),
    ("Arka plan (duvar kağıdı)", "arka plan duvar kağıdı wallpaper masaüstü", "ms-settings:personalization-background"),
    ("Renkler (koyu/açık mod)", "renk koyu mod açık mod karanlık tema", "ms-settings:colors"),
    ("Temalar", "tema themes", "ms-settings:themes"),
    ("Görev çubuğu ayarları", "görev çubuğu taskbar", "ms-settings:taskbar"),
    ("Başlat ayarları", "başlat menüsü start", "ms-settings:personalization-start"),
    ("Kilit ekranı", "kilit ekranı lock screen", "ms-settings:lockscreen"),
    ("Güç ve uyku", "güç uyku pil enerji ekran zaman aşımı", "ms-settings:powersleep"),
    ("Pil", "pil batarya tasarruf", "ms-settings:batterysaver"),
    ("Depolama", "depolama disk alan temizlik storage", "ms-settings:storagesense"),
    ("Hesap bilgilerim", "hesap profil kullanıcı", "ms-settings:yourinfo"),
    ("Oturum açma seçenekleri", "oturum açma parola pin windows hello şifre", "ms-settings:signinoptions"),
    ("Tarih ve saat", "tarih saat zaman dilimi", "ms-settings:dateandtime"),
    ("Dil ve bölge", "dil bölge language region", "ms-settings:regionlanguage"),
    ("Klavye ayarları", "klavye yazma keyboard", "ms-settings:typing"),
    ("Fare ayarları", "fare mouse dokunmatik imleç", "ms-settings:mousetouchpad"),
    ("Yazıcılar ve tarayıcılar", "yazıcı tarayıcı printer", "ms-settings:printers"),
    ("Gizlilik ve güvenlik", "gizlilik güvenlik privacy", "ms-settings:privacy"),
    ("Konum gizliliği", "konum gizlilik location", "ms-settings:privacy-location"),
    ("Kamera gizliliği", "kamera gizlilik webcam", "ms-settings:privacy-webcam"),
    ("Mikrofon gizliliği", "mikrofon gizlilik", "ms-settings:privacy-microphone"),
    ("Windows Güvenliği", "güvenlik virüs defender antivirüs", "ms-settings:windowsdefender"),
    ("Oyun modu", "oyun modu game mode", "ms-settings:gaming-gamemode"),
    ("Xbox Game Bar", "oyun çubuğu game bar xbox", "ms-settings:gaming-gamebar"),
    ("Erişilebilirlik", "erişilebilirlik kolay erişim", "ms-settings:easeofaccess"),
    ("Gece ışığı", "gece ışığı night light mavi ışık", "ms-settings:nightlight"),
    ("Bildirimler", "bildirim notification", "ms-settings:notifications"),
    ("Çoklu görev", "çoklu görev multitasking pencere yerleştirme", "ms-settings:multitasking"),
    ("Pano", "pano clipboard", "ms-settings:clipboard"),
    ("Kurtarma", "kurtarma sıfırla recovery bu bilgisayarı sıfırla", "ms-settings:recovery"),
    ("Sistem hakkında", "hakkında bilgisayar adı sürüm özellikler about", "ms-settings:about"),
    ("İsteğe bağlı özellikler", "isteğe bağlı özellikler optional features", "ms-settings:optionalfeatures"),
    ("Geliştiriciler için", "geliştirici developer", "ms-settings:developers"),
    ("Kamera ayarları", "kamera camera", "ms-settings:camera"),
];

const TOOLS: &[(&str, &str, &str, &str)] = &[
    ("Aygıt Yöneticisi", "aygıt yöneticisi device manager sürücü", "devmgmt.msc", ""),
    ("Görev Yöneticisi", "görev yöneticisi task manager", "taskmgr.exe", ""),
    ("Hizmetler", "hizmetler services servis", "services.msc", ""),
    ("Disk Yönetimi", "disk yönetimi bölüm", "diskmgmt.msc", ""),
    ("Bilgisayar Yönetimi", "bilgisayar yönetimi computer management", "compmgmt.msc", ""),
    ("Olay Görüntüleyicisi", "olay görüntüleyici event viewer", "eventvwr.msc", ""),
    ("Denetim Masası", "denetim masası control panel", "control.exe", ""),
    ("Kayıt Defteri Düzenleyicisi", "kayıt defteri regedit registry", "regedit.exe", ""),
    ("Sistem Yapılandırması", "msconfig sistem yapılandırması", "msconfig.exe", ""),
    ("Ağ Bağlantıları", "ağ bağlantıları ncpa adaptör", "ncpa.cpl", ""),
    ("Programlar ve Özellikler", "programlar özellikler appwiz kaldır", "appwiz.cpl", ""),
    ("Ortam Değişkenleri", "ortam değişkenleri environment path", "rundll32.exe", "sysdm.cpl,EditEnvironmentVariables"),
    ("Güç Seçenekleri (klasik)", "güç seçenekleri powercfg", "powercfg.cpl", ""),
    ("Yerel Grup İlkesi", "grup ilkesi gpedit", "gpedit.msc", ""),
];

pub fn refresh() {
    let _ = std::thread::Builder::new().name("alp-apps".into()).spawn(refresh_blocking);
}

pub fn refresh_blocking() {
    {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let mut list: Vec<AppItem> = Vec::new();
        let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let settings_icon = format!(r"{sys}\ImmersiveControlPanel\SystemSettings.exe");
        for (t, k, u) in SETTINGS {
            list.push(mk(Kind::Setting, t, k, u, "", "Windows Ayarları", &settings_icon));
        }
        for (t, k, target, args) in TOOLS {
            let full = if target.ends_with(".msc") || target.ends_with(".cpl") || target.ends_with(".exe") { format!(r"{sys}\System32\{target}") } else { target.to_string() };
            let icon = if std::path::Path::new(&full).exists() { full.clone() } else { format!(r"{sys}\System32\mmc.exe") };
            let tgt = if std::path::Path::new(&full).exists() { full } else { target.to_string() };
            list.push(mk(Kind::Setting, t, k, &tgt, args, "Sistem aracı", &icon));
        }
        // Başlat menüsü
        let mut dirs = Vec::new();
        if let Ok(p) = std::env::var("ProgramData") {
            dirs.push(std::path::PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs"));
        }
        if let Ok(p) = std::env::var("APPDATA") {
            dirs.push(std::path::PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs"));
        }
        let mut seen = std::collections::HashSet::new();
        for d in dirs {
            scan_dir(&d, &mut list, &mut seen, 0);
        }
        // Store (UWP) uygulamaları
        unsafe {
            let _ = enum_uwp(&mut list);
        }
        crate::log_info("apps", &format!("{} uygulama/ayar kaydı", list.len()));
        if let Ok(mut w) = APPS.write() {
            *w = list;
        }
        unsafe { CoUninitialize() };
    }
}

fn scan_dir(dir: &std::path::Path, out: &mut Vec<AppItem>, seen: &mut std::collections::HashSet<String>, depth: u32) {
    if depth > 6 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            scan_dir(&p, out, seen, depth + 1);
            continue;
        }
        let ext = p.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if !matches!(ext.as_str(), "lnk" | "url" | "appref-ms") {
            continue;
        }
        let title = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if title.is_empty() || !seen.insert(fold(&title)) {
            continue;
        }
        let path = p.to_string_lossy().into_owned();
        let target = if ext == "lnk" { unsafe { resolve_lnk(&path) } } else { None };
        let sub = target.filter(|t| !t.is_empty()).unwrap_or_else(|| "Başlat menüsü".to_string());
        out.push(mk(Kind::App, &title, "", &path, "", &sub, &path));
    }
}

unsafe fn resolve_lnk(path: &str) -> Option<String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        let w = crate::wide(path);
        pf.Load(PCWSTR(w.as_ptr()), STGM_READ).ok()?;
        let mut buf = [0u16; 520];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
        Some(String::from_utf16_lossy(&buf[..n]))
    }
}

unsafe fn enum_uwp(out: &mut Vec<AppItem>) -> windows::core::Result<()> {
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let en: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut items: [Option<IShellItem>; 1] = [None];
            let mut got = 0u32;
            let hr = en.Next(&mut items, Some(&mut got));
            if hr.is_err() || got == 0 {
                break;
            }
            let Some(item) = items[0].take() else { break };
            let name = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok();
            let id = item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING).ok();
            let (Some(name), Some(id)) = (name, id) else { continue };
            let (n, i) = (name.to_string().unwrap_or_default(), id.to_string().unwrap_or_default());
            CoTaskMemFree(Some(name.0 as *const _));
            CoTaskMemFree(Some(id.0 as *const _));
            if n.is_empty() || !i.contains('!') {
                continue;
            }
            let t = format!("shell:AppsFolder\\{i}");
            out.push(mk(Kind::Uwp, &n, "", &t, "", "Microsoft Store uygulaması", &t));
        }
        Ok(())
    }
}
