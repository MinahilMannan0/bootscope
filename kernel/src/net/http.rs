//! HTTP: how a browser asks a web server for something.
//!
//! We send a few lines of text ("GET /index.html HTTP/1.1 ..."), the server
//! answers with a number (200 = fine, 404 = not found), some lines about the
//! content, an empty line, and the content itself.

use super::link::Link;
use super::url::Url;
use super::Wait;
use crate::interrupts;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::Ordering::Relaxed;

const MAX_BODY: usize = crate::fs::MAX_FILE_SIZE;
const MAX_HEAD: usize = 64 * 1024;
/// How long a connection is kept for the next request.
const KEEP: u64 = 8 * interrupts::TIMER_HZ;

pub struct Page {
    /// Where it really came from, after all redirects.
    pub url: Url,
    pub status: u16,
    /// For example "text/html; charset=utf-8".
    pub kind: String,
    /// Name the server suggests for a download.
    pub name: Option<String>,
    pub body: Vec<u8>,
}

struct Head {
    status: u16,
    lines: Vec<(String, String)>, // names in small letters
}

impl Head {
    fn get(&self, name: &str) -> Option<&str> {
        self.lines.iter().find(|l| l.0 == name).map(|l| l.1.as_str())
    }
    fn says(&self, name: &str, word: &str) -> bool {
        self.get(name).is_some_and(|v| v.to_ascii_lowercase().contains(word))
    }
}

pub fn load(address: &str, mut form: Option<String>, kept: &mut Option<Link>, wait: &mut Wait) -> Result<Page, String> {
    let mut url = Url::parse(address).ok_or("This is not a web address.")?;
    for _ in 0..8 {
        let (head, body) = ask(&url, form.as_deref(), kept, wait)?;
        // 301, 302, ... mean "it is somewhere else".
        if let (301 | 302 | 303 | 307 | 308, Some(to)) = (head.status, head.get("location")) {
            let next = url.join(to).ok_or("The page moved to an address that cannot be opened.")?;
            if url.secure && !next.secure {
                return Err(String::from("The page tried to leave the secure connection, so it was stopped."));
            }
            if head.status < 307 {
                form = None;
            }
            url = next;
            continue;
        }
        super::LOADED.fetch_add(1, Relaxed);
        let name = head.get("content-disposition").and_then(|d| d.split("filename=").nth(1))
            .map(|n| crate::fs::clean_name(n.split(';').next().unwrap_or("").trim_matches(['"', ' ']))).filter(|n| !n.is_empty());
        let kind = head.get("content-type").unwrap_or("").to_string();
        return Ok(Page { url, status: head.status, kind, name, body });
    }
    Err(String::from("The page keeps sending us somewhere else."))
}

/// One question and its answer.
fn ask(url: &Url, form: Option<&str>, kept: &mut Option<Link>, wait: &mut Wait) -> Result<(Head, Vec<u8>), String> {
    let mut request = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: Mozilla/5.0 (compatible; SimpleBrowser/2.0)\r\n\
         Accept: text/html,image/png,image/jpeg,*/*;q=0.8\r\nAccept-Language: en\r\nAccept-Encoding: gzip\r\nConnection: keep-alive\r\n",
        if form.is_some() { "POST" } else { "GET" }, url.path, url.place());
    if let Some(form) = form {
        request += &format!("Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n", form.len());
    }
    request += "\r\n";
    request += form.unwrap_or("");

    // Opening a connection is slow, so use the last one again if it fits.
    // A server may close it at any time; then we simply open a new one.
    let old = kept.take().filter(|l| {
        l.host == url.host && l.port == url.port && l.is_secure() == url.secure && interrupts::ticks() - l.last_used < KEEP && l.alive()
    });
    if let Some(mut link) = old {
        if link.send(request.as_bytes(), wait).is_ok() {
            if let Ok(head) = read_head(&mut link, wait) {
                return finish(head, link, kept, wait);
            }
        }
    }
    let mut link = Link::open(&url.host, url.port, url.secure, wait)?;
    link.send(request.as_bytes(), wait)?;
    wait.step("Waiting for the server");
    let head = read_head(&mut link, wait)?;
    finish(head, link, kept, wait)
}

fn finish(head: Head, mut link: Link, kept: &mut Option<Link>, wait: &mut Wait) -> Result<(Head, Vec<u8>), String> {
    wait.step("Loading");
    let (mut body, complete) = read_body(&head, &mut link, wait)?;
    if complete && !head.says("connection", "close") {
        link.last_used = interrupts::ticks();
        *kept = Some(link);
    }
    if head.says("content-encoding", "gzip") {
        body = gunzip(&body).ok_or("The page arrived damaged.")?;
    }
    Ok((head, body))
}

fn read_head(link: &mut Link, wait: &mut Wait) -> Result<Head, String> {
    let end = loop {
        if let Some(i) = link.received.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if link.received.len() > MAX_HEAD || !link.receive(wait)? {
            return Err(String::from("The server did not answer like a web server."));
        }
    };
    let text = String::from_utf8_lossy(&link.received[..end]).into_owned();
    link.received.drain(..end + 4);
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or("");
    let status = first.strip_prefix("HTTP/").and_then(|l| l.split(' ').nth(1)).and_then(|n| n.parse().ok())
        .ok_or("The server did not answer like a web server.")?;
    let lines = lines.filter_map(|l| l.split_once(':')).map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_string())).collect();
    if (100..200).contains(&status) {
        return read_head(link, wait); // "please wait", the real answer follows
    }
    Ok(Head { status, lines })
}

/// Returns the content, and if the connection can be used again.
fn read_body(head: &Head, link: &mut Link, wait: &mut Wait) -> Result<(Vec<u8>, bool), String> {
    let too_big = || format!("This is larger than {}.", crate::fs::size_text(MAX_BODY));
    if matches!(head.status, 204 | 304) {
        return Ok((Vec::new(), true));
    }
    if head.says("transfer-encoding", "chunked") {
        // The content comes in pieces, each with its size in front.
        let mut body = Vec::new();
        loop {
            let end = loop {
                if let Some(i) = link.received.windows(2).position(|w| w == b"\r\n") {
                    break i;
                }
                if link.received.len() > 1000 || !link.receive(wait)? {
                    return Err(String::from("The page arrived damaged."));
                }
            };
            let size = core::str::from_utf8(&link.received[..end]).ok()
                .and_then(|s| usize::from_str_radix(s.split(';').next()?.trim(), 16).ok()).ok_or("The page arrived damaged.")?;
            if size > MAX_BODY || body.len() + size > MAX_BODY {
                return Err(too_big());
            }
            while link.received.len() < end + 2 + size + 2 {
                if !link.receive(wait)? {
                    return Err(String::from("The connection ended too early."));
                }
                wait.progress(body.len() + link.received.len(), None);
            }
            body.extend_from_slice(&link.received[end + 2..end + 2 + size]);
            link.received.drain(..end + 2 + size + 2);
            if size == 0 {
                return Ok((body, link.received.is_empty()));
            }
        }
    }
    let length = head.get("content-length").and_then(|l| l.parse::<usize>().ok());
    if length.is_some_and(|l| l > MAX_BODY) {
        return Err(too_big());
    }
    let mut body = core::mem::take(&mut link.received);
    while length.is_none_or(|l| body.len() < l) {
        if !link.receive(wait)? {
            if length.is_some() {
                return Err(String::from("The connection ended too early."));
            }
            return Ok((body, false));
        }
        body.append(&mut link.received);
        if body.len() > MAX_BODY {
            return Err(too_big());
        }
        wait.progress(body.len(), length);
    }
    body.truncate(length.unwrap_or(body.len()));
    Ok((body, true))
}

/// Unpack a compressed answer.
fn gunzip(data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() {
        return Some(Vec::new());
    }
    let flags = *data.get(3).filter(|_| data.starts_with(&[0x1f, 0x8b, 8]))?;
    let mut at = 10;
    if flags & 4 != 0 {
        at += 2 + u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]) as usize;
    }
    for flag in [8, 16] {
        if flags & flag != 0 {
            at += data.get(at..)?.iter().position(|&b| b == 0)? + 1; // a name or comment
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    miniz_oxide::inflate::decompress_to_vec_with_limit(data.get(at..)?, MAX_BODY * 2).ok()
}
