//! Bellek içi dosya dizini: NTFS MFT (FSCTL_ENUM_USN_DATA) + USN günlüğü veya dizin yürüyüşü.
use crate::settings::Settings;
use crate::text::{fold_into, wild_match};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::PCWSTR;

pub const DIR: u32 = 1 << 31;
pub const DEL: u32 = 1 << 30;
pub const PMASK: u32 = DEL - 1;
pub const NOPARENT: u32 = PMASK;
const FMASK: u64 = 0x0000_FFFF_FFFF_FFFF;

const FSCTL_ENUM_USN_DATA: u32 = 0x0009_00B3;
const FSCTL_QUERY_USN_JOURNAL: u32 = 0x0009_00F4;
const FSCTL_READ_USN_JOURNAL: u32 = 0x0009_00BB;
const FSCTL_CREATE_USN_JOURNAL: u32 = 0x0009_00E7;

pub const MODE_NONE: u8 = 0;
pub const MODE_NTFS: u8 = 1;
pub const MODE_WALK: u8 = 2;

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Entry {
    pub name_off: u32,
    pub fold_off: u32,
    pub parent: u32,
}

pub struct Volume {
    pub root: String, // "C:\"
    pub ntfs: bool,
    pub entries: Vec<Entry>,
    pub frns: Vec<u64>,
    pub data: Vec<u8>,
    pub sorted_len: usize,
    pub extra: HashMap<u64, u32>,
    pub journal_id: u64,
    pub next_usn: i64,
    pub dirty: bool,
}

impl Volume {
    pub fn new(root: &str, ntfs: bool) -> Self {
        Self { root: root.to_string(), ntfs, entries: Vec::new(), frns: Vec::new(), data: Vec::new(), sorted_len: 0, extra: HashMap::new(), journal_id: 0, next_usn: 0, dirty: false }
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    fn add_name(&mut self, name: &str, scratch: &mut String) -> (u32, u32) {
        let off = self.data.len() as u32;
        self.data.extend_from_slice(name.as_bytes());
        self.data.push(0);
        fold_into(name, scratch);
        if scratch == name {
            (off, off)
        } else {
            let f = self.data.len() as u32;
            self.data.extend_from_slice(scratch.as_bytes());
            self.data.push(0);
            (off, f)
        }
    }
    pub fn push(&mut self, frn: u64, parent: u32, name: &str, dir: bool, scratch: &mut String) -> u32 {
        let (name_off, fold_off) = self.add_name(name, scratch);
        let idx = self.entries.len() as u32;
        self.entries.push(Entry { name_off, fold_off, parent: (parent & PMASK) | if dir { DIR } else { 0 } });
        self.frns.push(frn & FMASK);
        idx
    }
    #[inline]
    fn cstr(&self, off: u32) -> &[u8] {
        let s = &self.data[off as usize..];
        let end = memchr::memchr(0, s).unwrap_or(s.len());
        &s[..end]
    }
    #[inline]
    pub fn name_bytes(&self, e: &Entry) -> &[u8] {
        self.cstr(e.name_off)
    }
    #[inline]
    pub fn fold_bytes(&self, e: &Entry) -> &[u8] {
        self.cstr(e.fold_off)
    }
    pub fn name_string(&self, i: usize) -> String {
        String::from_utf8_lossy(self.name_bytes(&self.entries[i])).into_owned()
    }
    pub fn is_dir(&self, i: usize) -> bool {
        self.entries[i].parent & DIR != 0
    }
    pub fn path(&self, i: usize) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut cur = i;
        for _ in 0..400 {
            parts.push(self.name_string(cur));
            let p = self.entries[cur].parent & PMASK;
            if p == NOPARENT || p as usize >= self.entries.len() {
                break;
            }
            cur = p as usize;
        }
        let mut s = self.root.clone();
        for (k, p) in parts.iter().rev().enumerate() {
            if k > 0 {
                s.push('\\');
            }
            s.push_str(p);
        }
        s
    }
    pub fn find(&self, frn: u64) -> Option<u32> {
        let f = frn & FMASK;
        if let Ok(p) = self.frns[..self.sorted_len.min(self.frns.len())].binary_search(&f) {
            return Some(p as u32);
        }
        self.extra.get(&f).copied()
    }
    /// Klasör yolunu bileşenlerinden (katlanmış) çözer. Dizini doğrusal tarar.
    pub fn resolve(&self, comps: &[String]) -> Option<u32> {
        let mut cur = NOPARENT;
        for c in comps {
            let cb = c.as_bytes();
            let mut found = None;
            for (i, e) in self.entries.iter().enumerate() {
                if (e.parent & PMASK) == cur && e.parent & DEL == 0 && self.fold_bytes(e) == cb {
                    found = Some(i as u32);
                    break;
                }
            }
            cur = found?;
        }
        if comps.is_empty() { None } else { Some(cur) }
    }
    pub fn set_name(&mut self, i: usize, name: &str, scratch: &mut String) {
        let (a, b) = self.add_name(name, scratch);
        self.entries[i].name_off = a;
        self.entries[i].fold_off = b;
    }
    pub fn upsert(&mut self, frn: u64, parent_frn: u64, name: &str, dir: bool, scratch: &mut String) {
        let pf = parent_frn & FMASK;
        let parent = if pf == 5 {
            NOPARENT
        } else {
            match self.find(pf) {
                Some(p) => p,
                None => return,
            }
        };
        match self.find(frn) {
            Some(i) => {
                let i = i as usize;
                self.set_name(i, name, scratch);
                self.entries[i].parent = parent | if dir { DIR } else { 0 };
            }
            None => {
                let idx = self.push(frn, parent, name, dir, scratch);
                self.extra.insert(frn & FMASK, idx);
            }
        }
        self.dirty = true;
    }
    pub fn delete(&mut self, frn: u64) {
        if let Some(i) = self.find(frn) {
            self.entries[i as usize].parent |= DEL;
            self.dirty = true;
        }
    }
    /// Silinmişleri (ve soyundan gelenleri) atar, FRN sırasına dizer, arenayı yeniden kurar.
    pub fn compact(&mut self) {
        let n = self.entries.len();
        let mut dead = vec![0u8; n];
        for (i, e) in self.entries.iter().enumerate() {
            if e.parent & DEL != 0 {
                dead[i] = 2;
            }
        }
        let mut stack: Vec<usize> = Vec::new();
        for i in 0..n {
            if dead[i] != 0 {
                continue;
            }
            let mut cur = i;
            let res;
            loop {
                if dead[cur] != 0 {
                    res = dead[cur];
                    break;
                }
                stack.push(cur);
                let p = self.entries[cur].parent & PMASK;
                if p == NOPARENT {
                    res = 1;
                    break;
                }
                if p as usize >= n || stack.len() > 600 {
                    res = 2;
                    break;
                }
                cur = p as usize;
            }
            for s in stack.drain(..) {
                dead[s] = res;
            }
        }
        let mut order: Vec<u32> = (0..n as u32).filter(|&i| dead[i as usize] == 1).collect();
        if !order.windows(2).all(|w| self.frns[w[0] as usize] <= self.frns[w[1] as usize]) {
            order.sort_unstable_by_key(|&i| self.frns[i as usize]);
        }
        let mut map = vec![u32::MAX; n];
        for (ni, &oi) in order.iter().enumerate() {
            map[oi as usize] = ni as u32;
        }
        let mut ne: Vec<Entry> = Vec::with_capacity(order.len());
        let mut nf: Vec<u64> = Vec::with_capacity(order.len());
        let mut nd: Vec<u8> = Vec::with_capacity(self.data.len() / 2 + 1024);
        for &oi in &order {
            let e = self.entries[oi as usize];
            let p = e.parent & PMASK;
            let np = if p == NOPARENT { NOPARENT } else { map[p as usize] };
            let name_off = nd.len() as u32;
            nd.extend_from_slice(self.cstr(e.name_off));
            nd.push(0);
            let fold_off = if e.fold_off == e.name_off {
                name_off
            } else {
                let o = nd.len() as u32;
                nd.extend_from_slice(self.cstr(e.fold_off));
                nd.push(0);
                o
            };
            ne.push(Entry { name_off, fold_off, parent: (np & PMASK) | (e.parent & DIR) });
            nf.push(self.frns[oi as usize]);
        }
        self.entries = ne;
        self.frns = nf;
        self.data = nd;
        self.sorted_len = self.entries.len();
        self.extra.clear();
        self.entries.shrink_to_fit();
        self.frns.shrink_to_fit();
        self.data.shrink_to_fit();
    }
}

// ---------------------------------------------------------------- dışlamalar
#[derive(Clone, Default)]
pub struct Excl {
    pub patterns: Vec<Vec<u8>>,
    pub folders: Vec<String>,
    pub folder_set: HashSet<String>,
}
impl Excl {
    pub fn from(s: &Settings) -> Self {
        let patterns = s.exclude_patterns.iter().filter(|p| !p.trim().is_empty()).map(|p| crate::text::fold(p.trim()).into_bytes()).collect();
        let folders: Vec<String> = s.exclude_folders.iter().filter(|p| !p.trim().is_empty()).map(|p| p.trim().trim_end_matches('\\').to_string()).collect();
        let folder_set = folders.iter().map(|f| crate::text::fold(f)).collect();
        Self { patterns, folders, folder_set }
    }
    pub fn name_hit(&self, fold: &[u8]) -> bool {
        self.patterns.iter().any(|p| wild_match(p, fold))
    }
}

// ---------------------------------------------------------------- genel durum
pub struct IndexState {
    pub volumes: RwLock<Vec<Arc<RwLock<Volume>>>>,
    pub mode: AtomicU8,
    pub building: AtomicU8,
    pub stop: AtomicBool,
    pub generation: AtomicU64,
    pub dirty: AtomicBool,
}
pub static INDEX: LazyLock<IndexState> = LazyLock::new(|| IndexState {
    volumes: RwLock::new(Vec::new()),
    mode: AtomicU8::new(MODE_NONE),
    building: AtomicU8::new(0),
    stop: AtomicBool::new(false),
    generation: AtomicU64::new(0),
    dirty: AtomicBool::new(false),
});
static LAST_USN_FAIL: AtomicU64 = AtomicU64::new(0);
static MONITORS: LazyLock<Mutex<HashSet<char>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

pub fn snapshot_volumes() -> Vec<Arc<RwLock<Volume>>> {
    INDEX.volumes.read().map(|v| v.clone()).unwrap_or_default()
}
pub fn total_count() -> u64 {
    snapshot_volumes().iter().map(|v| v.read().map(|v| v.len() as u64).unwrap_or(0)).sum()
}
fn install(v: Volume) {
    let root = v.root.clone();
    let arc = Arc::new(RwLock::new(v));
    if let Ok(mut l) = INDEX.volumes.write() {
        if let Some(pos) = l.iter().position(|x| x.read().map(|x| x.root == root).unwrap_or(false)) {
            l[pos] = arc;
        } else {
            l.push(arc);
        }
    }
    INDEX.generation.fetch_add(1, Ordering::SeqCst);
    INDEX.dirty.store(true, Ordering::SeqCst);
}

// ---------------------------------------------------------------- sürücüler
pub struct Drive {
    pub letter: char,
    pub ntfs: bool,
}
pub fn fixed_drives() -> Vec<Drive> {
    let mut v = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = crate::wide(&format!("{letter}:\\"));
        unsafe {
            if GetDriveTypeW(PCWSTR(root.as_ptr())) != 3 {
                continue;
            }
            let mut fs = [0u16; 32];
            let ok = GetVolumeInformationW(PCWSTR(root.as_ptr()), None, None, None, None, Some(&mut fs)).is_ok();
            let name = String::from_utf16_lossy(&fs[..fs.iter().position(|&c| c == 0).unwrap_or(0)]);
            v.push(Drive { letter, ntfs: ok && name.eq_ignore_ascii_case("NTFS") });
        }
    }
    v
}

fn open_volume(letter: char) -> windows::core::Result<HANDLE> {
    let p = crate::wide(&format!("\\\\.\\{letter}:"));
    unsafe { CreateFileW(PCWSTR(p.as_ptr()), GENERIC_READ.0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }
}

fn ioctl(h: HANDLE, code: u32, inp: Option<&[u8]>, out: &mut [u8]) -> Result<u32, u32> {
    let mut ret = 0u32;
    let r = unsafe {
        DeviceIoControl(
            h,
            code,
            inp.map(|b| b.as_ptr() as *const _),
            inp.map_or(0, |b| b.len() as u32),
            Some(out.as_mut_ptr() as *mut _),
            out.len() as u32,
            Some(&mut ret),
            None,
        )
    };
    match r {
        Ok(()) => Ok(ret),
        Err(e) => Err((e.code().0 as u32) & 0xFFFF),
    }
}

fn rd_u64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn rd_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn rd_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}

/// (journal_id, first_usn, next_usn)
fn query_journal(h: HANDLE) -> Result<(u64, i64, i64), u32> {
    let mut out = [0u8; 64];
    match ioctl(h, FSCTL_QUERY_USN_JOURNAL, None, &mut out) {
        Ok(_) => Ok((rd_u64(&out, 0), rd_u64(&out, 8) as i64, rd_u64(&out, 16) as i64)),
        Err(1179) => {
            let mut cr = [0u8; 16];
            cr[..8].copy_from_slice(&(32u64 * 1024 * 1024).to_le_bytes());
            cr[8..].copy_from_slice(&(4u64 * 1024 * 1024).to_le_bytes());
            let mut o2 = [0u8; 8];
            let _ = ioctl(h, FSCTL_CREATE_USN_JOURNAL, Some(&cr), &mut o2);
            ioctl(h, FSCTL_QUERY_USN_JOURNAL, None, &mut out).map(|_| (rd_u64(&out, 0), rd_u64(&out, 8) as i64, rd_u64(&out, 16) as i64))
        }
        Err(e) => Err(e),
    }
}

fn decode_name(b: &[u8], scratch: &mut String) {
    scratch.clear();
    let it = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
    for c in char::decode_utf16(it) {
        scratch.push(c.unwrap_or('\u{fffd}'));
    }
}

// ---------------------------------------------------------------- MFT
pub fn build_mft(letter: char, excl: &Excl) -> Result<Volume, String> {
    let h = open_volume(letter).map_err(|e| format!("Birim açılamadı ({letter}:): {e}"))?;
    let res = build_mft_inner(h, letter, excl);
    unsafe {
        let _ = CloseHandle(h);
    }
    res
}

fn build_mft_inner(h: HANDLE, letter: char, excl: &Excl) -> Result<Volume, String> {
    let (jid, _first, next) = query_journal(h).map_err(|e| format!("USN günlüğü sorgulanamadı: {e}"))?;
    let mut vol = Volume::new(&format!("{letter}:\\"), true);
    vol.journal_id = jid;
    vol.next_usn = next;
    vol.entries.reserve(1 << 20);
    vol.frns.reserve(1 << 20);
    vol.data.reserve(32 << 20);
    let mut parents: Vec<u64> = Vec::with_capacity(1 << 20);
    let mut buf = vec![0u8; 1 << 20];
    let mut inp = [0u8; 24];
    inp[16..24].copy_from_slice(&i64::MAX.to_le_bytes());
    let mut scratch = String::new();
    let mut namebuf = String::new();
    loop {
        if INDEX.stop.load(Ordering::Relaxed) {
            return Err("iptal".into());
        }
        let got = match ioctl(h, FSCTL_ENUM_USN_DATA, Some(&inp), &mut buf) {
            Ok(n) => n as usize,
            Err(38) => break,
            Err(e) => {
                if vol.entries.is_empty() {
                    return Err(format!("MFT okunamadı (hata {e})"));
                }
                break;
            }
        };
        if got < 8 {
            break;
        }
        let next_frn = rd_u64(&buf, 0);
        let mut off = 8usize;
        while off + 60 <= got {
            let rl = rd_u32(&buf, off) as usize;
            if rl < 60 || off + rl > got {
                break;
            }
            if rd_u16(&buf, off + 4) == 2 {
                let frn = rd_u64(&buf, off + 8) & FMASK;
                let pfrn = rd_u64(&buf, off + 16);
                let attrs = rd_u32(&buf, off + 52);
                let nl = rd_u16(&buf, off + 56) as usize;
                let no = rd_u16(&buf, off + 58) as usize;
                if frn >= 24 && off + no + nl <= got {
                    decode_name(&buf[off + no..off + no + nl], &mut namebuf);
                    vol.push(frn, NOPARENT, &namebuf, attrs & 0x10 != 0, &mut scratch);
                    parents.push(pfrn);
                }
            }
            off += rl;
        }
        inp[..8].copy_from_slice(&next_frn.to_le_bytes());
    }
    finalize_mft(&mut vol, parents, excl);
    Ok(vol)
}

fn finalize_mft(vol: &mut Volume, mut parents: Vec<u64>, excl: &Excl) {
    let n = vol.entries.len();
    if !vol.frns.windows(2).all(|w| w[0] <= w[1]) {
        let mut order: Vec<u32> = (0..n as u32).collect();
        order.sort_unstable_by_key(|&i| vol.frns[i as usize]);
        vol.entries = order.iter().map(|&i| vol.entries[i as usize]).collect();
        vol.frns = order.iter().map(|&i| vol.frns[i as usize]).collect();
        parents = order.iter().map(|&i| parents[i as usize]).collect();
    }
    vol.sorted_len = n;
    for i in 0..n {
        let pf = parents[i] & FMASK;
        let dir = vol.entries[i].parent & DIR;
        let p = if pf == 5 {
            NOPARENT
        } else {
            match vol.find(pf) {
                Some(x) if x as usize != i => x,
                _ => {
                    vol.entries[i].parent = dir | DEL | NOPARENT;
                    continue;
                }
            }
        };
        vol.entries[i].parent = dir | p;
    }
    apply_exclusions(vol, excl);
    vol.compact();
}

fn apply_exclusions(vol: &mut Volume, excl: &Excl) {
    if !excl.patterns.is_empty() {
        let hits: Vec<usize> = (0..vol.entries.len()).filter(|&i| excl.name_hit(vol.fold_bytes(&vol.entries[i]))).collect();
        for i in hits {
            vol.entries[i].parent |= DEL;
        }
    }
    let letter = vol.root.chars().next().unwrap_or('C').to_ascii_lowercase();
    for f in &excl.folders {
        let ff = crate::text::fold(f);
        let mut chars = ff.chars();
        if chars.next() != Some(letter) || chars.next() != Some(':') {
            continue;
        }
        let comps: Vec<String> = ff[2..].split('\\').filter(|c| !c.is_empty()).map(|c| c.to_string()).collect();
        if let Some(i) = vol.resolve(&comps) {
            vol.entries[i as usize].parent |= DEL;
        }
    }
}

// ---------------------------------------------------------------- USN izleyici
fn usn_apply(vol: &mut Volume, buf: &[u8], got: usize, excl: &Excl, scratch: &mut String, namebuf: &mut String) {
    let mut off = 8usize;
    while off + 60 <= got {
        let rl = rd_u32(buf, off) as usize;
        if rl < 60 || off + rl > got {
            break;
        }
        if rd_u16(buf, off + 4) == 2 {
            let frn = rd_u64(buf, off + 8);
            let pfrn = rd_u64(buf, off + 16);
            let reason = rd_u32(buf, off + 40);
            let attrs = rd_u32(buf, off + 52);
            let nl = rd_u16(buf, off + 56) as usize;
            let no = rd_u16(buf, off + 58) as usize;
            if reason & 0x200 != 0 {
                vol.delete(frn);
            } else if reason & (0x100 | 0x2000) != 0 && off + no + nl <= got {
                decode_name(&buf[off + no..off + no + nl], namebuf);
                fold_into(namebuf, scratch);
                if !excl.name_hit(scratch.as_bytes()) {
                    vol.upsert(frn, pfrn, namebuf, attrs & 0x10 != 0, scratch);
                }
            }
        }
        off += rl;
    }
}

pub fn start_usn_monitor(letter: char, excl: Excl) {
    if let Ok(mut m) = MONITORS.lock() {
        if !m.insert(letter) {
            return;
        }
    }
    let r = std::thread::Builder::new().name(format!("alp-usn-{letter}")).spawn(move || {
        usn_loop(letter, &excl);
        if let Ok(mut m) = MONITORS.lock() {
            m.remove(&letter);
        }
    });
    if r.is_err() {
        if let Ok(mut m) = MONITORS.lock() {
            m.remove(&letter);
        }
    }
}

fn usn_loop(letter: char, excl: &Excl) {
    let root = format!("{letter}:\\");
    let Ok(h) = open_volume(letter) else { return };
    let mut buf = vec![0u8; 256 * 1024];
    let mut scratch = String::new();
    let mut namebuf = String::new();
    'outer: while !INDEX.stop.load(Ordering::Relaxed) {
        let vol = snapshot_volumes().into_iter().find(|v| v.read().map(|v| v.root == root && v.ntfs).unwrap_or(false));
        if let Some(vol) = vol {
            loop {
                let (jid, usn) = {
                    let v = vol.read().unwrap_or_else(|e| e.into_inner());
                    (v.journal_id, v.next_usn)
                };
                let mut inp = [0u8; 40];
                inp[..8].copy_from_slice(&usn.to_le_bytes());
                inp[8..12].copy_from_slice(&0x3300u32.to_le_bytes());
                inp[32..40].copy_from_slice(&jid.to_le_bytes());
                match ioctl(h, FSCTL_READ_USN_JOURNAL, Some(&inp), &mut buf) {
                    Ok(got) => {
                        let got = got as usize;
                        if got < 8 {
                            break;
                        }
                        let next = rd_u64(&buf, 0) as i64;
                        if let Ok(mut v) = vol.write() {
                            usn_apply(&mut v, &buf, got, excl, &mut scratch, &mut namebuf);
                            v.next_usn = next;
                            if v.dirty {
                                INDEX.dirty.store(true, Ordering::SeqCst);
                            }
                        }
                        if got <= 8 {
                            break;
                        }
                    }
                    Err(e) => {
                        unsafe {
                            let _ = CloseHandle(h);
                        }
                        let now = crate::text::now_secs();
                        let last = LAST_USN_FAIL.swap(now, Ordering::SeqCst);
                        if now.saturating_sub(last) < 300 {
                            crate::log_warn("index", &format!("{letter}: USN günlüğü tekrar okunamadı ({e}); izleme durduruldu"));
                            if let Ok(mut m) = MONITORS.lock() {
                                m.remove(&letter);
                            }
                            return;
                        }
                        crate::log_warn("index", &format!("{letter}: USN günlüğü okunamadı ({e}); yeniden kuruluyor"));
                        // izleyici bitince kendi kaydını siler; yeniden kurulum yenisini başlatır
                        if let Ok(mut m) = MONITORS.lock() {
                            m.remove(&letter);
                        }
                        rebuild_drive(letter, true);
                        return;
                    }
                }
            }
        }
        for _ in 0..10 {
            if INDEX.stop.load(Ordering::Relaxed) {
                break 'outer;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    unsafe {
        let _ = CloseHandle(h);
    }
}

fn snapshot_valid(letter: char, v: &Volume) -> bool {
    let Ok(h) = open_volume(letter) else { return false };
    let r = query_journal(h);
    unsafe {
        let _ = CloseHandle(h);
    }
    match r {
        Ok((id, first, _)) => id == v.journal_id && v.next_usn >= first && v.ntfs,
        Err(_) => false,
    }
}

// ---------------------------------------------------------------- dizin yürüyüşü (yönetici olmadan)
pub fn build_walk(root: &str, excl: &Excl) -> Volume {
    let vol = Mutex::new(Volume::new(root, false));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(16).thread_name(|i| format!("alp-walk-{i}")).build().ok();
    let run = || {
        rayon::scope(|s| {
            walk_dir(s, std::path::PathBuf::from(root), NOPARENT, &vol, excl);
        })
    };
    match pool {
        Some(p) => p.install(run),
        None => run(),
    }
    let mut v = vol.into_inner().unwrap_or_else(|e| e.into_inner());
    v.sorted_len = v.entries.len();
    v.entries.shrink_to_fit();
    v.frns.shrink_to_fit();
    v.data.shrink_to_fit();
    v
}

fn walk_dir<'s>(scope: &rayon::Scope<'s>, path: std::path::PathBuf, parent: u32, vol: &'s Mutex<Volume>, excl: &'s Excl) {
    use std::os::windows::fs::MetadataExt;
    if INDEX.stop.load(Ordering::Relaxed) {
        return;
    }
    let Ok(rd) = std::fs::read_dir(&path) else { return };
    let mut items: Vec<(String, bool, bool)> = Vec::new();
    let mut fold = String::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let attrs = e.metadata().map(|m| m.file_attributes()).unwrap_or(0);
        let is_dir = attrs & 0x10 != 0;
        let descend = is_dir && attrs & 0x400 == 0;
        fold_into(&name, &mut fold);
        if excl.name_hit(fold.as_bytes()) {
            continue;
        }
        if is_dir && !excl.folder_set.is_empty() {
            let full = crate::text::fold(&path.join(&name).to_string_lossy());
            if excl.folder_set.contains(full.trim_end_matches('\\')) {
                continue;
            }
        }
        items.push((name, is_dir, descend));
    }
    if items.is_empty() {
        return;
    }
    let mut subs: Vec<(u32, std::path::PathBuf)> = Vec::new();
    {
        let mut v = vol.lock().unwrap_or_else(|e| e.into_inner());
        let mut scratch = String::new();
        for (name, is_dir, descend) in &items {
            let idx = v.entries.len() as u64;
            let id = v.push(idx, parent, name, *is_dir, &mut scratch);
            if *descend {
                subs.push((id, path.join(name)));
            }
        }
    }
    for (id, p) in subs {
        scope.spawn(move |s| walk_dir(s, p, id, vol, excl));
    }
}

// ---------------------------------------------------------------- canlı izleme (ReadDirectoryChangesW)
pub fn start_watcher(dir: String) {
    std::thread::Builder::new()
        .name("alp-watch".into())
        .spawn(move || watch_loop(&dir))
        .ok();
}

fn watch_loop(dir: &str) {
    let p = crate::wide(dir);
    let h = unsafe {
        CreateFileW(
            PCWSTR(p.as_ptr()),
            0x0001,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    };
    let Ok(h) = h else { return };
    let mut buf = vec![0u8; 256 * 1024];
    let mut cache: HashMap<String, u32> = HashMap::new();
    let mut cache_gen = INDEX.generation.load(Ordering::SeqCst);
    let letter = dir.chars().next().unwrap_or('C').to_ascii_uppercase();
    let root = format!("{letter}:\\");
    let mut scratch = String::new();
    let excl = Excl::from(&Settings::load());
    while !INDEX.stop.load(Ordering::Relaxed) {
        let mut ret = 0u32;
        let r = unsafe {
            ReadDirectoryChangesW(h, buf.as_mut_ptr() as *mut _, buf.len() as u32, true, FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME, Some(&mut ret), None, None)
        };
        if r.is_err() {
            break;
        }
        if ret == 0 {
            continue;
        }
        let mut evs: Vec<(u32, String)> = Vec::new();
        let mut off = 0usize;
        loop {
            let next = rd_u32(&buf, off) as usize;
            let action = rd_u32(&buf, off + 4);
            let nl = rd_u32(&buf, off + 8) as usize;
            let it = buf[off + 12..off + 12 + nl].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
            let rel: String = char::decode_utf16(it).map(|c| c.unwrap_or('\u{fffd}')).collect();
            evs.push((action, rel));
            if next == 0 {
                break;
            }
            off += next;
        }
        if evs.len() > 800 {
            continue;
        }
        let Some(vol) = snapshot_volumes().into_iter().find(|v| v.read().map(|v| v.root == root && !v.ntfs).unwrap_or(false)) else {
            continue;
        };
        let g = INDEX.generation.load(Ordering::SeqCst);
        if g != cache_gen {
            cache.clear();
            cache_gen = g;
        }
        for (action, rel) in evs {
            let full = format!("{}\\{}", dir.trim_end_matches('\\'), rel);
            if full.len() < 4 {
                continue;
            }
            let comps: Vec<String> = full[3..].split('\\').filter(|c| !c.is_empty()).map(crate::text::fold).collect();
            if comps.is_empty() || comps.iter().any(|c| excl.name_hit(c.as_bytes())) {
                continue;
            }
            let parent_key = comps[..comps.len() - 1].join("\\");
            let parent_idx = if comps.len() == 1 {
                Some(NOPARENT)
            } else if let Some(&i) = cache.get(&parent_key) {
                Some(i)
            } else {
                let r = vol.read().ok().and_then(|v| v.resolve(&comps[..comps.len() - 1]));
                if let Some(i) = r {
                    cache.insert(parent_key.clone(), i);
                }
                r
            };
            let Some(pi) = parent_idx else { continue };
            let leaf = &comps[comps.len() - 1];
            match action {
                1 | 5 => {
                    let Ok(meta) = std::fs::metadata(&full) else { continue };
                    let real = full.rsplit('\\').next().unwrap_or("").to_string();
                    if let Ok(mut v) = vol.write() {
                        let exists = (0..v.entries.len()).any(|i| (v.entries[i].parent & PMASK) == pi && v.entries[i].parent & DEL == 0 && v.fold_bytes(&v.entries[i]) == leaf.as_bytes());
                        if !exists {
                            let idx = v.entries.len() as u64;
                            let id = v.push(idx, pi, &real, meta.is_dir(), &mut scratch);
                            v.extra.insert(idx, id);
                            v.dirty = true;
                            if meta.is_dir() {
                                cache.insert(comps.join("\\"), id);
                            }
                        }
                    }
                }
                2 | 4 => {
                    if let Ok(mut v) = vol.write() {
                        let hit = (0..v.entries.len()).find(|&i| (v.entries[i].parent & PMASK) == pi && v.entries[i].parent & DEL == 0 && v.fold_bytes(&v.entries[i]) == leaf.as_bytes());
                        if let Some(i) = hit {
                            v.entries[i].parent |= DEL;
                            v.dirty = true;
                        }
                    }
                    cache.remove(&comps.join("\\"));
                }
                _ => {}
            }
            INDEX.dirty.store(true, Ordering::SeqCst);
        }
    }
    unsafe {
        let _ = CloseHandle(h);
    }
}

// ---------------------------------------------------------------- anlık görüntü
const MAGIC: u64 = 0x0031_5844_4950_4C41;

fn snap_path() -> std::path::PathBuf {
    crate::settings::data_dir().join("index.bin")
}

fn as_bytes<T>(v: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}
fn as_bytes_mut<T>(v: &mut [T]) -> &mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(v.as_mut_ptr() as *mut u8, std::mem::size_of_val(v)) }
}

pub fn save_snapshot() {
    let vols = snapshot_volumes();
    if vols.is_empty() || INDEX.building.load(Ordering::SeqCst) > 0 {
        return;
    }
    let tmp = snap_path().with_extension("tmp");
    let res = (|| -> std::io::Result<()> {
        let f = std::fs::File::create(&tmp)?;
        let mut enc = zstd::stream::write::Encoder::new(std::io::BufWriter::with_capacity(1 << 20, f), 3)?;
        enc.write_all(&MAGIC.to_le_bytes())?;
        enc.write_all(&[INDEX.mode.load(Ordering::SeqCst)])?;
        enc.write_all(&(vols.len() as u32).to_le_bytes())?;
        for v in &vols {
            {
                let mut w = v.write().unwrap_or_else(|e| e.into_inner());
                if !w.extra.is_empty() || w.entries.iter().any(|e| e.parent & DEL != 0) {
                    w.compact();
                    // dizinler değişti: izleyicinin önbelleği geçersiz
                    INDEX.generation.fetch_add(1, Ordering::SeqCst);
                }
            }
            let v = v.read().unwrap_or_else(|e| e.into_inner());
            let rb = v.root.as_bytes();
            enc.write_all(&(rb.len() as u32).to_le_bytes())?;
            enc.write_all(rb)?;
            enc.write_all(&[v.ntfs as u8])?;
            enc.write_all(&v.journal_id.to_le_bytes())?;
            enc.write_all(&v.next_usn.to_le_bytes())?;
            enc.write_all(&(v.entries.len() as u64).to_le_bytes())?;
            enc.write_all(&(v.data.len() as u64).to_le_bytes())?;
            enc.write_all(as_bytes(&v.entries))?;
            enc.write_all(as_bytes(&v.frns))?;
            enc.write_all(&v.data)?;
        }
        enc.finish()?.flush()?;
        Ok(())
    })();
    match res {
        Ok(()) => {
            let _ = std::fs::rename(&tmp, snap_path());
            INDEX.dirty.store(false, Ordering::SeqCst);
        }
        Err(e) => {
            crate::log_warn("index", &format!("anlık görüntü yazılamadı: {e}"));
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

pub fn load_snapshot() -> Option<(u8, Vec<Volume>)> {
    let f = std::fs::File::open(snap_path()).ok()?;
    let mut d = zstd::stream::read::Decoder::new(std::io::BufReader::with_capacity(1 << 20, f)).ok()?;
    let mut b8 = [0u8; 8];
    d.read_exact(&mut b8).ok()?;
    if u64::from_le_bytes(b8) != MAGIC {
        return None;
    }
    let mut b1 = [0u8; 1];
    d.read_exact(&mut b1).ok()?;
    let mode = b1[0];
    let mut b4 = [0u8; 4];
    d.read_exact(&mut b4).ok()?;
    let nv = u32::from_le_bytes(b4);
    if nv > 64 {
        return None;
    }
    let mut out = Vec::new();
    for _ in 0..nv {
        d.read_exact(&mut b4).ok()?;
        let rl = u32::from_le_bytes(b4) as usize;
        if rl > 16 {
            return None;
        }
        let mut rb = vec![0u8; rl];
        d.read_exact(&mut rb).ok()?;
        d.read_exact(&mut b1).ok()?;
        let ntfs = b1[0] != 0;
        d.read_exact(&mut b8).ok()?;
        let journal_id = u64::from_le_bytes(b8);
        d.read_exact(&mut b8).ok()?;
        let next_usn = i64::from_le_bytes(b8);
        d.read_exact(&mut b8).ok()?;
        let n = u64::from_le_bytes(b8) as usize;
        d.read_exact(&mut b8).ok()?;
        let dl = u64::from_le_bytes(b8) as usize;
        if n > 300_000_000 || dl > 4_000_000_000 {
            return None;
        }
        let mut v = Volume::new(&String::from_utf8(rb).ok()?, ntfs);
        v.journal_id = journal_id;
        v.next_usn = next_usn;
        v.entries = vec![Entry::default(); n];
        d.read_exact(as_bytes_mut(&mut v.entries)).ok()?;
        v.frns = vec![0u64; n];
        d.read_exact(as_bytes_mut(&mut v.frns)).ok()?;
        v.data = vec![0u8; dl];
        d.read_exact(&mut v.data).ok()?;
        v.sorted_len = n;
        if v.entries.iter().any(|e| e.name_off as usize >= dl || e.fold_off as usize >= dl || (e.parent & PMASK != NOPARENT && (e.parent & PMASK) as usize >= n)) {
            return None;
        }
        out.push(v);
    }
    Some((mode, out))
}

// ---------------------------------------------------------------- orkestrasyon
struct BuildGuard;
impl BuildGuard {
    fn new() -> Self {
        INDEX.building.fetch_add(1, Ordering::SeqCst);
        BuildGuard
    }
}
impl Drop for BuildGuard {
    fn drop(&mut self) {
        INDEX.building.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Tek sürücüyü yeniden kurar (NTFS+yönetici -> MFT; aksi halde yürüyüş).
pub fn rebuild_drive(letter: char, elevated: bool) {
    let excl = Excl::from(&Settings::load());
    let ntfs = fixed_drives().iter().any(|d| d.letter == letter && d.ntfs);
    let _ = std::thread::Builder::new().name(format!("alp-build-{letter}")).spawn(move || {
        let _g = BuildGuard::new();
        let t = std::time::Instant::now();
        if ntfs && elevated {
            match build_mft(letter, &excl) {
                Ok(v) => {
                    crate::log_info("index", &format!("{letter}: MFT {} öğe, {} ms", v.len(), t.elapsed().as_millis()));
                    install(v);
                    start_usn_monitor(letter, excl);
                    return;
                }
                Err(e) => crate::log_warn("index", &format!("{letter}: MFT başarısız ({e}); yürüyüşe düşülüyor")),
            }
        }
        let v = build_walk(&format!("{letter}:\\"), &excl);
        crate::log_info("index", &format!("{letter}: yürüyüş {} öğe, {} ms", v.len(), t.elapsed().as_millis()));
        install(v);
    });
}

pub fn rebuild_all(elevated: bool) {
    INDEX.mode.store(if elevated { MODE_NTFS } else { MODE_WALK }, Ordering::SeqCst);
    for d in fixed_drives() {
        rebuild_drive(d.letter, elevated);
    }
}

/// Açılış: anlık görüntüyü yükle, gerekirse güncelle.
pub fn start(elevated: bool) {
    let excl = Excl::from(&Settings::load());
    INDEX.mode.store(if elevated { MODE_NTFS } else { MODE_WALK }, Ordering::SeqCst);
    let _ = std::thread::Builder::new().name("alp-index-start".into()).spawn(move || {
        let drives = fixed_drives();
        let mut pending: Vec<char> = drives.iter().map(|d| d.letter).collect();
        if let Some((_mode, vols)) = load_snapshot() {
            crate::log_info("index", &format!("anlık görüntü yüklendi ({} birim)", vols.len()));
            for v in vols {
                let letter = v.root.chars().next().unwrap_or('C');
                if !drives.iter().any(|d| d.letter == letter) {
                    continue;
                }
                if elevated {
                    if v.ntfs && snapshot_valid(letter, &v) {
                        install(v);
                        start_usn_monitor(letter, excl.clone());
                        pending.retain(|c| *c != letter);
                    }
                } else {
                    install(v); // eski görüntü hemen kullanılır, aşağıda arka planda tazelenir
                }
            }
        }
        for l in pending {
            rebuild_drive(l, elevated);
        }
        if !elevated {
            let prof = std::env::var("USERPROFILE").unwrap_or_default();
            if prof.len() > 3 {
                start_watcher(prof);
            }
        }
    });
}

pub fn status_text() -> String {
    let n = total_count();
    let b = INDEX.building.load(Ordering::SeqCst);
    let mode = if INDEX.mode.load(Ordering::SeqCst) == MODE_NTFS { "NTFS hızlı mod" } else { "standart mod" };
    if b > 0 {
        format!("Dizin oluşturuluyor… {} öğe · {}", crate::text::fmt_num(n), mode)
    } else if n == 0 {
        "Dizin hazırlanıyor…".to_string()
    } else {
        format!("{} öğe dizinlendi · {}", crate::text::fmt_num(n), mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(frn: u64, parent: u64, reason: u32, attrs: u32, name: &str) -> Vec<u8> {
        let nb: Vec<u8> = name.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let len = (60 + nb.len() + 7) & !7;
        let mut r = vec![0u8; len];
        r[..4].copy_from_slice(&(len as u32).to_le_bytes());
        r[4..6].copy_from_slice(&2u16.to_le_bytes());
        r[8..16].copy_from_slice(&frn.to_le_bytes());
        r[16..24].copy_from_slice(&parent.to_le_bytes());
        r[40..44].copy_from_slice(&reason.to_le_bytes());
        r[52..56].copy_from_slice(&attrs.to_le_bytes());
        r[56..58].copy_from_slice(&(nb.len() as u16).to_le_bytes());
        r[58..60].copy_from_slice(&60u16.to_le_bytes());
        r[60..60 + nb.len()].copy_from_slice(&nb);
        r
    }

    #[test]
    fn mft_finalize_and_usn() {
        let mut v = Volume::new("C:\\", true);
        let mut sc = String::new();
        let rows = [(50u64, 5u64, "node_modules", true), (40, 5, "Users", true), (51, 50, "x.js", false), (30, 40, "Çalışma", true), (60, 999, "yetim", false), (31, 30, "Rapor.PDF", false)];
        let mut parents = Vec::new();
        for (f, p, n, d) in rows {
            v.push(f, NOPARENT, n, d, &mut sc);
            parents.push(p | (7u64 << 48));
        }
        let s = Settings::default();
        finalize_mft(&mut v, parents, &Excl::from(&s));
        assert_eq!(v.len(), 3);
        let i = v.find(31).unwrap() as usize;
        assert_eq!(v.path(i), "C:\\Users\\Çalışma\\Rapor.PDF");
        assert!(v.find(51).is_none() && v.find(60).is_none());
        let mut buf = vec![0u8; 8];
        buf.extend(rec(70, 40, 0x100, 0, "Yeni.TXT"));
        buf.extend(rec(31, 30, 0x2000, 0, "Baska.pdf"));
        buf.extend(rec(70, 40, 0x200, 0, "Yeni.TXT"));
        buf.extend(rec(71, 40, 0x100, 0, "Kalan.txt"));
        let n = buf.len();
        let (mut a, mut b) = (String::new(), String::new());
        usn_apply(&mut v, &buf, n, &Excl::default(), &mut a, &mut b);
        assert_eq!(v.path(v.find(31).unwrap() as usize), "C:\\Users\\Çalışma\\Baska.pdf");
        assert_eq!(v.path(v.find(71).unwrap() as usize), "C:\\Users\\Kalan.txt");
        v.compact();
        assert!(v.find(70).is_none());
        assert_eq!(v.len(), 4);
        assert_eq!(v.path(v.find(71).unwrap() as usize), "C:\\Users\\Kalan.txt");
    }
}
