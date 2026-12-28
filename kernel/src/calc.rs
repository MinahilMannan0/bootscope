//! Works out formulas like "2 + 3 * sin(30)". Used by the Calculator and by
//! the shell command `calc`.
//!
//! A "recursive descent" parser: one function for each strength of operator.
//! `sum` asks `product` for its parts, `product` asks `power`, and so on, so
//! that 2 + 3 * 4 multiplies first.

use alloc::format;
use alloc::string::String;
use core::f64::consts::{E, PI};

pub struct Parser<'a> {
    rest: &'a str,
    degrees: bool,
    last: f64, // the previous result, called "ans"
    depth: u32,
}

type Result = core::result::Result<f64, &'static str>;

pub fn work_out(formula: &str, degrees: bool, last: f64) -> Result {
    let mut p = Parser { rest: formula, degrees, last, depth: 0 };
    let value = p.sum()?;
    p.skip();
    match p.rest.chars().next() {
        None if value.is_finite() => Ok(value),
        None => Err("Not a number"),
        Some(')') => Err("A ( is missing"),
        Some(_) => Err("Unfinished formula"),
    }
}

/// Write a number the way people do: no useless zeros, no 0.30000000000000004.
pub fn show(v: f64) -> String {
    if v == 0.0 {
        return String::from("0");
    }
    let size = libm::fabs(v);
    if !(1e-7..1e15).contains(&size) {
        let s = format!("{v:.9e}");
        let (number, exponent) = s.split_once('e').unwrap_or((&s, "0"));
        let number = if number.contains('.') { number.trim_end_matches('0').trim_end_matches('.') } else { number };
        return format!("{number}e{exponent}");
    }
    // 14 digits in total; an f64 is not exact beyond that.
    let before = libm::log10(size).max(0.0) as usize;
    let s = format!("{v:.*}", 14usize.saturating_sub(before + 1).min(12));
    String::from(if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { &s })
}

impl<'a> Parser<'a> {
    fn skip(&mut self) {
        self.rest = self.rest.trim_start();
    }

    /// If one of these signs comes next, take it.
    fn take(&mut self, signs: &[char]) -> Option<char> {
        self.skip();
        let c = self.rest.chars().next().filter(|c| signs.contains(c))?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }

    fn sum(&mut self) -> Result {
        self.depth += 1;
        if self.depth > 60 {
            return Err("Too many brackets");
        }
        let mut value = self.product()?;
        while let Some(op) = self.take(&['+', '-', '−']) {
            let next = self.product()?;
            value = if op == '+' { value + next } else { value - next };
        }
        self.depth -= 1;
        Ok(value)
    }

    fn product(&mut self) -> Result {
        let mut value = self.signed()?;
        loop {
            if let Some(op) = self.take(&['*', '×', '/', '÷']) {
                let next = self.signed()?;
                if matches!(op, '/' | '÷') {
                    if next == 0.0 {
                        return Err("Cannot divide by 0");
                    }
                    value /= next;
                } else {
                    value *= next;
                }
                continue;
            }
            self.skip();
            if let Some(rest) = self.rest.strip_prefix("mod") {
                self.rest = rest;
                let next = self.signed()?;
                if next == 0.0 {
                    return Err("Cannot divide by 0");
                }
                value -= next * libm::floor(value / next);
                continue;
            }
            // "2π" and "3(4+5)" mean times.
            match self.rest.chars().next() {
                Some(c) if c == '(' || c == 'π' || c == '√' || c.is_ascii_alphabetic() => value *= self.power()?,
                _ => return Ok(value),
            }
        }
    }

    fn signed(&mut self) -> Result {
        let mut minus = false;
        while let Some(c) = self.take(&['-', '−', '+']) {
            minus ^= c != '+';
        }
        let value = self.power()?;
        Ok(if minus { -value } else { value })
    }

    fn power(&mut self) -> Result {
        let mut value = self.atom()?;
        // What stands behind a number: 5!  50%  3²
        loop {
            match self.take(&['!', '%', '²', '³', '°']) {
                Some('!') => {
                    if value < 0.0 || value != libm::floor(value) {
                        return Err("! needs a whole number");
                    }
                    if value > 170.0 {
                        return Err("Too large");
                    }
                    value = (1..=value as u32).fold(1.0, |a, n| a * n as f64);
                }
                Some('%') => value /= 100.0,
                Some('²') => value *= value,
                Some('³') => value *= value * value,
                Some(_) => value *= PI / 180.0,
                None => break,
            }
        }
        if self.take(&['^']).is_some() {
            value = libm::pow(value, self.signed()?); // 2^3^2 = 2^(3^2)
        }
        Ok(value)
    }

    fn atom(&mut self) -> Result {
        if self.take(&['(']).is_some() {
            let value = self.sum()?;
            self.take(&[')']); // the last ones may be left out
            return Ok(value);
        }
        if self.take(&['π']).is_some() {
            return Ok(PI);
        }
        if self.take(&['√']).is_some() {
            return Self::root(self.atom()?);
        }
        let first = self.rest.chars().next().ok_or("Unfinished formula")?;
        if first.is_ascii_digit() || first == '.' {
            return self.number();
        }
        if !first.is_ascii_alphabetic() {
            return Err("Unfinished formula");
        }
        let len = self.rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(self.rest.len());
        let name = &self.rest[..len];
        self.rest = &self.rest[len..];
        match name {
            "pi" => return Ok(PI),
            "e" => return Ok(E),
            "ans" => return Ok(self.last),
            _ => {}
        }
        let (into, back) = if self.degrees { (PI / 180.0, 180.0 / PI) } else { (1.0, 1.0) };
        // sin⁻¹ is written asin.
        let f: fn(f64) -> f64 = match name {
            "sin" | "cos" | "tan" | "asin" | "acos" | "atan" => |x| x,
            "sqrt" => {
                let x = self.atom()?;
                return Self::root(x);
            }
            "cbrt" => libm::cbrt,
            "ln" => libm::log,
            "log" => libm::log10,
            "exp" => libm::exp,
            "abs" => libm::fabs,
            "round" => libm::round,
            "floor" => libm::floor,
            "ceil" => libm::ceil,
            "sinh" => libm::sinh,
            "cosh" => libm::cosh,
            "tanh" => libm::tanh,
            _ => return Err("Unknown word"),
        };
        let x = self.atom()?;
        let clean = |v: f64| if libm::fabs(v) < 1e-15 { 0.0 } else { v }; // sin(180) is 0, not 1e-16
        Ok(match name {
            "sin" => clean(libm::sin(x * into)),
            "cos" => clean(libm::cos(x * into)),
            "tan" => {
                if clean(libm::cos(x * into)) == 0.0 {
                    return Err("tan has no value here");
                }
                clean(libm::tan(x * into))
            }
            "asin" | "acos" if !(-1.0..=1.0).contains(&x) => return Err("Must be between -1 and 1"),
            "asin" => libm::asin(x) * back,
            "acos" => libm::acos(x) * back,
            "atan" => libm::atan(x) * back,
            "ln" | "log" if x <= 0.0 => return Err("Needs a number above 0"),
            _ => f(x),
        })
    }

    fn root(x: f64) -> Result {
        if x < 0.0 { Err("No root of a negative number") } else { Ok(libm::sqrt(x)) }
    }

    fn number(&mut self) -> Result {
        let bytes = self.rest.as_bytes();
        let digits = |from: usize| bytes[from..].iter().take_while(|b| b.is_ascii_digit()).count();
        let mut len = digits(0);
        if bytes.get(len) == Some(&b'.') {
            len += 1 + digits(len + 1);
        }
        // 1e6, 2e-3 (but "2e" is 2 times e)
        if bytes.get(len) == Some(&b'e') {
            let sign = usize::from(matches!(bytes.get(len + 1), Some(b'-' | b'+')));
            let n = digits((len + 1 + sign).min(bytes.len()));
            if n > 0 {
                len += 1 + sign + n;
            }
        }
        let value = self.rest[..len].parse().map_err(|_| "Unfinished formula")?;
        self.rest = &self.rest[len..];
        Ok(value)
    }
}

// ---------------------------------------------------------------------------
// Whole numbers for programmers: & | ^ ~ << >> and other bases
// ---------------------------------------------------------------------------

struct Whole<'a> {
    rest: &'a str,
    base: u32,
    last: i64,
    depth: u32,
}

/// Operators from weak to strong, like in the C language.
const LEVELS: [&[&str]; 6] = [&["|"], &["^"], &["&"], &["<<", ">>"], &["+", "-"], &["*", "/", "%"]];

/// Work out a formula of 64-bit whole numbers written in `base`.
pub fn whole(formula: &str, base: u32, last: i64) -> core::result::Result<i64, &'static str> {
    let mut p = Whole { rest: formula, base, last, depth: 0 };
    let value = p.level(0)?;
    if p.rest.trim().is_empty() { Ok(value) } else { Err("Unfinished formula") }
}

impl Whole<'_> {
    fn level(&mut self, n: usize) -> core::result::Result<i64, &'static str> {
        let Some(signs) = LEVELS.get(n) else { return self.part() };
        let mut a = self.level(n + 1)?;
        loop {
            self.rest = self.rest.trim_start();
            let Some(sign) = signs.iter().find(|s| self.rest.starts_with(**s)) else { return Ok(a) };
            self.rest = &self.rest[sign.len()..];
            let b = self.level(n + 1)?;
            a = match *sign {
                "|" => a | b,
                "^" => a ^ b,
                "&" => a & b,
                "<<" => if (0..64).contains(&b) { a << b } else { 0 },
                ">>" => if (0..64).contains(&b) { ((a as u64) >> b) as i64 } else { 0 },
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                _ if b == 0 => return Err("Cannot divide by 0"),
                "/" => a.wrapping_div(b),
                _ => a.wrapping_rem(b),
            };
        }
    }

    fn part(&mut self) -> core::result::Result<i64, &'static str> {
        self.depth += 1;
        if self.depth > 60 {
            return Err("Too complicated");
        }
        self.rest = self.rest.trim_start();
        let first = self.rest.chars().next().ok_or("Unfinished formula")?;
        let value = match first {
            '~' | '-' => {
                self.rest = &self.rest[1..];
                let v = self.part()?;
                if first == '~' { !v } else { v.wrapping_neg() }
            }
            '(' => {
                self.rest = &self.rest[1..];
                let v = self.level(0)?;
                self.rest = self.rest.trim_start();
                self.rest = self.rest.strip_prefix(')').ok_or("A ) is missing")?;
                v
            }
            _ => {
                let end = self.rest.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(self.rest.len());
                let (word, rest) = self.rest.split_at(end);
                self.rest = rest;
                if word.eq_ignore_ascii_case("ans") {
                    self.last
                } else {
                    let (digits, base) = match word.get(..2) {
                        Some("0x") => (&word[2..], 16),
                        Some("0b") if self.base != 16 => (&word[2..], 2),
                        _ => (word, self.base),
                    };
                    u64::from_str_radix(digits, base).map_err(|_| "Not a number in this base")? as i64
                }
            }
        };
        self.depth -= 1;
        Ok(value)
    }
}
