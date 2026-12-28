//! Reading HTML, the language of web pages.
//!
//! HTML is text with marks in it: <b>bold</b>, <a href="...">a link</a>.
//! The parser turns it into a TREE: the page contains paragraphs, a paragraph
//! contains text and links, and so on. Real pages are full of mistakes, so
//! the parser never gives up: it guesses what was meant, as every browser does.
//! desktop/page.rs then decides where everything goes on the screen.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const MAX_NODES: usize = 150_000;
/// Marks inside marks inside marks... deeper than this are put side by side,
/// so that a nasty page cannot use up the kernel's stack.
const MAX_DEPTH: usize = 90;

#[derive(Default)]
pub struct Node {
    /// "p", "a", ... or empty for a piece of text.
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub text: String,
    pub children: Vec<usize>,
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.0 == name).map(|a| a.1.as_str())
    }
}

pub struct Document {
    pub nodes: Vec<Node>, // number 0 is the whole page
    pub title: String,
    pub base: Option<String>,
    pub scripts: usize,
    /// The page asks to go on to another address by itself.
    pub refresh: Option<String>,
}

/// Marks that have no content and no end.
fn is_single(tag: &str) -> bool {
    matches!(tag, "br" | "img" | "hr" | "input" | "meta" | "link" | "base" | "area" | "col" | "embed" | "source" | "track" | "wbr" | "param")
}

pub fn is_block(tag: &str) -> bool {
    matches!(tag, "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol" | "li" | "dl" | "dt" | "dd" | "table" | "tr" | "pre"
        | "blockquote" | "section" | "article" | "header" | "footer" | "main" | "nav" | "aside" | "figure" | "figcaption" | "form"
        | "fieldset" | "hr" | "address" | "center" | "details" | "summary" | "body" | "caption" | "legend" | "tbody" | "thead" | "tfoot")
}

/// Does a new `tag` end an open `open`? (People leave out </li> and </p>.)
fn ends(open: &str, tag: &str) -> bool {
    match open {
        "p" => is_block(tag),
        "li" => tag == "li",
        "dt" | "dd" => matches!(tag, "dt" | "dd"),
        "td" | "th" => matches!(tag, "td" | "th" | "tr" | "tbody" | "thead" | "tfoot"),
        "tr" => matches!(tag, "tr" | "tbody" | "thead" | "tfoot"),
        "thead" | "tbody" | "tfoot" => matches!(tag, "tbody" | "thead" | "tfoot"),
        "option" => matches!(tag, "option" | "optgroup"),
        "a" => tag == "a",
        _ => false,
    }
}

/// An open mark of this kind protects what is outside it from `ends`.
fn is_wall(tag: &str) -> bool {
    matches!(tag, "table" | "ul" | "ol" | "dl" | "select" | "button" | "div")
}

pub fn parse(html: &str) -> Document {
    let mut doc = Document { nodes: vec![Node::default()], title: String::new(), base: None, scripts: 0, refresh: None };
    let mut open: Vec<usize> = vec![0];
    let bytes = html.as_bytes();
    let mut at = 0;
    while at < bytes.len() && doc.nodes.len() < MAX_NODES {
        if bytes[at] != b'<' {
            let end = html[at..].find('<').map_or(bytes.len(), |i| at + i);
            add_text(&mut doc, &open, &html[at..end]);
            at = end;
            continue;
        }
        let rest = &html[at..];
        if rest.starts_with("<!--") {
            at = rest.find("-->").map_or(bytes.len(), |i| at + i + 3);
            continue;
        }
        let next = bytes.get(at + 1).copied().unwrap_or(0);
        if next == b'!' || next == b'?' {
            at = rest.find('>').map_or(bytes.len(), |i| at + i + 1);
            continue;
        }
        let closing = next == b'/';
        let start = at + 1 + closing as usize;
        if !bytes.get(start).is_some_and(|b| b.is_ascii_alphabetic()) {
            add_text(&mut doc, &open, "<"); // only a "smaller than" sign
            at += 1;
            continue;
        }
        let name_end = html[start..].find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/').map_or(bytes.len(), |i| start + i);
        let tag = html[start..name_end].to_ascii_lowercase();
        let (attrs, end) = read_attrs(html, name_end);
        at = end;

        if closing {
            if let Some(i) = open.iter().rposition(|&n| doc.nodes[n].tag == tag) {
                // </div> must not end a table that is still open, and so on.
                if i > 0 && (is_block(&tag) || !open[i..].iter().any(|&n| doc.nodes[n].tag == "table")) {
                    open.truncate(i);
                }
            } else if tag == "p" || tag == "br" {
                push(&mut doc, &mut open, Node { tag: String::from("br"), ..Node::default() }, false);
            }
            continue;
        }
        // The content of these is not HTML: jump to their end.
        if matches!(tag.as_str(), "script" | "style" | "title" | "textarea" | "svg" | "template" | "iframe" | "object" | "video" | "audio" | "canvas" | "math") {
            let close = find_end(html, at, &tag);
            let content = &html[at..close.0];
            match tag.as_str() {
                "script" => doc.scripts += 1,
                "title" if doc.title.is_empty() => doc.title = tidy(&unescape(content)),
                "textarea" => push(&mut doc, &mut open, Node { tag, attrs, text: unescape(content), children: Vec::new() }, false),
                "math" | "video" | "audio" => add_text(&mut doc, &open, attr_of(&attrs, "alttext").unwrap_or("")),
                _ => {}
            }
            at = close.1;
            continue;
        }
        if tag == "base" && doc.base.is_none() {
            doc.base = attr_of(&attrs, "href").map(String::from);
        }
        if tag == "meta" && attr_of(&attrs, "http-equiv").is_some_and(|e| e.eq_ignore_ascii_case("refresh")) {
            // content="0; url=/next-page"
            let (delay, to) = attr_of(&attrs, "content").and_then(|c| c.split_once(';')).unwrap_or(("99", ""));
            let to = to.trim().get(4..).unwrap_or("").trim_matches(['\'', '"']);
            if delay.trim().parse::<u32>().is_ok_and(|d| d <= 3) && !to.is_empty() {
                doc.refresh = Some(String::from(to));
            }
        }
        if matches!(tag.as_str(), "html" | "head" | "meta" | "link" | "base" | "noscript") {
            continue; // nothing to show, but what is inside counts
        }
        // End marks that somebody forgot.
        for i in (1..open.len()).rev() {
            let current = doc.nodes[open[i]].tag.as_str();
            if ends(current, &tag) {
                open.truncate(i);
                break;
            }
            if is_wall(current) {
                break;
            }
        }
        let has_content = !is_single(&tag);
        push(&mut doc, &mut open, Node { tag, attrs, ..Node::default() }, has_content);
    }
    doc
}

fn attr_of<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs.iter().find(|a| a.0 == name).map(|a| a.1.as_str())
}

fn push(doc: &mut Document, open: &mut Vec<usize>, node: Node, enter: bool) {
    let (parent, n) = (*open.last().unwrap_or(&0), doc.nodes.len());
    doc.nodes.push(node);
    doc.nodes[parent].children.push(n);
    if enter && open.len() < MAX_DEPTH {
        open.push(n);
    }
}

fn add_text(doc: &mut Document, open: &[usize], text: &str) {
    if !text.is_empty() {
        let (parent, n) = (*open.last().unwrap_or(&0), doc.nodes.len());
        doc.nodes.push(Node { text: unescape(text), ..Node::default() });
        doc.nodes[parent].children.push(n);
    }
}

/// Where "</tag>" begins and where it ends.
fn find_end(html: &str, from: usize, tag: &str) -> (usize, usize) {
    let bytes = html.as_bytes();
    let mut at = from;
    while let Some(i) = html[at..].find("</") {
        let name = at + i + 2;
        if bytes.get(name..name + tag.len()).is_some_and(|n| n.eq_ignore_ascii_case(tag.as_bytes())) {
            return (at + i, html[name..].find('>').map_or(bytes.len(), |e| name + e + 1));
        }
        at = name;
    }
    (bytes.len(), bytes.len())
}

/// Read name="value" pairs up to the ">". Returns them and where they end.
fn read_attrs(html: &str, mut at: usize) -> (Vec<(String, String)>, usize) {
    let bytes = html.as_bytes();
    let mut out = Vec::new();
    loop {
        while at < bytes.len() && (bytes[at].is_ascii_whitespace() || bytes[at] == b'/') {
            at += 1;
        }
        if at >= bytes.len() {
            return (out, at);
        }
        if bytes[at] == b'>' {
            return (out, at + 1);
        }
        let end = html[at..].char_indices().skip(1).find(|(_, c)| c.is_ascii_whitespace() || matches!(c, '=' | '>' | '/')).map_or(bytes.len(), |(i, _)| at + i);
        let name = html[at..end].to_ascii_lowercase();
        at = end;
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let mut value = String::new();
        if bytes.get(at) == Some(&b'=') {
            at += 1;
            while at < bytes.len() && bytes[at].is_ascii_whitespace() {
                at += 1;
            }
            let quote = bytes.get(at).copied().filter(|q| matches!(q, b'"' | b'\''));
            let (start, end) = match quote {
                Some(q) => (at + 1, html[at + 1..].find(q as char).map_or(bytes.len(), |i| at + 1 + i)),
                None => (at, html[at..].find(|c: char| c.is_ascii_whitespace() || c == '>').map_or(bytes.len(), |i| at + i)),
            };
            value = unescape(&html[start..end]);
            at = (end + quote.is_some() as usize).min(bytes.len());
        }
        // We keep only what we understand; pages carry thousands of others.
        if matches!(name.as_str(), "href" | "src" | "data-src" | "alt" | "width" | "height" | "id" | "name" | "value" | "type" | "action" | "method"
            | "colspan" | "rowspan" | "class" | "style" | "hidden" | "role" | "checked" | "selected" | "start" | "align" | "border"
            | "placeholder" | "content" | "title" | "aria-hidden" | "alttext" | "disabled" | "http-equiv")
        {
            out.push((name, value));
        }
    }
}

const NAMES: &[(&str, char)] = &[
    ("amp", '&'), ("lt", '<'), ("gt", '>'), ("quot", '"'), ("apos", '\''), ("nbsp", '\u{a0}'), ("copy", '©'), ("reg", '®'), ("trade", '™'),
    ("hellip", '…'), ("mdash", '—'), ("ndash", '–'), ("lsquo", '‘'), ("rsquo", '’'), ("ldquo", '“'), ("rdquo", '”'), ("sbquo", '‚'),
    ("bdquo", '„'), ("laquo", '«'), ("raquo", '»'), ("lsaquo", '‹'), ("rsaquo", '›'), ("bull", '•'), ("middot", '·'), ("times", '×'),
    ("divide", '÷'), ("plusmn", '±'), ("minus", '−'), ("deg", '°'), ("euro", '€'), ("pound", '£'), ("yen", '¥'), ("cent", '¢'),
    ("sect", '§'), ("para", '¶'), ("larr", '←'), ("rarr", '→'), ("uarr", '↑'), ("darr", '↓'), ("frac12", '½'), ("frac14", '¼'),
    ("sup2", '²'), ("sup3", '³'), ("infin", '∞'), ("ne", '≠'), ("le", '≤'), ("ge", '≥'), ("asymp", '≈'), ("radic", '√'), ("sum", '∑'),
    ("pi", 'π'), ("alpha", 'α'), ("beta", 'β'), ("gamma", 'γ'), ("delta", 'δ'), ("mu", 'μ'), ("lambda", 'λ'), ("omega", 'ω'),
    ("auml", 'ä'), ("ouml", 'ö'), ("uuml", 'ü'), ("Auml", 'Ä'), ("Ouml", 'Ö'), ("Uuml", 'Ü'), ("szlig", 'ß'), ("eacute", 'é'),
    ("egrave", 'è'), ("ecirc", 'ê'), ("agrave", 'à'), ("aacute", 'á'), ("acirc", 'â'), ("atilde", 'ã'), ("aring", 'å'), ("aelig", 'æ'),
    ("ccedil", 'ç'), ("iacute", 'í'), ("icirc", 'î'), ("ntilde", 'ñ'), ("oacute", 'ó'), ("ocirc", 'ô'), ("oslash", 'ø'), ("uacute", 'ú'),
    ("ensp", ' '), ("emsp", ' '), ("thinsp", ' '), ("shy", '\u{ad}'), ("zwnj", '\u{200c}'), ("check", '✓'), ("star", '☆'),
];

/// "&amp;" means "&", "&#233;" means "é".
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest[1..].bytes().take(12).take_while(|b| b.is_ascii_alphanumeric() || *b == b'#').count() + 1;
        let name = &rest[1..end];
        let found = if let Some(n) = name.strip_prefix('#') {
            let code = match n.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => n.parse().ok(),
            };
            code.and_then(char::from_u32)
        } else {
            NAMES.iter().find(|n| n.0 == name).map(|n| n.1)
        };
        match found {
            Some(c) => {
                out.push(c);
                rest = &rest[end..];
                rest = rest.strip_prefix(';').unwrap_or(rest);
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// One space between words, none at the ends.
pub fn tidy(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Bytes from the network to text. Most pages use UTF-8; old ones one byte for
/// every letter.
pub fn to_text(body: &[u8], kind: &str) -> String {
    let start = String::from_utf8_lossy(&body[..body.len().min(2048)]).to_ascii_lowercase();
    let kind = kind.to_ascii_lowercase();
    let named = kind.split("charset=").nth(1).or(start.split("charset=").nth(1)).unwrap_or("").trim_start_matches(['"', '\'']);
    if named.starts_with("iso-8859") || named.starts_with("windows-125") || named.starts_with("latin") {
        // Windows put useful signs where Latin-1 has nothing.
        const SIGNS: &str = "€?‚ƒ„…†‡ˆ‰Š‹Œ?Ž??‘’“”•–—˜™š›œ?žŸ";
        return body.iter().map(|&b| if (0x80..0xa0).contains(&b) { SIGNS.chars().nth(b as usize - 0x80).unwrap_or('?') } else { b as char }).collect();
    }
    let body = body.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(body);
    String::from_utf8_lossy(body).into_owned()
}

/// Is this part of the page not meant to be seen?
pub fn is_hidden(node: &Node) -> bool {
    if node.attr("hidden").is_some() || node.attr("aria-hidden") == Some("true") && node.tag != "img" {
        return true;
    }
    if node.attr("style").is_some_and(|s| s.replace(' ', "").to_ascii_lowercase().contains("display:none")) {
        return true;
    }
    node.attr("class").is_some_and(|c| c.split(' ').any(|c| matches!(c, "sr-only" | "visually-hidden" | "screen-reader-text" | "mw-editsection"
        | "mw-jump-link" | "noprint" | "skip-link" | "mwe-math-fallback-image-inline")))
}

/// Only the words of a page, for the shell.
pub fn plain_text(html: &str) -> String {
    fn walk(doc: &Document, n: usize, out: &mut String) {
        let node = &doc.nodes[n];
        if is_hidden(node) {
            return;
        }
        let block = is_block(&node.tag) || node.tag == "br";
        if block && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        for word in node.text.split_whitespace() {
            if !out.is_empty() && !out.ends_with(['\n', ' ']) {
                out.push(' ');
            }
            out.push_str(word);
        }
        for &c in &node.children {
            walk(doc, c, out);
        }
        if block && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    }
    let doc = parse(html);
    let mut out = String::new();
    walk(&doc, 0, &mut out);
    out
}

/// Make text safe to put into HTML that we write ourselves.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
