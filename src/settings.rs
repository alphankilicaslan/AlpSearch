//! Ayarlar (settings.json) ve kullanım geçmişi (history.json).
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

pub fn data_dir() -> PathBuf {
    alp_common::paths::app_data_dir("AlpSearch")
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub hotkey: String,
    pub win_s: bool,
    pub admin_mode: bool,
    pub autostart: bool,
    pub mica: bool,
    pub exclude_folders: Vec<String>,
    pub exclude_patterns: Vec<String>,
    pub wsearch_disabled: bool,
    pub wsearch_prev_start: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: "Alt+Space".into(),
            win_s: true,
            admin_mode: false,
            autostart: false,
            mica: false,
            exclude_folders: vec![
                r"C:\Windows\WinSxS".into(),
                r"C:\Windows\Installer".into(),
                r"C:\Windows\servicing".into(),
                r"C:\ProgramData\Microsoft\Windows Defender".into(),
            ],
            exclude_patterns: vec![
                "$Recycle.Bin".into(),
                "System Volume Information".into(),
                "node_modules".into(),
                "$WinREAgent".into(),
                "$Windows.~BT".into(),
                "$GetCurrent".into(),
            ],
            wsearch_disabled: false,
            wsearch_prev_start: None,
        }
    }
}

fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        std::fs::read_to_string(settings_path())
            .ok()
            .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(settings_path(), s);
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct HistEntry {
    pub count: u32,
    pub last: u64,
    pub title: String,
}

#[derive(Default)]
pub struct History {
    pub map: HashMap<String, HistEntry>,
}

impl History {
    fn path() -> PathBuf {
        data_dir().join("history.json")
    }
    pub fn load() -> Self {
        let map = std::fs::read_to_string(Self::path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Self { map }
    }
    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string(&self.map) {
            let _ = std::fs::write(Self::path(), s);
        }
    }
    pub fn record(&mut self, key: &str, title: &str) {
        let e = self.map.entry(key.to_string()).or_default();
        e.count = e.count.saturating_add(1);
        e.last = crate::text::now_secs();
        e.title = title.to_string();
        if self.map.len() > 2000 {
            let mut v: Vec<_> = self.map.iter().map(|(k, e)| (k.clone(), e.last)).collect();
            v.sort_by_key(|x| x.1);
            for (k, _) in v.into_iter().take(500) {
                self.map.remove(&k);
            }
        }
        self.save();
    }
    /// Sık/yeni kullanım puanı (0..~700).
    pub fn boost(&self, key: &str) -> u32 {
        match self.map.get(key) {
            None => 0,
            Some(e) => {
                let age_days = crate::text::now_secs().saturating_sub(e.last) as f64 / 86_400.0;
                let decay = 1.0 / (1.0 + age_days / 14.0);
                let c = (e.count.min(20) as f64) * 30.0 + 100.0;
                (c * decay) as u32
            }
        }
    }
}
