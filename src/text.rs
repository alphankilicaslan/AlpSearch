//! Metin yardımcıları: Türkçe duyarsız katlama, sayı/boyut/tarih biçimleme.

/// Bir karakteri arama için katlar (küçük harf + aksan/Türkçe karakter sadeleştirme).
#[inline]
pub fn fold_char(c: char, out: &mut String) {
    if c.is_ascii() {
        out.push(c.to_ascii_lowercase());
        return;
    }
    match c {
        'İ' | 'ı' | 'I' => out.push('i'),
        '\u{307}' => {}
        _ => {
            for l in c.to_lowercase() {
                match l {
                    'ç' => out.push('c'),
                    'ğ' => out.push('g'),
                    'ö' | 'ó' | 'ò' | 'ô' | 'õ' | 'ø' => out.push('o'),
                    'ş' | 'š' => out.push('s'),
                    'ü' | 'ú' | 'ù' | 'û' => out.push('u'),
                    'â' | 'á' | 'à' | 'ä' | 'ã' | 'å' => out.push('a'),
                    'é' | 'è' | 'ê' | 'ë' => out.push('e'),
                    'í' | 'ì' | 'î' | 'ï' => out.push('i'),
                    'ñ' => out.push('n'),
                    'ý' | 'ÿ' => out.push('y'),
                    'ß' => out.push_str("ss"),
                    '\u{307}' => {}
                    o => out.push(o),
                }
            }
        }
    }
}

pub fn fold_into(s: &str, out: &mut String) {
    out.clear();
    if s.is_ascii() {
        out.extend(s.bytes().map(|b| b.to_ascii_lowercase() as char));
        return;
    }
    for c in s.chars() {
        fold_char(c, out);
    }
}

pub fn fold(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    fold_into(s, &mut o);
    o
}

/// Basit joker (*, ?) eşleme; her iki taraf da katlanmış olmalı.
pub fn wild_match(pat: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut mark) = (usize::MAX, 0usize);
    while t < text.len() {
        if p < pat.len() && (pat[p] == b'?' || pat[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == b'*' {
            star = p;
            mark = t;
            p += 1;
        } else if star != usize::MAX {
            p = star + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == b'*' {
        p += 1;
    }
    p == pat.len()
}

/// 1834221 -> "1.834.221"
pub fn fmt_num(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            o.push('.');
        }
        o.push(c);
    }
    o
}

pub fn fmt_size(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < 4 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{} B", b)
    } else {
        format!("{:.1} {}", v, U[i]).replace('.', ",")
    }
}

/// FILETIME (100 ns, 1601) -> "gg.aa.yyyy"
pub fn fmt_date(ft: u64) -> String {
    if ft == 0 {
        return String::new();
    }
    let secs = (ft / 10_000_000) as i64 - 11_644_473_600;
    let days = secs.div_euclid(86_400);
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{:02}.{:02}.{}", d, m, y)
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folds() {
        assert_eq!(fold("Çalışma"), "calisma");
        assert_eq!(fold("İSTANBUL ışık"), "istanbul isik");
        assert!(wild_match(b"*.tmp", b"a.tmp"));
        assert_eq!(fmt_num(1834221), "1.834.221");
    }
}
