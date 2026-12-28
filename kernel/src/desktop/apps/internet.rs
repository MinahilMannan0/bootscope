//! Internet: the web browser.
//!
//! It asks net/ for a page and looks 20 times per second if the answer is
//! there, so the desktop never waits. html.rs reads the page, page.rs lays it
//! out. There is no JavaScript: pages that are only a program stay empty.

use crate::clipboard;
use crate::desktop::overlay::{item, line, Dialog};
use crate::desktop::page::{Kind, Page, CONTROL, LINK};
use crate::desktop::ui::{Field, Ui};
use crate::desktop::{App, Request, Sys};
use crate::fs;
use crate::gfx::{Font, Rect};
use crate::html::{self, escape};
use crate::keyboard::{shift_held, Key};
use crate::net::url::{self, Url};
use crate::net::{self, Answer, Task};
use crate::picture;
use crate::prefs;
use crate::theme;
use crate::virtio::gpu::Pointer;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

const BACK: u32 = 1;
const FORWARD: u32 = 2;
const RELOAD: u32 = 3;
const HOME: u32 = 4;
const ADDRESS: u32 = 5;
const STAR: u32 = 6;
const MENU: u32 = 7;
const NEW_TAB: u32 = 8;
const PAGE: u32 = 9;
const SCROLL: u32 = 10;
const READER: u32 = 11;
const FIND: u32 = 12;
const FIND_NEXT: u32 = 13;
const FIND_CLOSE: u32 = 14;
const TAB: u32 = 100;
const TAB_CLOSE: u32 = 200;

const M_HISTORY: u32 = 1;
const M_DOWNLOADS: u32 = 2;
const M_SAVE: u32 = 3;
const M_SOURCE: u32 = 4;
const M_COPY_ADDRESS: u32 = 5;
const M_COPY_ALL: u32 = 6;
const M_ENGINE: u32 = 7;
const M_LINK_TAB: u32 = 9;
const M_LINK_COPY: u32 = 10;
const M_LINK_SAVE: u32 = 11;
const M_COPY: u32 = 12;
const M_SEARCH: u32 = 13;
const M_FIND: u32 = 14;
const M_NEW_TAB: u32 = 15;
const M_CLOSE_TAB: u32 = 16;
const M_CLEAR: u32 = 17;
const M_CHOICE: u32 = 1000;

const TABS_H: i32 = 36;
const TOP: i32 = TABS_H + 44;
const MAX_TABS: usize = 8;
const MAX_IMAGES: usize = 60;
const BOOKMARKS: &str = "/bookmarks.txt";

const FIRST_BOOKMARKS: &str = "\
https://en.wikipedia.org/wiki/Operating_system Wikipedia: Operating system
https://wiki.osdev.org/Main_Page OSDev, how to build a system
https://news.ycombinator.com Hacker News
https://text.npr.org News as text (NPR)
https://www.gutenberg.org Free books (Gutenberg)
http://info.cern.ch The first website ever made
";

const ENGINES: [(&str, &str); 2] =
    [("Wikipedia", "https://en.wikipedia.org/w/index.php?search="), ("DuckDuckGo", "https://html.duckduckgo.com/html/?q=")];

/// One place that a tab has visited.
#[derive(Clone)]
struct Visit {
    address: String,
    form: Option<String>,
    scroll: i32,
}

struct Tab {
    title: String,
    /// What the address bar shows for the page on the screen.
    address: String,
    url: Option<Url>,
    page: Option<Page>,
    source: Vec<u8>,
    kind: String,
    scroll: i32,
    visits: Vec<Visit>,
    at: usize,
    job: Option<u32>,
    guessed: bool, // we added "https://" ourselves, so "http://" may be tried too
    mark: Option<String>, // "#place" to go to when the page is there
    pictures: Vec<(u32, String)>, // jobs for pictures of this page
    stale: bool, // a picture arrived and changes the layout
}

impl Tab {
    fn new() -> Self {
        Tab {
            title: String::from("New tab"), address: String::new(), url: None, page: None, source: Vec::new(), kind: String::new(), scroll: 0,
            visits: Vec::new(), at: 0, job: None, guessed: false, mark: None, pictures: Vec::new(), stale: false,
        }
    }

    fn stop(&mut self) {
        self.job.take().into_iter().chain(self.pictures.drain(..).map(|p| p.0)).for_each(net::cancel);
    }

    fn show(&mut self, html: &str) {
        let page = Page::new(html::parse(html));
        if !page.doc.title.is_empty() {
            self.title = page.doc.title.clone();
        }
        self.page = Some(page);
        self.scroll = self.visits.get(self.at).map_or(0, |v| v.scroll);
    }
}

pub struct Internet {
    tabs: Vec<Tab>,
    now: usize,
    bar: Field,
    typing: bool, // the address bar has the keyboard
    control: Option<usize>, // or this field on the page
    find: Option<Field>,
    finding: bool,
    view: Rect,
    seen: Vec<(String, String)>, // history: (title, address)
    downloads: Vec<u32>,
    pressed: Option<u32>, // link under the pressed button
    menu_link: String,
    step: usize, // for the moving loading bar
}

impl Internet {
    pub fn new() -> Self {
        let mut app = Internet {
            tabs: vec![Tab::new()], now: 0, bar: Field::default(), typing: true, control: None, find: None, finding: false,
            view: Rect::default(), seen: Vec::new(), downloads: Vec::new(), pressed: None, menu_link: String::new(), step: 0,
        };
        app.tabs[0].visits.push(Visit { address: String::from("home:"), form: None, scroll: 0 });
        app
    }

    fn tab(&mut self) -> &mut Tab {
        &mut self.tabs[self.now]
    }

    // --- going somewhere ---------------------------------------------------------

    /// What the user typed: an address, or words to search for.
    fn enter(&mut self, text: &str, sys: &mut Sys) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let first = text.split('/').next().unwrap_or("");
        let internal = ["home:", "history:", "file:", "source:"].iter().any(|s| text.starts_with(s));
        let like_address = !text.contains(' ') && (first.contains('.') || first.contains(':') || first == "localhost");
        if text.contains("://") || internal {
            self.go(text, None, sys);
        } else if like_address {
            self.go(&format!("https://{text}"), None, sys);
            self.tab().guessed = true;
        } else {
            self.search(text, sys);
        }
    }

    fn search(&mut self, words: &str, sys: &mut Sys) {
        let engine = ENGINES[prefs::get("search", 0) % ENGINES.len()].1;
        self.go(&format!("{engine}{}", url::encode(words)), None, sys);
    }

    fn go(&mut self, address: &str, form: Option<String>, sys: &mut Sys) {
        let tab = self.tab();
        if let Some(v) = tab.visits.get_mut(tab.at) {
            v.scroll = tab.scroll;
        }
        // A new way: what was ahead ("forward") is gone.
        tab.visits.truncate(tab.at + 1);
        if tab.visits.last().is_some_and(|v| v.address == address && v.form == form) {
            tab.visits.pop();
        }
        tab.visits.push(Visit { address: address.to_string(), form, scroll: 0 });
        if tab.visits.len() > 50 {
            tab.visits.remove(0);
        }
        tab.at = tab.visits.len() - 1;
        self.load(sys);
    }

    fn step(&mut self, by: i32, sys: &mut Sys) {
        let tab = self.tab();
        let to = tab.at as i32 + by;
        if (0..tab.visits.len() as i32).contains(&to) {
            tab.visits[tab.at].scroll = tab.scroll;
            tab.at = to as usize;
            self.load(sys);
        }
    }

    /// Load the current visit of the current tab.
    fn load(&mut self, sys: &mut Sys) {
        self.typing = false;
        self.control = None;
        let seen = self.seen.clone();
        let tab = self.tab();
        tab.stop();
        tab.guessed = false;
        let visit = tab.visits[tab.at].clone();
        let source = html::to_text(&tab.source, &tab.kind);
        let (address, mark) = visit.address.split_once('#').map_or((visit.address.as_str(), None), |(a, m)| (a, Some(url::decode(m))));
        tab.mark = mark;
        let mut own = |title: &str, body: String| {
            tab.stop();
            tab.url = None;
            tab.title = title.to_string();
            tab.show(&body);
        };
        if address == "home:" {
            own("Start page", home(sys));
        } else if address == "history:" {
            let list: String = seen.iter().rev().map(|(t, a)| format!("<li><a href=\"{}\">{}</a> <small>{}</small></li>", escape(a), escape(t), escape(a))).collect();
            own("History", format!("<h1>History</h1><p>Pages since BootScope started.</p><ul>{list}</ul>"));
        } else if let Some(path) = address.strip_prefix("file:") {
            let path = format!("/{}", path.trim_start_matches('/'));
            match sys.shell.fs().get(&path) {
                Some(f) => {
                    let text = html::to_text(&f.data, "");
                    own(fs::name_of(&path), text);
                }
                None => own("Not found", String::from("<h1>This file does not exist</h1>")),
            }
        } else if address.starts_with("source:") {
            let short: String = source.chars().take(300_000).collect();
            own("Page source", format!("<pre>{}</pre>", escape(&short)));
        } else {
            net::read_settings(sys.shell.fs());
            tab.job = Some(net::start(Task::Load { url: address.to_string(), form: visit.form }));
        }
        if tab.job.is_none() {
            tab.address = if address == "home:" { String::new() } else { address.to_string() };
            // An empty page is for typing an address.
            self.typing = address == "home:";
        } else {
            tab.address = visit.address.clone();
        }
        let shown = self.tab().address.clone();
        self.bar.set(&shown);
    }

    fn new_tab(&mut self, address: &str, sys: &mut Sys) {
        if self.tabs.len() >= MAX_TABS {
            return sys.ask(Request::Toast("info-20", theme::ORANGE, String::from("Too many tabs"), String::from("Close one first.")));
        }
        self.tabs.insert(self.now + 1, Tab::new());
        self.now += 1;
        self.go(address, None, sys);
    }

    fn close_tab(&mut self, i: usize, sys: &mut Sys) {
        self.tabs[i].stop();
        self.tabs.remove(i);
        if self.now >= i && self.now > 0 {
            self.now -= 1;
        }
        if self.tabs.is_empty() {
            self.tabs.push(Tab::new());
            self.go("home:", None, sys);
        }
        self.show_address();
    }

    fn show_address(&mut self) {
        let shown = self.tab().address.clone();
        self.bar.set(&shown);
        (self.typing, self.control) = (false, None);
    }

    /// The address that a link leads to.
    fn target(&self, link: u32) -> Option<String> {
        let tab = &self.tabs[self.now];
        let to = tab.page.as_ref()?.links.get(link as usize)?.trim();
        if let Some(mark) = to.strip_prefix('#') {
            return Some(format!("{}#{mark}", tab.visits[tab.at].address.split('#').next()?));
        }
        // Search engines hide the real address inside their own.
        if let Some(real) = to.split("uddg=").nth(1).filter(|_| to.contains("duckduckgo.com/l/")) {
            return Some(url::decode(real.split('&').next()?));
        }
        let mark = to.split_once('#').map(|m| format!("#{}", m.1)).unwrap_or_default();
        match &tab.url {
            Some(here) => {
                let base = tab.page.as_ref().and_then(|p| p.doc.base.as_deref()).and_then(|b| here.join(b)).unwrap_or(here.clone());
                base.join(to).map(|u| u.text() + &mark)
            }
            None => Some(to.to_string()).filter(|t| t.contains(':')),
        }
    }

    fn follow(&mut self, link: u32, sys: &mut Sys) {
        let Some(to) = self.target(link) else {
            return sys.ask(Request::Toast("info-20", theme::ORANGE, String::from("Nothing to open"), String::from("This link starts a program or a mail, not a page.")));
        };
        let tab = self.tab();
        let here = tab.visits[tab.at].address.split('#').next().unwrap_or("").to_string();
        match to.split_once('#') {
            // A place on this page: no need to load anything.
            Some((page, mark)) if page == here => {
                if let Some(y) = tab.page.as_ref().and_then(|p| p.place_of(&url::decode(mark))) {
                    tab.scroll = y - 8;
                }
            }
            _ => self.go(&to, None, sys),
        }
    }

    fn download(&mut self, address: &str, sys: &mut Sys) {
        net::read_settings(sys.shell.fs());
        self.downloads.push(net::load(address));
        sys.ask(Request::Toast("download-20", theme::BLUE, String::from("Download started"), address.to_string()));
    }

    fn save_file(data: Vec<u8>, name: &str, sys: &mut Sys) {
        let path = sys.shell.fs().free_path("/Downloads", name);
        let size = fs::size_text(data.len());
        let result = sys.shell.change_files(|fs| {
            fs.ensure_home();
            fs.write_bytes(&path, data)
        });
        sys.ask(match result {
            Ok(()) => Request::Toast("check-20", theme::GREEN, String::from("Downloaded"), format!("{path} ({size})")),
            Err(e) => Request::Toast("info-20", theme::ORANGE, String::from("Could not save it"), format!("{e}")),
        });
    }

    /// An answer for tab `i` has arrived.
    fn arrived(&mut self, i: usize, answer: Result<Answer, String>, sys: &mut Sys) {
        let tab = &mut self.tabs[i];
        let asked = tab.visits[tab.at].address.clone();
        let page = match answer {
            Ok(Answer::Page(p)) => p,
            Ok(Answer::Text(_)) => return,
            Err(why) => {
                // Few sites still speak only http; try it if we chose https ourselves.
                if core::mem::take(&mut tab.guessed) && !why.starts_with("NOT SAFE") && !why.contains("no computer") {
                    let plain = asked.replacen("https://", "http://", 1);
                    tab.visits[tab.at].address = plain.clone();
                    tab.address = plain.clone();
                    tab.job = Some(net::load(&plain));
                    return;
                }
                tab.title = String::from("Cannot open this page");
                tab.url = None;
                tab.show(&format!("<h1>{}</h1><p>{}</p><p><a href=\"{}\">Try again</a> or <a href=\"home:\">go to the start page</a>.</p>",
                    if why.starts_with("NOT SAFE") { "This website is not safe" } else { "Cannot open this page" },
                    escape(&why.replace("NOT SAFE: t", "T")), escape(&asked)));
                return;
            }
        };
        let name = page.name.clone().unwrap_or_else(|| url::file_name(&page.url.path));
        let mark = asked.split_once('#').map(|m| format!("#{}", m.1)).unwrap_or_default();
        let kind = page.kind.to_ascii_lowercase();
        let is_html = kind.contains("html") || kind.is_empty() && page.body.trim_ascii_start().starts_with(b"<");
        let is_text = kind.starts_with("text/") || kind.contains("json") || kind.contains("xml") || kind.contains("javascript");
        let is_picture = kind.starts_with("image/png") || kind.starts_with("image/jp");
        if page.name.is_some() || !(is_html || is_text || is_picture) {
            // Not something to look at: keep it as a file, stay where we were.
            Self::save_file(page.body, &name, sys);
            if tab.page.is_some() && tab.at > 0 {
                tab.visits.remove(tab.at);
                tab.at -= 1;
                tab.address = tab.visits[tab.at].address.clone();
            } else {
                tab.show("<h1>Downloaded</h1><p>The file is in the folder Downloads.</p>");
            }
            return;
        }
        tab.address = page.url.text() + &mark;
        tab.visits[tab.at].address = tab.address.clone();
        tab.title = page.url.host.clone();
        tab.kind = page.kind.clone();
        tab.source = page.body;
        tab.url = Some(page.url);
        if is_picture {
            tab.title = name;
            tab.show(&format!("<center><img src=\"{}\"></center>", escape(&tab.address.clone())));
        } else if is_html {
            let text = html::to_text(&tab.source, &tab.kind);
            tab.show(&text);
            let p = tab.page.as_ref().expect("just shown");
            if let Some(to) = p.doc.refresh.as_ref().and_then(|r| tab.url.as_ref().and_then(|u| u.join(r))) {
                let to = to.text();
                if tab.visits.iter().filter(|v| v.address == to).count() < 2 {
                    tab.visits[tab.at].address = to.clone();
                    tab.job = Some(net::load(&to));
                    return;
                }
            }
            if p.doc.scripts > 0 && p.words(0).split_whitespace().count() < 12 && p.controls.is_empty() {
                tab.show("<h1>This page is a program</h1><p>It is written in JavaScript, which this browser does not run. \
                    Pages made of text and pictures work, for example Wikipedia.</p>");
            }
        } else {
            let text = html::to_text(&tab.source, &tab.kind);
            let short: String = text.chars().take(300_000).collect();
            tab.show(&format!("<pre>{}</pre>", escape(&short)));
        }
        self.seen.retain(|s| s.1 != tab.address);
        self.seen.push((tab.title.clone(), tab.address.clone()));
        if self.seen.len() > 200 {
            self.seen.remove(0);
        }
    }

    /// Load the pictures of the page, a few at a time.
    fn pictures(tab: &mut Tab) -> bool {
        let (Some(page), Some(url)) = (&mut tab.page, &tab.url) else { return false };
        let mut changed = false;
        tab.pictures.retain(|(job, address)| {
            let Some(answer) = net::take(*job) else { return true };
            let decoded = match answer {
                Ok(Answer::Page(p)) if p.status < 400 => picture::decode(&p.body).ok(),
                _ => None,
            };
            for i in page.images.iter_mut().filter(|i| i.address == *address) {
                i.failed = decoded.is_none();
                i.picture = decoded.as_ref().map(|p| picture::Picture { w: p.w, h: p.h, px: p.px.clone() });
            }
            tab.stale = true;
            changed = true;
            false
        });
        for i in page.images.iter_mut().take(MAX_IMAGES).filter(|i| i.picture.is_none() && !i.failed) {
            if tab.pictures.len() >= 2 {
                break;
            }
            if tab.pictures.iter().any(|p| p.1 == i.address) {
                continue;
            }
            let ending = fs::extension(i.address.split('?').next().unwrap_or(""));
            match url.join(&i.address).filter(|_| !matches!(ending.as_str(), "svg" | "gif" | "webp" | "avif" | "ico")) {
                Some(to) => tab.pictures.push((net::load(&to.text()), i.address.clone())),
                None => {
                    i.failed = true;
                    tab.stale = true;
                }
            }
        }
        changed
    }

    // --- forms -------------------------------------------------------------------

    fn send_form(&mut self, from: usize, sys: &mut Sys) {
        let tab = &self.tabs[self.now];
        let Some(page) = &tab.page else { return };
        let form = page.controls[from].form;
        let mut fields = Vec::new();
        for (i, c) in page.controls.iter().enumerate().filter(|(_, c)| c.form == form && !c.name.is_empty()) {
            let sent = match c.kind {
                Kind::Button => i == from,
                Kind::Check | Kind::Radio => c.on,
                _ => true,
            };
            if sent {
                fields.push(format!("{}={}", url::encode(&c.name), url::encode(&c.value.text)));
            }
        }
        let query = fields.join("&");
        let node = &page.doc.nodes[form];
        let action = node.attr("action").unwrap_or("");
        let post = node.attr("method").is_some_and(|m| m.eq_ignore_ascii_case("post"));
        if action == "search:" {
            let words = page.controls[from].value.text.clone();
            return self.enter(&words, sys);
        }
        let Some(to) = tab.url.as_ref().and_then(|u| u.join(action)) else { return };
        let to = to.text();
        if post {
            self.go(&to, Some(query), sys);
        } else {
            self.go(&format!("{}?{query}", to.split('?').next().unwrap_or("")), None, sys);
        }
    }

    fn use_control(&mut self, i: usize, pos: (i32, i32), sys: &mut Sys) {
        let (view, scroll) = (self.view, self.tab().scroll);
        let Some(page) = &mut self.tabs[self.now].page else { return };
        let area = page.control_area(i).unwrap_or_default();
        match page.controls[i].kind {
            Kind::Text | Kind::Password => {
                let c = &mut page.controls[i];
                let x = pos.0 - view.x - area.x - 10;
                if c.kind == Kind::Text {
                    c.value.click(x, area.w - 18, shift_held() && self.control == Some(i));
                }
                self.control = Some(i);
            }
            Kind::Button => {
                if page.controls[i].form != 0 {
                    self.send_form(i, sys);
                }
            }
            Kind::Check => page.controls[i].on ^= true,
            Kind::Radio => {
                let (name, form) = (page.controls[i].name.clone(), page.controls[i].form);
                for (n, c) in page.controls.iter_mut().enumerate().filter(|(_, c)| c.kind == Kind::Radio && c.name == name && c.form == form) {
                    c.on = n == i;
                }
            }
            Kind::Choice => {
                let c = &page.controls[i];
                let items = c.options.iter().take(18).enumerate()
                    .map(|(n, o)| item(if o.1 == c.value.text { "check-16" } else { "" }, if o.0.is_empty() { "-" } else { &o.0 }, "", M_CHOICE + (i * 100 + n) as u32, true)).collect();
                sys.ask(Request::Menu(items, Some((view.x + area.x, view.y + area.bottom() - scroll))));
            }
            Kind::Hidden => {}
        }
    }

    // --- bookmarks ----------------------------------------------------------------

    fn is_bookmark(&self, sys: &Sys) -> bool {
        let address = &self.tabs[self.now].address;
        bookmarks(sys).iter().any(|b| b.0 == *address)
    }

    fn toggle_bookmark(&mut self, sys: &mut Sys) {
        let tab = &self.tabs[self.now];
        if tab.url.is_none() {
            return;
        }
        let mut list = bookmarks(sys);
        let before = list.len();
        list.retain(|b| b.0 != tab.address);
        if list.len() == before {
            let title: String = html::tidy(&tab.title).chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).take(60).collect();
            list.push((tab.address.clone(), title));
        }
        let text: String = list.iter().map(|(a, t)| format!("{a} {t}\n")).collect();
        let _ = sys.shell.change_files(|fs| fs.write(BOOKMARKS, &text, false));
    }

    fn find_next(&mut self) {
        let Some(text) = self.find.as_ref().map(|f| f.text.to_lowercase()).filter(|t| !t.is_empty()) else { return };
        let half = self.view.h / 3;
        let tab = self.tab();
        if let Some(y) = tab.page.as_ref().and_then(|p| p.find(&text, tab.scroll + half)) {
            tab.scroll = y - half;
        }
    }

    fn scroll_to(&mut self, y: i32) {
        let part = (y - self.view.y).clamp(0, self.view.h);
        let h = self.view.h;
        let tab = self.tab();
        let content = tab.page.as_ref().map_or(0, |p| p.height);
        tab.scroll = (content as i64 * part as i64 / h.max(1) as i64) as i32 - h / 2;
    }

    fn draw_top(&mut self, ui: &mut Ui, sys: &Sys) {
        let t = ui.t;
        ui.c.fill(Rect::new(0, 0, ui.w, TABS_H), t.title);
        let w = ((ui.w - 60) / self.tabs.len() as i32).min(210);
        for (i, tab) in self.tabs.iter().enumerate() {
            let r = Rect::new(6 + i as i32 * w, 5, w - 4, TABS_H - 5);
            if i == self.now {
                ui.c.round(Rect::new(r.x, r.y, r.w, r.h + 8), 8, t.window, 255);
            } else if ui.hovered(r) {
                ui.c.round(r, 8, t.hover, 255);
            }
            ui.hit(r, TAB + i as u32);
            ui.c.icon(if tab.job.is_some() { "refresh-cw-16" } else if tab.url.is_some() { "globe-16" } else { "house-16" }, r.x + 9, r.y + 8, t.dim);
            ui.c.text_fit(Font::Body, r.x + 32, r.y + 7, &tab.title, if i == self.now { t.text } else { t.dim }, r.w - 60);
            if r.w > 80 {
                ui.tool(Rect::new(r.right() - 26, r.y + 5, 22, 22), "x-16", false, true, TAB_CLOSE + i as u32);
            }
        }
        ui.tool(Rect::new(8 + self.tabs.len() as i32 * w, 6, 28, 28), "plus-16", false, true, NEW_TAB);
        ui.c.fill(Rect::new(0, TABS_H, ui.w, TOP - TABS_H), t.window);
        ui.c.fill(Rect::new(0, TOP - 1, ui.w, 1), t.border);
        let tab = &self.tabs[self.now];
        let y = TABS_H + 6;
        ui.tool(Rect::new(8, y, 32, 32), "arrow-left-16", false, tab.at > 0, BACK);
        ui.tool(Rect::new(42, y, 32, 32), "arrow-right-16", false, tab.at + 1 < tab.visits.len(), FORWARD);
        ui.tool(Rect::new(76, y, 32, 32), if tab.job.is_some() { "x-16" } else { "refresh-cw-16" }, false, true, RELOAD);
        ui.tool(Rect::new(110, y, 32, 32), "house-16", false, true, HOME);
        let secure = tab.url.as_ref().map(|u| u.secure);
        let icon = match secure { Some(true) => "lock-16", Some(false) => "lock-open-16", None => "search-16" };
        let reader = tab.page.as_ref().is_some_and(|p| p.main.is_some());
        let right = ui.w - 84 - if reader { 36 } else { 0 };
        self.bar.draw(ui, Rect::new(150, y, right - 150, 32), ADDRESS, self.typing, icon, "Search the web or type an address");
        if let Some(secure) = secure {
            ui.c.icon(icon, 159, y + 8, if secure { theme::GREEN } else { theme::ORANGE });
        }
        if let Some(p) = tab.page.as_ref().filter(|_| reader) {
            ui.tool(Rect::new(right + 6, y, 32, 32), "file-text-16", p.only_main, true, READER);
        }
        ui.tool(Rect::new(ui.w - 78, y, 32, 32), "star-16", self.is_bookmark(sys), tab.url.is_some(), STAR);
        ui.tool(Rect::new(ui.w - 42, y, 32, 32), "ellipsis-16", false, true, MENU);
    }
}

fn bookmarks(sys: &Sys) -> Vec<(String, String)> {
    let text = sys.shell.fs().read(BOOKMARKS).unwrap_or(FIRST_BOOKMARKS);
    text.lines().filter_map(|l| l.split_once(' ')).map(|(a, t)| (a.to_string(), t.to_string())).collect()
}

/// The start page is a web page too, made here.
fn home(sys: &Sys) -> String {
    let list: String = bookmarks(sys).iter().map(|(a, t)| format!("<li><a href=\"{}\">{}</a></li>", escape(a), escape(t))).collect();
    let engine = ENGINES[prefs::get("search", 0) % ENGINES.len()].0;
    let state = if net::online() {
        String::from("You are online.")
    } else if net::present() {
        String::from("Not connected yet. This takes a few seconds after the start.")
    } else {
        String::from("This computer has no network card.")
    };
    format!("<h1>Where do you want to go?</h1>\
        <form action=\"search:\"><input name=q placeholder=\"Search {engine} or type an address\"> <button>Go</button></form>\
        <p><small>{state} The star in the bar above adds a page to this list.</small></p>\
        <h2>Bookmarks</h2><ul>{list}</ul>\
        <h2>Good to know</h2><p>This browser shows text, tables, forms and pictures. It does not run programs inside pages (JavaScript), \
        so some modern sites stay empty. A green lock means: the website proved who it is, and nobody on the way can read along.</p>")
}

impl App for Internet {
    fn title(&self) -> String {
        self.tabs[self.now].title.clone()
    }

    fn draw(&mut self, ui: &mut Ui, sys: &mut Sys) {
        if self.tabs[self.now].page.is_none() && self.tabs[self.now].job.is_none() {
            self.load(sys); // the very first start
        }
        self.draw_top(ui, sys);
        let t = ui.t;
        self.view = Rect::new(0, TOP, ui.w - 12, ui.h - TOP);
        let view = self.view;
        let found = self.find.as_ref().map(|f| f.text.to_lowercase()).unwrap_or_default();
        let control = self.control;
        let step = self.step;
        let mut hint = String::new();
        let hovered = {
            let tab = self.tab();
            let mut height = 0;
            if let Some(page) = &mut tab.page {
                if !page.fits(view.w) || core::mem::take(&mut tab.stale) {
                    page.arrange(view.w);
                }
                if let Some(y) = tab.mark.take().and_then(|m| page.place_of(&m)) {
                    tab.scroll = y - 8;
                }
                height = page.height;
                tab.scroll = tab.scroll.clamp(0, (height - view.h).max(0));
                ui.hit_as(view, PAGE, Pointer::Text);
                ui.begin_view(view);
                page.draw(ui, view, tab.scroll, control, &found);
                ui.end_view();
            }
            ui.hit(Rect::new(view.right(), TOP, 12, view.h), SCROLL);
            ui.scrollbar(Rect::new(0, TOP, ui.w, view.h), tab.scroll, height);
            if let Some((what, bytes, total)) = tab.job.and_then(net::progress) {
                hint = match total {
                    Some(total) => format!("{what}: {} of {}", fs::size_text(bytes), fs::size_text(total)),
                    None if bytes > 0 => format!("{what}: {}", fs::size_text(bytes)),
                    None => format!("{what}..."),
                };
                // Unknown size: a piece that runs from left to right.
                let r = match total.filter(|t| *t > 0) {
                    Some(total) => Rect::new(0, TOP - 2, (ui.w as i64 * bytes as i64 / total as i64) as i32, 3),
                    None => Rect::new((step as i32 * 30) % (ui.w + 200) - 200, TOP - 2, 200, 3),
                };
                ui.c.fill(r, t.accent);
            }
            tab.page.as_ref().and_then(|p| (0..p.links.len() as u32).find(|&l| ui.over(LINK + l)))
        };
        if hint.is_empty() {
            hint = hovered.and_then(|l| self.target(l)).unwrap_or_default();
        }
        if !hint.is_empty() {
            let w = (Font::Small.width(&hint) + 20).min(ui.w - 40);
            let r = Rect::new(0, ui.h - 24, w, 24);
            ui.c.fill(r, t.card);
            ui.c.outline(r, 0, t.border, 255);
            ui.c.text_fit(Font::Small, 10, ui.h - 19, &hint, t.dim, w - 16);
        }
        if let Some(find) = &self.find {
            let r = Rect::new(ui.w - 330, TOP + 8, 306, 44);
            ui.c.round(r, 10, t.title, 255);
            ui.c.outline(r, 10, t.border, 255);
            ui.hit_as(r, u32::MAX / 2, Pointer::Arrow); // not the page behind it
            find.draw(ui, Rect::new(r.x + 7, r.y + 7, 212, 30), FIND, self.finding, "search-16", "Find on this page");
            ui.tool(Rect::new(r.x + 226, r.y + 7, 32, 30), "chevron-right-16", false, true, FIND_NEXT);
            ui.tool(Rect::new(r.x + 264, r.y + 7, 32, 30), "x-16", false, true, FIND_CLOSE);
        }
    }

    fn click(&mut self, id: u32, pos: (i32, i32), double: bool, sys: &mut Sys) {
        self.pressed = None;
        if id != ADDRESS {
            self.typing = false;
        }
        self.finding = id == FIND;
        if id < CONTROL {
            self.control = None;
        }
        match id {
            BACK => self.step(-1, sys),
            FORWARD => self.step(1, sys),
            RELOAD if self.tab().job.is_some() => self.tab().stop(),
            RELOAD => self.load(sys),
            HOME => self.go("home:", None, sys),
            ADDRESS => {
                if self.typing {
                    let r = Rect::new(150, 0, 100, 32);
                    self.bar.click(pos.0 - Field::inner(r, "x").x, self.view.w - 280, shift_held());
                } else {
                    self.typing = true;
                    self.bar.select_all(); // ready to be replaced
                }
            }
            STAR => self.toggle_bookmark(sys),
            MENU => {
                let real = self.tab().url.is_some();
                let engine = ENGINES[prefs::get("search", 0) % ENGINES.len()].0;
                sys.ask(Request::Menu(vec![
                    item("plus-16", "New tab", "Ctrl+T", M_NEW_TAB, true), item("x-16", "Close this tab", "", M_CLOSE_TAB, true), line(),
                    item("search-16", "Find on this page", "Ctrl+F", M_FIND, true), item("copy-16", "Copy all text", "", M_COPY_ALL, true),
                    item("copy-16", "Copy the address", "", M_COPY_ADDRESS, real), item("save-16", "Save the page", "Ctrl+S", M_SAVE, real),
                    item("file-text-16", "Show the HTML source", "", M_SOURCE, real), line(),
                    item("clock-16", "History", "Ctrl+H", M_HISTORY, true), item("trash-2-16", "Clear the history", "", M_CLEAR, true),
                    item("download-16", "Downloads", "", M_DOWNLOADS, true), item("globe-16", &format!("Search with: {engine}"), "", M_ENGINE, true),
                ], Some((self.view.w - 200, TOP - 4))));
            }
            NEW_TAB => self.new_tab("home:", sys),
            READER => {
                let tab = self.tab();
                if let Some(p) = &mut tab.page {
                    p.only_main ^= true;
                    tab.scroll = 0;
                    tab.stale = true;
                }
            }
            SCROLL => self.scroll_to(pos.1),
            FIND_NEXT => self.find_next(),
            FIND_CLOSE => self.find = None,
            TAB_CLOSE..300 => self.close_tab((id - TAB_CLOSE) as usize, sys),
            TAB..TAB_CLOSE => {
                self.now = (id - TAB) as usize;
                self.show_address();
            }
            PAGE => {
                let view = self.view;
                let tab = self.tab();
                let (x, y) = (pos.0 - view.x, pos.1 - view.y + tab.scroll);
                if let Some(p) = &mut tab.page {
                    p.selected = p.piece_at(x, y).filter(|_| double).map(|i| (i, i));
                }
            }
            CONTROL.. if id < u32::MAX / 4 => self.use_control((id - CONTROL) as usize, pos, sys),
            LINK..CONTROL => self.pressed = Some(id - LINK), // follow it when released
            _ => {}
        }
    }

    fn drag(&mut self, id: u32, pos: (i32, i32), _sys: &mut Sys) -> bool {
        if id == SCROLL {
            self.scroll_to(pos.1);
            return true;
        }
        if id != PAGE {
            return false;
        }
        // Select text. At the edges, scroll on.
        let view = self.view;
        let tab = self.tab();
        if pos.1 > view.bottom() - 10 {
            tab.scroll += 20;
        } else if pos.1 < view.y + 10 {
            tab.scroll -= 20;
        }
        let (x, y) = (pos.0 - view.x, pos.1 - view.y + tab.scroll);
        if let Some(p) = &mut tab.page {
            if let Some(i) = p.piece_at(x, y) {
                p.selected = Some((p.selected.map_or(i, |s| s.0), i));
            }
        }
        true
    }

    fn release(&mut self, id: u32, _pos: (i32, i32), sys: &mut Sys) -> bool {
        if let Some(link) = self.pressed.take().filter(|l| id == LINK + l) {
            self.follow(link, sys);
            return true;
        }
        false
    }

    fn context(&mut self, id: Option<u32>, _pos: (i32, i32), sys: &mut Sys) {
        match id {
            Some(id) if (LINK..CONTROL).contains(&id) => {
                self.menu_link = self.target(id - LINK).unwrap_or_default();
                let ok = self.menu_link.contains("://");
                sys.ask(Request::Menu(vec![
                    item("plus-16", "Open in a new tab", "", M_LINK_TAB, ok), item("copy-16", "Copy the address", "", M_LINK_COPY, ok),
                    item("download-16", "Save the target as a file", "", M_LINK_SAVE, ok),
                ], None));
            }
            Some(PAGE) => {
                let selected = self.tab().page.as_ref().is_some_and(|p| p.selected.is_some());
                sys.ask(Request::Menu(vec![
                    item("copy-16", "Copy", "Ctrl+C", M_COPY, selected), item("search-16", "Search for this text", "", M_SEARCH, selected),
                    item("copy-16", "Copy all text", "", M_COPY_ALL, true), line(), item("save-16", "Save the page", "Ctrl+S", M_SAVE, true),
                    item("file-text-16", "Show the HTML source", "", M_SOURCE, true),
                ], None));
            }
            _ => {}
        }
    }

    fn menu(&mut self, id: u32, sys: &mut Sys) {
        match id {
            M_NEW_TAB => self.new_tab("home:", sys),
            M_CLOSE_TAB => self.close_tab(self.now, sys),
            M_HISTORY => self.go("history:", None, sys),
            M_CLEAR => self.seen.clear(),
            M_DOWNLOADS => {
                let _ = sys.shell.change_files(|fs| {
                    fs.ensure_home();
                    Ok(())
                });
                sys.ask(Request::ShowFolder(String::from("/Downloads")));
            }
            M_SAVE => {
                let name = fs::clean_name(&html::tidy(&self.tab().title));
                let name = if fs::extension(&name).starts_with("htm") { name } else { format!("{name}.html") };
                sys.ask(Request::Dialog(Dialog::ask(M_SAVE, "Save the page", "File name in Downloads:", &name, "Save")));
            }
            M_SOURCE => self.go("source:", None, sys),
            M_FIND => {
                self.find.get_or_insert_with(Field::default).select_all();
                (self.finding, self.typing, self.control) = (true, false, None);
            }
            M_COPY_ADDRESS => clipboard::set_text(&self.tab().address.clone()),
            M_COPY | M_COPY_ALL => {
                if let Some(p) = &self.tab().page {
                    clipboard::set_text(&p.text(id == M_COPY_ALL));
                }
            }
            M_SEARCH => {
                let text = self.tab().page.as_ref().map(|p| p.text(false)).unwrap_or_default();
                let short: String = text.chars().take(80).collect();
                self.search(&short, sys);
            }
            M_ENGINE => {
                prefs::set("search", (prefs::get("search", 0) + 1) % ENGINES.len());
                let tab = self.tab();
                if tab.visits[tab.at].address == "home:" {
                    self.load(sys);
                }
            }
            M_LINK_TAB => {
                let to = self.menu_link.clone();
                self.new_tab(&to, sys);
            }
            M_LINK_COPY => clipboard::set_text(&self.menu_link),
            M_LINK_SAVE => {
                let to = self.menu_link.clone();
                self.download(&to, sys);
            }
            M_CHOICE.. => {
                let (control, option) = (((id - M_CHOICE) / 100) as usize, ((id - M_CHOICE) % 100) as usize);
                if let Some(c) = self.tab().page.as_mut().and_then(|p| p.controls.get_mut(control)) {
                    let sent = c.options[option].1.clone();
                    c.value.set(&sent);
                }
            }
            _ => {}
        }
    }

    fn answer(&mut self, tag: u32, value: String, sys: &mut Sys) {
        if tag == M_SAVE {
            let data = self.tab().source.clone();
            Self::save_file(data, &fs::clean_name(&value), sys);
        }
    }

    fn key(&mut self, key: &Key, sys: &mut Sys) -> bool {
        match key {
            Key::Ctrl('t') => return { self.new_tab("home:", sys); true },
            Key::Ctrl('l') => {
                (self.typing, self.control, self.finding) = (true, None, false);
                self.bar.select_all();
                return true;
            }
            Key::Ctrl('f') => return { self.menu(M_FIND, sys); true },
            Key::Ctrl('s') => return { self.menu(M_SAVE, sys); true },
            Key::Ctrl('h') => return { self.menu(M_HISTORY, sys); true },
            Key::Ctrl('d') => return { self.toggle_bookmark(sys); true },
            Key::Ctrl('r') | Key::F5 => return { self.load(sys); true },
            _ => {}
        }
        if self.typing {
            match key {
                Key::Enter => {
                    let text = self.bar.text.clone();
                    self.enter(&text, sys);
                }
                Key::Escape => self.show_address(),
                key => return self.bar.key(key),
            }
            return true;
        }
        if self.finding {
            match key {
                Key::Enter => self.find_next(),
                Key::Escape => (self.find, self.finding) = (None, false),
                key => return self.find.as_mut().is_some_and(|f| f.key(key)),
            }
            return true;
        }
        if let Some(i) = self.control {
            let Some(page) = &mut self.tabs[self.now].page else { return false };
            match key {
                Key::Enter => self.send_form(i, sys),
                Key::Escape => self.control = None,
                Key::Tab => {
                    let next = (i + 1..page.controls.len()).chain(0..i).find(|&n| matches!(page.controls[n].kind, Kind::Text | Kind::Password));
                    if let Some(n) = next {
                        page.controls[n].value.select_all();
                        self.control = Some(n);
                    }
                }
                key => return page.controls[i].value.key(key),
            }
            return true;
        }
        let screen = self.view.h - 40;
        let tab = self.tab();
        match key {
            Key::Ctrl('c') => self.menu(M_COPY, sys),
            Key::Down => tab.scroll += 40,
            Key::Up => tab.scroll -= 40,
            Key::PageDown | Key::Char(' ') => tab.scroll += screen,
            Key::PageUp => tab.scroll -= screen,
            Key::Home => tab.scroll = 0,
            Key::End => tab.scroll = i32::MAX / 2,
            Key::Backspace | Key::Left => self.step(-1, sys),
            Key::Right => self.step(1, sys),
            Key::Escape => {
                tab.stop();
                self.find = None;
            }
            _ => return false,
        }
        true
    }

    fn wheel(&mut self, steps: i32, _sys: &mut Sys) -> bool {
        self.tab().scroll -= steps * 60;
        true
    }

    fn tick(&mut self, _now: u64, sys: &mut Sys) -> bool {
        self.step += 1;
        let mut changed = false;
        for i in 0..self.tabs.len() {
            if let Some(answer) = self.tabs[i].job.and_then(net::take) {
                self.tabs[i].job = None;
                self.arrived(i, answer, sys);
                if i == self.now && !self.typing {
                    let shown = self.tabs[i].address.clone();
                    self.bar.set(&shown);
                }
                changed = true;
            }
            changed |= self.tabs[i].job.is_some();
        }
        changed |= Self::pictures(&mut self.tabs[self.now]);
        let mut done = Vec::new();
        self.downloads.retain(|&job| match net::take(job) {
            Some(answer) => {
                done.push(answer);
                false
            }
            None => true,
        });
        for answer in done {
            match answer {
                Ok(Answer::Page(p)) if p.status < 400 => {
                    let name = p.name.clone().unwrap_or_else(|| url::file_name(&p.url.path));
                    Self::save_file(p.body, &name, sys);
                }
                Ok(_) => sys.ask(Request::Toast("info-20", theme::ORANGE, String::from("Download failed"), String::from("The server does not have this file."))),
                Err(e) => sys.ask(Request::Toast("info-20", theme::ORANGE, String::from("Download failed"), e)),
            }
        }
        changed
    }

    fn open_file(&mut self, path: &str, sys: &mut Sys) {
        // Always a new tab, so that nothing gets lost.
        let fresh = self.tab().url.is_none() && self.tab().at == 0;
        if path.starts_with('/') {
            let to = format!("file:{path}");
            if fresh { self.go(&to, None, sys) } else { self.new_tab(&to, sys) }
        } else {
            if !fresh {
                self.new_tab("home:", sys);
            }
            self.enter(path, sys);
        }
    }
}
