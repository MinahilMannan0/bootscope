//! Web addresses: taking them apart and following links.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, PartialEq, Debug)]
pub struct Url {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    /// Everything after the host, without the "#place" part.
    pub path: String,
}

impl Url {
    pub fn parse(text: &str) -> Option<Url> {
        let text = text.split('#').next()?.trim();
        let (scheme, rest) = text.split_once("://")?;
        let secure = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (place, path) = rest.split_at(end);
        let place = place.rsplit('@').next()?; // names and passwords are not supported
        let (host, port) = match place.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (place, if secure { 443 } else { 80 }),
        };
        let ok = !host.is_empty() && host.len() < 254 && host.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b));
        ok.then(|| Url {
            secure, host: host.to_ascii_lowercase(), port,
            path: escape(&if path.starts_with('/') { path.to_string() } else { format!("/{path}") }),
        })
    }

    /// Host, and the port if it is not the usual one.
    pub fn place(&self) -> String {
        if self.port == if self.secure { 443 } else { 80 } { self.host.clone() } else { format!("{}:{}", self.host, self.port) }
    }

    pub fn text(&self) -> String {
        format!("{}://{}{}", if self.secure { "https" } else { "http" }, self.place(), self.path)
    }

    /// Where a link on this page leads.
    pub fn join(&self, link: &str) -> Option<Url> {
        let link = link.trim();
        if link.contains("://") && !link.starts_with(['/', '?', '.']) {
            return Url::parse(link);
        }
        let scheme = if self.secure { "https" } else { "http" };
        if let Some(rest) = link.strip_prefix("//") {
            return Url::parse(&format!("{scheme}://{rest}"));
        }
        // "mailto:", "javascript:" and so on.
        if link.split(['/', '?', '#']).next()?.contains(':') {
            return None;
        }
        let link = link.split('#').next()?;
        let base = self.path.split('?').next()?;
        let path = if link.is_empty() {
            self.path.clone()
        } else if link.starts_with('?') {
            format!("{base}{link}")
        } else if link.starts_with('/') {
            tidy(link)
        } else {
            tidy(&format!("{}/{link}", &base[..base.rfind('/')?]))
        };
        Some(Url { path: escape(&path), ..self.clone() })
    }
}

/// Work out "." and ".." in a path.
fn tidy(path: &str) -> String {
    let (path, query) = path.find('?').map_or((path, ""), |i| path.split_at(i));
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/').skip(1) {
        match part {
            "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    if path.ends_with("/.") || path.ends_with("/..") {
        parts.push("");
    }
    format!("/{}{query}", parts.join("/"))
}

/// Addresses may only contain some characters; write the others as %XX.
fn escape(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        if b.is_ascii_graphic() && !b"\"<>\\^`{|}".contains(&b) { out.push(b as char) } else { out += &format!("%{b:02X}") }
    }
    out
}

/// Text for a form or a search: "a b&c" becomes "a+b%26c".
pub fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b' ' => out.push('+'),
            b if b.is_ascii_alphanumeric() || b"-._*".contains(&b) => out.push(b as char),
            b => out += &format!("%{b:02X}"),
        }
    }
    out
}

/// "%41" becomes "A".
pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        let code = text.get(i + 1..i + 3).filter(|_| bytes[i] == b'%').and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(code.unwrap_or(bytes[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The file name for a download from this address.
pub fn file_name(path: &str) -> String {
    let name = decode(path.split('?').next().unwrap_or("").rsplit('/').next().unwrap_or(""));
    if name.is_empty() { String::from("index.html") } else { crate::fs::clean_name(&name) }
}
