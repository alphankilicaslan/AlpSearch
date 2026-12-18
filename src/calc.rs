//! Basit hesap makinesi: + - * / ^ % parantez, sqrt/sin/cos/tan/log/ln/abs, pi, e.

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i] == b' ' {
            self.i += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }
    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        loop {
            match self.peek() {
                Some(b'+') => {
                    self.i += 1;
                    v += self.term()?;
                }
                Some(b'-') => {
                    self.i += 1;
                    v -= self.term()?;
                }
                _ => return Some(v),
            }
        }
    }
    fn term(&mut self) -> Option<f64> {
        let mut v = self.power()?;
        loop {
            match self.peek() {
                Some(b'*') | Some(b'x') => {
                    self.i += 1;
                    v *= self.power()?;
                }
                Some(b'/') => {
                    self.i += 1;
                    let d = self.power()?;
                    v /= d;
                }
                _ => return Some(v),
            }
        }
    }
    fn power(&mut self) -> Option<f64> {
        let b = self.unary()?;
        if self.peek() == Some(b'^') {
            self.i += 1;
            let e = self.power()?;
            return Some(b.powf(e));
        }
        Some(b)
    }
    fn unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(b'-') => {
                self.i += 1;
                Some(-self.unary()?)
            }
            Some(b'+') => {
                self.i += 1;
                self.unary()
            }
            _ => self.postfix(),
        }
    }
    fn postfix(&mut self) -> Option<f64> {
        let mut v = self.atom()?;
        while self.peek() == Some(b'%') {
            self.i += 1;
            v /= 100.0;
        }
        Some(v)
    }
    fn atom(&mut self) -> Option<f64> {
        match self.peek()? {
            b'(' => {
                self.i += 1;
                let v = self.expr()?;
                if self.peek()? != b')' {
                    return None;
                }
                self.i += 1;
                Some(v)
            }
            c if c.is_ascii_digit() || c == b'.' || c == b',' => {
                let st = self.i;
                while self.i < self.s.len() && (self.s[self.i].is_ascii_digit() || self.s[self.i] == b'.' || self.s[self.i] == b',') {
                    self.i += 1;
                }
                std::str::from_utf8(&self.s[st..self.i]).ok()?.replace(',', ".").parse().ok()
            }
            c if c.is_ascii_alphabetic() => {
                let st = self.i;
                while self.i < self.s.len() && self.s[self.i].is_ascii_alphabetic() {
                    self.i += 1;
                }
                let name = std::str::from_utf8(&self.s[st..self.i]).ok()?.to_ascii_lowercase();
                match name.as_str() {
                    "pi" => return Some(std::f64::consts::PI),
                    "e" => return Some(std::f64::consts::E),
                    _ => {}
                }
                if self.peek()? != b'(' {
                    return None;
                }
                self.i += 1;
                let a = self.expr()?;
                if self.peek()? != b')' {
                    return None;
                }
                self.i += 1;
                Some(match name.as_str() {
                    "sqrt" | "kok" => a.sqrt(),
                    "sin" => a.to_radians().sin(),
                    "cos" => a.to_radians().cos(),
                    "tan" => a.to_radians().tan(),
                    "log" => a.log10(),
                    "ln" => a.ln(),
                    "abs" => a.abs(),
                    _ => return None,
                })
            }
            _ => None,
        }
    }
}

/// Sorgu bir matematik ifadesiyse Türkçe biçimli sonucu döndürür.
pub fn eval(q: &str) -> Option<String> {
    let q = q.trim().trim_end_matches('=').trim();
    if q.is_empty() || !q.bytes().any(|b| b.is_ascii_digit()) || !q.is_ascii() {
        return None;
    }
    let has_op = q.bytes().any(|b| matches!(b, b'+' | b'*' | b'/' | b'^' | b'%' | b'(' | b'x')) || q[1..].contains('-') || q.contains("sqrt") || q.contains("pi");
    if !has_op {
        return None;
    }
    let mut p = P { s: q.as_bytes(), i: 0 };
    let v = p.expr()?;
    p.ws();
    if p.i != q.len() || !v.is_finite() {
        return None;
    }
    let mut s = if v.abs() >= 1e15 || (v != 0.0 && v.abs() < 1e-9) {
        format!("{v:e}")
    } else {
        let t = format!("{:.10}", v);
        t.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    if s == "-0" {
        s = "0".into();
    }
    Some(s.replace('.', ","))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn t() {
        assert_eq!(eval("2+2*3").unwrap(), "8");
        assert_eq!(eval("(1+2)^2/4").unwrap(), "2,25");
        assert_eq!(eval("200*10%").unwrap(), "20");
        assert!(eval("2024").is_none());
        assert!(eval("hello").is_none());
        assert_eq!(eval("sqrt(16)").unwrap(), "4");
    }
}
