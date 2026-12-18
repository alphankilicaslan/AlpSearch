//! Sorgu ayrıştırma ve paralel arama (rayon).
use crate::index::{self, DEL, DIR, Volume};
use crate::text::fold;
use memchr::memmem;
use rayon::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Calc,
    App,
    Uwp,
    Setting,
    File,
    Dir,
}

#[derive(Clone, Debug)]
pub struct ResultItem {
    pub kind: Kind,
    pub title: String,
    pub sub: String,
    pub path: String,
    pub args: String,
    pub icon_path: String,
    pub size: u64,
    pub mtime: u64,
    pub score: u32,
}

impl ResultItem {
    pub fn hist_key(&self) -> String {
        match self.kind {
            Kind::File | Kind::Dir => self.path.clone(),
            _ => format!("app:{}|{}", self.path, self.args),
        }
    }
}

#[derive(Default, Debug)]
pub struct Query {
    pub terms: Vec<String>,
    pub path_terms: Vec<String>,
    pub exts: Vec<String>,
    pub only_dir: Option<bool>,
    /// Yol teriminin sonu "\" ile bitiyorsa isim ön süzgeci yoktur.
    pub leaf_term: Option<String>,
}

impl Query {
    pub fn parse(s: &str) -> Query {
        let mut q = Query::default();
        for tok in s.split_whitespace() {
            let ft = fold(tok);
            let mut rest: Option<&str> = None;
            for (p, kind) in [("ext:", 0), ("uzanti:", 0), ("klasor:", 1), ("folder:", 1), ("dir:", 1), ("dosya:", 2), ("file:", 2)] {
                if ft.starts_with(p) {
                    rest = Some(&ft[p.len()..]);
                    match kind {
                        0 => {
                            for e in ft[p.len()..].split([',', ';', '|']) {
                                let e = e.trim_start_matches(['.', '*']);
                                if !e.is_empty() {
                                    q.exts.push(e.to_string());
                                }
                            }
                            rest = Some("");
                        }
                        1 => q.only_dir = Some(true),
                        _ => q.only_dir = Some(false),
                    }
                    break;
                }
            }
            if let Some(r) = rest {
                if !r.is_empty() {
                    q.terms.push(r.to_string());
                }
                continue;
            }
            if ft.contains('\\') || ft.contains('/') {
                let p = ft.replace('/', "\\");
                let leaf = p.rsplit('\\').next().unwrap_or("").to_string();
                if !leaf.is_empty() {
                    q.leaf_term = Some(leaf);
                }
                q.path_terms.push(p);
            } else {
                q.terms.push(ft);
            }
        }
        q
    }
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.path_terms.is_empty() && self.exts.is_empty() && self.only_dir.is_none()
    }
    fn has_filters(&self) -> bool {
        !self.exts.is_empty() || self.only_dir.is_some() || !self.path_terms.is_empty()
    }
}

#[inline]
fn is_boundary(b: u8) -> bool {
    !(b.is_ascii_alphanumeric() || b >= 0x80)
}

fn name_score(f: &[u8], term: &[u8], pos: usize) -> u32 {
    let mut s: u32 = if f == term {
        1000
    } else if pos == 0 {
        800
    } else if is_boundary(f[pos - 1]) {
        600
    } else {
        400
    };
    let end = pos + term.len();
    if end == f.len() || (end < f.len() && is_boundary(f[end])) {
        s += 60;
    }
    if f.first().is_some_and(|&c| c == b'.' || c == b'$') {
        s = s.saturating_sub(80);
    }
    s + 60u32.saturating_sub(f.len().min(60) as u32)
}

#[derive(Clone, Copy)]
struct Cand {
    score: u32,
    vol: u32,
    idx: u32,
}

const K: usize = 120;

fn search_volume(vi: usize, vol: &Volume, q: &Query, gn: u64, cur: &AtomicU64, fuzzy: bool) -> Vec<Cand> {
    let mut name_terms: Vec<&str> = q.terms.iter().map(|s| s.as_str()).collect();
    if let Some(l) = &q.leaf_term {
        name_terms.push(l.as_str());
    }
    let finders: Vec<memmem::Finder> = name_terms.iter().map(|t| memmem::Finder::new(t.as_bytes())).collect();
    let fuzz_term: Option<&[u8]> = if fuzzy { q.terms.first().map(|s| s.as_bytes()) } else { None };
    let exts: Vec<&[u8]> = q.exts.iter().map(|s| s.as_bytes()).collect();
    let need_path = !q.path_terms.is_empty();
    let chunks: Vec<Vec<Cand>> = vol
        .entries
        .par_chunks(1 << 16)
        .enumerate()
        .map(|(ci, chunk)| {
            let mut out: Vec<Cand> = Vec::new();
            if cur.load(Ordering::Relaxed) != gn {
                return out;
            }
            for (k, e) in chunk.iter().enumerate() {
                if e.parent & DEL != 0 {
                    continue;
                }
                let is_dir = e.parent & DIR != 0;
                if let Some(d) = q.only_dir {
                    if d != is_dir {
                        continue;
                    }
                }
                let f = vol.fold_bytes(e);
                if !exts.is_empty() {
                    if is_dir {
                        continue;
                    }
                    let Some(p) = memchr::memrchr(b'.', f) else { continue };
                    if !exts.contains(&&f[p + 1..]) {
                        continue;
                    }
                }
                let mut pos0 = 0usize;
                let mut ok = true;
                let mut term0: &[u8] = b"";
                if let Some(ft) = fuzz_term {
                    // altdizi (fuzzy) eşleme
                    let mut it = f.iter();
                    let mut first = None;
                    for &c in ft {
                        match it.position(|&x| x == c) {
                            Some(p) => {
                                if first.is_none() {
                                    first = Some(p);
                                }
                            }
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if !ok {
                        continue;
                    }
                    pos0 = first.unwrap_or(0);
                    term0 = ft;
                } else {
                    for (i, fi) in finders.iter().enumerate() {
                        match fi.find(f) {
                            Some(p) => {
                                if i == 0 {
                                    pos0 = p;
                                    term0 = name_terms[0].as_bytes();
                                }
                            }
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if !ok {
                        continue;
                    }
                }
                let idx = ci * (1 << 16) + k;
                let mut score = if fuzz_term.is_some() {
                    150 + 60u32.saturating_sub(f.len().min(60) as u32) + if pos0 == 0 { 50 } else { 0 }
                } else if !term0.is_empty() {
                    name_score(f, term0, pos0)
                } else {
                    300 + 60u32.saturating_sub(f.len().min(60) as u32)
                };
                if need_path {
                    let mut p = fold(&vol.path(idx));
                    if is_dir {
                        p.push('\\');
                    }
                    if !q.path_terms.iter().all(|t| p.contains(t.as_str())) {
                        continue;
                    }
                    score += 30;
                }
                if is_dir {
                    score += 15;
                }
                out.push(Cand { score, vol: vi as u32, idx: idx as u32 });
                if out.len() > 2048 {
                    out.sort_unstable_by(|a, b| b.score.cmp(&a.score));
                    out.truncate(K);
                }
            }
            out.sort_unstable_by(|a, b| b.score.cmp(&a.score));
            out.truncate(K);
            out
        })
        .collect();
    let mut all: Vec<Cand> = chunks.into_iter().flatten().collect();
    all.sort_unstable_by(|a, b| b.score.cmp(&a.score));
    all.truncate(K);
    all
}

fn noisy_penalty(path: &str) -> u32 {
    let l = path.to_ascii_lowercase();
    let mut p = 0;
    if l.contains("\\windows\\") || l.contains("\\program files") || l.contains("\\programdata\\") {
        p += 150;
    }
    if l.contains("\\appdata\\") || l.contains("\\.git\\") || l.contains("\\$") {
        p += 120;
    }
    p
}

pub fn search_files(q: &Query, gn: u64, cur: &AtomicU64) -> Vec<ResultItem> {
    if q.is_empty() {
        return Vec::new();
    }
    let vols = index::snapshot_volumes();
    let guards: Vec<_> = vols.iter().map(|v| v.read().unwrap_or_else(|e| e.into_inner())).collect();
    let mut cands: Vec<Cand> = Vec::new();
    for (vi, g) in guards.iter().enumerate() {
        cands.extend(search_volume(vi, g, q, gn, cur, false));
    }
    if cur.load(Ordering::Relaxed) != gn {
        return Vec::new();
    }
    if cands.len() < 4 && q.terms.len() == 1 && !q.has_filters() && q.terms[0].len() >= 3 {
        for (vi, g) in guards.iter().enumerate() {
            cands.extend(search_volume(vi, g, q, gn, cur, true));
        }
    }
    cands.sort_unstable_by(|a, b| b.score.cmp(&a.score));
    {
        // bulanık aramada aynı aday ikinci kez gelir: tekilleştir
        let mut seen_c = std::collections::HashSet::new();
        cands.retain(|c| seen_c.insert((c.vol, c.idx)));
    }
    cands.truncate(K);
    let hist = crate::HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    let mut items: Vec<ResultItem> = Vec::with_capacity(cands.len() + 8);
    let mut seen = std::collections::HashSet::new();
    for c in cands {
        let v = &guards[c.vol as usize];
        let i = c.idx as usize;
        let path = v.path(i);
        let is_dir = v.is_dir(i);
        let title = v.name_string(i);
        let mut score = c.score.saturating_sub(noisy_penalty(&path)) + hist.boost(&path);
        if score > 4000 {
            score = 4000;
        }
        let sub = path.rsplit_once('\\').map(|x| x.0.to_string()).unwrap_or_default();
        let sub = if sub.len() == 2 { format!("{sub}\\") } else { sub };
        seen.insert(path.clone());
        items.push(ResultItem { kind: if is_dir { Kind::Dir } else { Kind::File }, title, sub, icon_path: path.clone(), path, args: String::new(), size: 0, mtime: 0, score });
    }
    // geçmişte olup adaylarda olmayan dosyalar
    if !q.terms.is_empty() {
        for (k, e) in hist.map.iter() {
            if k.starts_with("app:") || seen.contains(k) {
                continue;
            }
            let ft = fold(&e.title);
            if q.terms.iter().all(|t| ft.contains(t.as_str())) && q.exts.is_empty() && q.path_terms.is_empty() {
                if let Ok(m) = std::fs::metadata(k) {
                    let sub = k.rsplit_once('\\').map(|x| x.0.to_string()).unwrap_or_default();
                    items.push(ResultItem {
                        kind: if m.is_dir() { Kind::Dir } else { Kind::File },
                        title: e.title.clone(),
                        sub,
                        path: k.clone(),
                        args: String::new(),
                                icon_path: k.clone(),
                        size: 0,
                        mtime: 0,
                        score: 500 + hist.boost(k),
                    });
                }
            }
        }
    }
    drop(hist);
    drop(guards);
    items.sort_by(|a, b| b.score.cmp(&a.score).then(a.path.len().cmp(&b.path.len())));
    items.truncate(50);
    fill_meta(&mut items);
    items
}

pub fn fill_meta(items: &mut [ResultItem]) {
    use std::os::windows::fs::MetadataExt;
    for it in items.iter_mut().filter(|i| matches!(i.kind, Kind::File | Kind::Dir)) {
        if let Ok(m) = std::fs::metadata(&it.path) {
            it.size = if m.is_dir() { 0 } else { m.len() };
            it.mtime = m.last_write_time();
        }
    }
}

/// Uygulama/ayar eşleştirme.
fn search_apps(q: &Query, hist: &crate::settings::History) -> Vec<ResultItem> {
    if q.terms.is_empty() || !q.exts.is_empty() || q.only_dir.is_some() || !q.path_terms.is_empty() {
        return Vec::new();
    }
    let apps = crate::apps::APPS.read().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    for a in apps.iter() {
        if !q.terms.iter().all(|t| a.fold.contains(t.as_str())) {
            continue;
        }
        let f = a.fold_title.as_bytes();
        let t0 = q.terms[0].as_bytes();
        let mut score = match memmem::find(f, t0) {
            Some(p) => name_score(f, t0, p),
            None => 250, // anahtar sözcük eşleşmesi
        };
        score += 2000;
        let it = a.to_result(score);
        score += hist.boost(&it.hist_key());
        out.push(ResultItem { score, ..it });
    }
    out.sort_by(|a, b| b.score.cmp(&a.score));
    out.truncate(8);
    out
}

pub fn run_query(text: &str, gn: u64, cur: &AtomicU64) -> Vec<ResultItem> {
    let text = text.trim();
    if text.is_empty() {
        return recent_items();
    }
    let mut out = Vec::new();
    if let Some(r) = crate::calc::eval(text) {
        out.push(ResultItem {
            kind: Kind::Calc,
            title: format!("= {r}"),
            sub: format!("{text}  ·  Enter ile kopyala"),
            path: r,
            args: String::new(),
            icon_path: String::new(),
            size: 0,
            mtime: 0,
            score: u32::MAX,
        });
    }
    let q = Query::parse(text);
    {
        let hist = crate::HISTORY.lock().unwrap_or_else(|e| e.into_inner());
        out.extend(search_apps(&q, &hist));
    }
    if cur.load(Ordering::Relaxed) != gn {
        return Vec::new();
    }
    // Matematik ifadesinde tüm dizini taramak gereksiz (hesap sonucu zaten ilk sırada).
    if out.first().is_none_or(|r| r.kind != Kind::Calc) {
        out.extend(search_files(&q, gn, cur));
    }
    out
}

/// Boş sorguda son/sık kullanılanlar.
pub fn recent_items() -> Vec<ResultItem> {
    let hist = crate::HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    let mut v: Vec<(&String, &crate::settings::HistEntry, u32)> = hist.map.iter().map(|(k, e)| (k, e, hist.boost(k))).collect();
    v.sort_by(|a, b| b.2.cmp(&a.2));
    let apps = crate::apps::APPS.read().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    for (k, e, b) in v.into_iter().take(12) {
        if let Some(t) = k.strip_prefix("app:") {
            if let Some(a) = apps.iter().find(|a| format!("{}|{}", a.target, a.args) == t) {
                out.push(a.to_result(b));
            }
        } else if let Ok(m) = std::fs::metadata(k) {
            let sub = k.rsplit_once('\\').map(|x| x.0.to_string()).unwrap_or_default();
            out.push(ResultItem {
                kind: if m.is_dir() { Kind::Dir } else { Kind::File },
                title: e.title.clone(),
                sub,
                path: k.clone(),
                args: String::new(),
                icon_path: k.clone(),
                size: 0,
                mtime: 0,
                score: b,
            });
        }
        if out.len() >= 8 {
            break;
        }
    }
    drop(apps);
    fill_meta(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_query() {
        let q = Query::parse("Çalışma ext:PDF,.docx klasör:");
        assert_eq!(q.terms, vec!["calisma"]);
        assert_eq!(q.exts, vec!["pdf", "docx"]);
        assert_eq!(q.only_dir, Some(true));
        let q = Query::parse("dosya:Rapor Users\\Belgeler\\");
        assert_eq!(q.only_dir, Some(false));
        assert_eq!(q.terms, vec!["rapor"]);
        assert_eq!(q.path_terms.len(), 1);
        assert!(q.leaf_term.is_none());
        let q = Query::parse("c:\\users\\ali");
        assert_eq!(q.leaf_term.as_deref(), Some("ali"));
        assert!(Query::parse("   ").is_empty());
    }

    fn vol() -> Volume {
        let mut v = Volume::new("C:\\", false);
        let mut sc = String::new();
        let d = v.push(1, index::NOPARENT, "Çalışma Klasörü", true, &mut sc);
        v.push(2, d, "Rapor Final.PDF", false, &mut sc);
        v.push(3, d, "notlar.txt", false, &mut sc);
        v.push(4, index::NOPARENT, "calisma.pdf", false, &mut sc);
        v.sorted_len = v.len();
        v
    }

    fn run(v: &Volume, text: &str, fuzzy: bool) -> Vec<String> {
        let q = Query::parse(text);
        let cur = AtomicU64::new(1);
        search_volume(0, v, &q, 1, &cur, fuzzy).iter().map(|c| v.path(c.idx as usize)).collect()
    }

    #[test]
    fn diacritic_insensitive_search() {
        let v = vol();
        let r = run(&v, "calisma", false);
        assert!(r.iter().any(|p| p.ends_with("Çalışma Klasörü")));
        assert!(r.iter().any(|p| p.ends_with("calisma.pdf")));
        let r = run(&v, "CALIŞMA ext:pdf", false);
        assert_eq!(r, vec!["C:\\calisma.pdf"]);
        let r = run(&v, "klasor: calisma", false);
        assert_eq!(r.len(), 1);
        let r = run(&v, "dosya: rapor final", false);
        assert_eq!(r, vec!["C:\\Çalışma Klasörü\\Rapor Final.PDF"]);
        let r = run(&v, "klasoru\\notlar", false);
        assert_eq!(r, vec!["C:\\Çalışma Klasörü\\notlar.txt"]);
        // bulanık: altdizi
        assert!(run(&v, "rprfnl", true).iter().any(|p| p.ends_with("Rapor Final.PDF")));
        assert!(run(&v, "zzz", false).is_empty());
    }
}
