//! File system with folders. It lives in RAM and is saved to disk.
//!
//! Every entry (file or folder) is stored under its full path, like
//! "/notes/todo.txt". A folder is an entry with no data; its children are the
//! entries whose path starts with "<folder>/". The shell keeps a current
//! folder, so relative names ("todo.txt", "../x", ".") work as usual.
//!
//! Files hold bytes, not only text, so pictures and downloads work too.
//! storage.rs writes every change to the data disk, so files survive a reboot.
//!
//! Deleting from the desktop moves an entry to the folder "/.trash". The entry
//! remembers where it came from (`origin`), so it can be put back.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

pub const MAX_ENTRIES: usize = 2000;
pub const MAX_NAME_LEN: usize = 60;
const MAX_PATH_LEN: usize = 240;
pub const MAX_FILE_SIZE: usize = 8 * 1024 * 1024;
/// All files together. They are kept in RAM, so this protects the heap.
pub const MAX_TOTAL: usize = 48 * 1024 * 1024;
pub const TRASH: &str = "/.trash";
/// Folders that every BootScope has.
pub const HOME: [&str; 3] = ["/Documents", "/Pictures", "/Downloads"];

pub struct File {
    pub path: String,
    pub is_dir: bool,
    pub data: Vec<u8>,
    /// When it was last changed (see `rtc::Time::packed`), 0 = unknown.
    pub modified: u32,
    /// For something in the trash: the path it had before.
    pub origin: String,
    /// First sector on the disk and checksum; None if the disk does not have
    /// this data yet.
    pub place: Option<(u32, u64)>,
}

impl File {
    /// The last part of the path ("todo.txt" for "/notes/todo.txt").
    pub fn name(&self) -> &str {
        name_of(&self.path)
    }
    /// The content as text; None for pictures and other binary files.
    pub fn text(&self) -> Option<&str> {
        core::str::from_utf8(&self.data).ok().filter(|t| !t.contains('\0'))
    }
}

pub fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or("")
}

/// "/a/b.txt" -> "/a"; "/b.txt" -> "/".
pub fn parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &path[..i],
    }
}

/// Put a name into a folder.
pub fn join(dir: &str, name: &str) -> String {
    if dir == "/" { format!("/{name}") } else { format!("{dir}/{name}") }
}

/// Ending in lower case, without the dot ("png"), or "".
pub fn extension(path: &str) -> String {
    match name_of(path).rsplit_once('.') {
        Some((stem, end)) if !stem.is_empty() => end.to_ascii_lowercase(),
        _ => String::new(),
    }
}

pub fn is_picture(path: &str) -> bool {
    matches!(extension(path).as_str(), "png" | "jpg" | "jpeg")
}

/// Is `path` the same as `dir`, or somewhere inside it?
pub fn inside(path: &str, dir: &str) -> bool {
    dir == "/" || path == dir || path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

/// "812 B", "14 KB", "3.2 MB"
pub fn size_text(bytes: usize) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1048575 => format!("{} KB", bytes.div_ceil(1024)),
        _ => format!("{}.{} MB", bytes / 1048576, bytes % 1048576 * 10 / 1048576),
    }
}

#[derive(Debug, PartialEq)]
pub enum FsError {
    NotFound,
    AlreadyExists,
    InvalidName,
    TooManyFiles,
    FileTooLarge,
    Full,
    DiskFull,
    IsDirectory,
    NotDirectory,
    NotEmpty,
    NotText,
    IntoItself,
    Protected,
}

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            FsError::NotFound => "no such file or directory",
            FsError::AlreadyExists => "already exists",
            FsError::InvalidName => "invalid name (up to 60 letters; not / \\ : * ? \" < > |)",
            FsError::TooManyFiles => "file system full (2000 entries)",
            FsError::FileTooLarge => "file too large (max 8 MB)",
            FsError::Full => "file system full (48 MB)",
            FsError::DiskFull => "the disk is full, so this change is only in memory",
            FsError::IsDirectory => "is a directory",
            FsError::NotDirectory => "not a directory",
            FsError::NotEmpty => "directory not empty",
            FsError::NotText => "this is not a text file",
            FsError::IntoItself => "a folder cannot go into itself",
            FsError::Protected => "this folder belongs to the system",
        })
    }
}

type Result<T> = core::result::Result<T, FsError>;

pub struct RamFs {
    pub(crate) entries: Vec<File>,
    cwd: String,
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name == name.trim()
        && name != "."
        && name != ".."
        && name.chars().all(|c| (' '..='~').contains(&c) && !"/\\:*?\"<>|".contains(c))
}

/// Turn any text (a web address, for example) into a name that is allowed.
pub fn clean_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || " .-_()".contains(c) { c } else { '_' }).collect();
    let mut s = s.trim().trim_matches('_').to_string();
    if s.len() > MAX_NAME_LEN {
        let end = extension(&s);
        s.truncate(MAX_NAME_LEN - 9);
        if !end.is_empty() && end.len() < 8 {
            s = format!("{}.{end}", s.trim());
        }
    }
    if valid_name(&s) { s } else { String::from("file") }
}

impl RamFs {
    /// A fresh file system with a few example files.
    pub fn new() -> Self {
        let mut fs = RamFs::empty();
        let _ = fs.write("readme.txt", "Welcome to BootScope!\n\nFiles you make here are saved to the disk and survive a restart.\n\
            In the Files app, right-click anything to rename, copy, cut, paste or delete it.\n\
            In the Terminal, try: mkdir, cd, ls, tree, cp, mv, find.", false);
        let _ = fs.mkdir("docs");
        let _ = fs.write("docs/commands.txt", "Type 'help' for every command. Try 'run hello', \
            'threads', 'vm demo', 'ping example.com' and 'desktop'.", false);
        fs.ensure_home();
        fs
    }

    pub fn empty() -> Self {
        RamFs { entries: Vec::new(), cwd: String::from("/") }
    }

    /// Make sure the standard folders exist.
    pub fn ensure_home(&mut self) {
        for dir in HOME {
            let _ = self.mkdir(dir);
        }
    }

    pub fn files(&self) -> &[File] {
        &self.entries
    }

    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    pub fn total_bytes(&self) -> usize {
        self.entries.iter().map(|f| f.data.len()).sum()
    }

    /// Bytes in a file, or in everything below a folder.
    pub fn size_of(&self, path: &str) -> usize {
        self.entries.iter().filter(|f| inside(&f.path, path)).map(|f| f.data.len()).sum()
    }

    /// Turn a name relative to the current folder into a clean absolute path.
    pub fn resolve(&self, name: &str) -> Result<String> {
        let mut parts: Vec<&str> = Vec::new();
        let start = if name.starts_with('/') { "" } else { self.cwd.as_str() };
        for part in start.split('/').chain(name.split('/')) {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                p if valid_name(p) => parts.push(p),
                _ => return Err(FsError::InvalidName),
            }
        }
        let mut path = String::new();
        for p in &parts {
            path.push('/');
            path.push_str(p);
        }
        if path.is_empty() {
            path.push('/');
        }
        if path.len() > MAX_PATH_LEN {
            return Err(FsError::InvalidName);
        }
        Ok(path)
    }

    fn find(&self, path: &str) -> Option<usize> {
        self.entries.iter().position(|f| f.path == path)
    }

    pub fn get(&self, path: &str) -> Option<&File> {
        self.find(path).map(|i| &self.entries[i])
    }

    pub fn exists(&self, path: &str) -> bool {
        path == "/" || self.find(path).is_some()
    }

    pub fn is_dir(&self, path: &str) -> bool {
        path == "/" || self.find(path).is_some_and(|i| self.entries[i].is_dir)
    }

    fn add(&mut self, path: String, is_dir: bool) -> Result<usize> {
        if path == "/" || self.find(&path).is_some() {
            return Err(FsError::AlreadyExists);
        }
        if !self.is_dir(parent(&path)) {
            return Err(FsError::NotFound);
        }
        if self.entries.len() >= MAX_ENTRIES {
            return Err(FsError::TooManyFiles);
        }
        self.entries.push(File { path, is_dir, data: Vec::new(), modified: crate::rtc::now().packed(), origin: String::new(), place: None });
        Ok(self.entries.len() - 1)
    }

    /// Entries directly inside a folder, folders first, sorted by name.
    pub fn list(&self, dir: &str) -> Result<Vec<&File>> {
        let path = self.resolve(dir)?;
        if !self.is_dir(&path) {
            return Err(if self.find(&path).is_some() { FsError::NotDirectory } else { FsError::NotFound });
        }
        let mut out: Vec<&File> = self.entries.iter().filter(|f| parent(&f.path) == path).collect();
        out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| compare_names(&a.path, &b.path)));
        Ok(out)
    }

    pub fn create(&mut self, name: &str) -> Result<()> {
        let path = self.resolve(name)?;
        self.add(path, false).map(|_| ())
    }

    pub fn mkdir(&mut self, name: &str) -> Result<()> {
        let path = self.resolve(name)?;
        self.add(path, true).map(|_| ())
    }

    pub fn cd(&mut self, name: &str) -> Result<()> {
        let path = self.resolve(if name.is_empty() { "/" } else { name })?;
        if !self.is_dir(&path) {
            return Err(if self.find(&path).is_some() { FsError::NotDirectory } else { FsError::NotFound });
        }
        self.cwd = path;
        Ok(())
    }

    /// Write text to a file (creating it if needed). `append` adds a new line.
    pub fn write(&mut self, name: &str, text: &str, append: bool) -> Result<()> {
        if !append {
            return self.write_bytes(name, text.as_bytes().to_vec());
        }
        let path = self.resolve(name)?;
        let mut data = match self.get(&path) {
            Some(f) if f.is_dir => return Err(FsError::IsDirectory),
            Some(f) => f.data.clone(),
            None => Vec::new(),
        };
        if !data.is_empty() {
            data.push(b'\n');
        }
        data.extend_from_slice(text.as_bytes());
        self.write_bytes(&path, data)
    }

    /// Replace the whole content of a file (creating it if needed).
    pub fn write_bytes(&mut self, name: &str, data: Vec<u8>) -> Result<()> {
        let path = self.resolve(name)?;
        if data.len() > MAX_FILE_SIZE {
            return Err(FsError::FileTooLarge);
        }
        if self.is_dir(&path) {
            return Err(FsError::IsDirectory);
        }
        let old = self.get(&path).map_or(0, |f| f.data.len());
        if self.total_bytes() - old + data.len() > MAX_TOTAL {
            return Err(FsError::Full);
        }
        let index = match self.find(&path) {
            Some(i) => i,
            None => self.add(path, false)?,
        };
        let file = &mut self.entries[index];
        file.data = data;
        file.place = None;
        file.modified = crate::rtc::now().packed();
        Ok(())
    }

    pub fn read(&self, name: &str) -> Result<&str> {
        let path = self.resolve(name)?;
        let file = self.get(&path).ok_or(if path == "/" { FsError::IsDirectory } else { FsError::NotFound })?;
        if file.is_dir {
            return Err(FsError::IsDirectory);
        }
        file.text().ok_or(FsError::NotText)
    }

    /// Delete a file or an empty folder for good.
    pub fn remove(&mut self, name: &str) -> Result<()> {
        let path = self.resolve(name)?;
        let index = self.find(&path).ok_or(FsError::NotFound)?;
        if self.entries[index].is_dir && self.entries.iter().any(|f| parent(&f.path) == path) {
            return Err(FsError::NotEmpty);
        }
        self.remove_all(&path)
    }

    /// Delete a file, or a folder with everything in it, for good.
    pub fn remove_all(&mut self, name: &str) -> Result<()> {
        let path = self.resolve(name)?;
        if path == "/" {
            return Err(FsError::Protected);
        }
        self.find(&path).ok_or(FsError::NotFound)?;
        self.entries.retain(|f| !inside(&f.path, &path));
        self.fix_cwd();
        Ok(())
    }

    /// The current folder may have been moved or deleted.
    fn fix_cwd(&mut self) {
        while !self.is_dir(&self.cwd) {
            self.cwd = parent(&self.cwd).to_string();
        }
    }

    /// Move or rename; everything inside a folder moves with it.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (self.resolve(from)?, self.resolve(to)?);
        if from == to {
            return Ok(());
        }
        if from == "/" {
            return Err(FsError::Protected);
        }
        self.find(&from).ok_or(FsError::NotFound)?;
        if inside(&to, &from) {
            return Err(FsError::IntoItself);
        }
        if self.exists(&to) {
            return Err(FsError::AlreadyExists);
        }
        if !self.is_dir(parent(&to)) {
            return Err(FsError::NotFound);
        }
        let longest = self.entries.iter().filter(|f| inside(&f.path, &from)).map(|f| f.path.len()).max().unwrap_or(0);
        if longest - from.len() + to.len() > MAX_PATH_LEN {
            return Err(FsError::InvalidName);
        }
        for f in self.entries.iter_mut().filter(|f| inside(&f.path, &from)) {
            f.path = format!("{to}{}", &f.path[from.len()..]);
        }
        self.fix_cwd();
        Ok(())
    }

    /// Copy a file, or a folder with everything in it.
    pub fn copy(&mut self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (self.resolve(from)?, self.resolve(to)?);
        if from == "/" || (inside(&to, &from) && self.is_dir(&from)) {
            return Err(FsError::IntoItself);
        }
        self.find(&from).ok_or(FsError::NotFound)?;
        if self.exists(&to) {
            return Err(FsError::AlreadyExists);
        }
        if !self.is_dir(parent(&to)) {
            return Err(FsError::NotFound);
        }
        // Check every limit first, so that a copy is never left half done.
        let sources: Vec<usize> = (0..self.entries.len()).filter(|&i| inside(&self.entries[i].path, &from)).collect();
        if self.entries.len() + sources.len() > MAX_ENTRIES {
            return Err(FsError::TooManyFiles);
        }
        if self.total_bytes() + self.size_of(&from) > MAX_TOTAL {
            return Err(FsError::Full);
        }
        if sources.iter().any(|&i| self.entries[i].path.len() - from.len() + to.len() > MAX_PATH_LEN) {
            return Err(FsError::InvalidName);
        }
        let now = crate::rtc::now().packed();
        for i in sources {
            let f = &self.entries[i];
            let copy = File {
                path: format!("{to}{}", &f.path[from.len()..]), is_dir: f.is_dir, data: f.data.clone(),
                modified: now, origin: String::new(), place: None,
            };
            self.entries.push(copy);
        }
        Ok(())
    }

    /// A path in `dir` that is still free: "a.txt", "a (2).txt", "a (3).txt"...
    pub fn free_path(&self, dir: &str, name: &str) -> String {
        let first = join(dir, name);
        if !self.exists(&first) {
            return first;
        }
        let (stem, end) = match name.rsplit_once('.') {
            Some((stem, end)) if !stem.is_empty() => (stem, format!(".{end}")),
            _ => (name, String::new()),
        };
        // "a (2)" copied again becomes "a (3)", not "a (2) (2)".
        let stem = match stem.rsplit_once(" (") {
            Some((s, n)) if n.ends_with(')') && n[..n.len() - 1].parse::<u32>().is_ok() => s,
            _ => stem,
        };
        let stem = &stem[..stem.len().min(MAX_NAME_LEN.saturating_sub(end.len() + 7))];
        (2..).map(|n| join(dir, &format!("{} ({n}){end}", stem.trim_end()))).find(|p| !self.exists(p)).unwrap_or(first)
    }

    // --- trash ---------------------------------------------------------------

    pub fn trash(&mut self, name: &str) -> Result<()> {
        let path = self.resolve(name)?;
        if inside(&path, TRASH) || inside(TRASH, &path) || HOME.contains(&path.as_str()) {
            return Err(FsError::Protected);
        }
        let _ = self.mkdir(TRASH);
        let to = self.free_path(TRASH, name_of(&path));
        self.rename(&path, &to)?;
        if let Some(i) = self.find(&to) {
            self.entries[i].origin = path;
        }
        Ok(())
    }

    /// Put something from the trash back where it was. Returns its new path.
    pub fn restore(&mut self, path: &str) -> Result<String> {
        let file = self.get(path).ok_or(FsError::NotFound)?;
        let origin = if file.origin.is_empty() { join("/", file.name()) } else { file.origin.clone() };
        let dir = if self.is_dir(parent(&origin)) { parent(&origin) } else { "/" };
        let to = self.free_path(dir, name_of(&origin));
        self.rename(path, &to)?;
        if let Some(i) = self.find(&to) {
            self.entries[i].origin.clear();
        }
        Ok(to)
    }

    pub fn empty_trash(&mut self) -> Result<()> {
        self.entries.retain(|f| f.path == TRASH || !inside(&f.path, TRASH));
        self.fix_cwd();
        Ok(())
    }

    /// Files whose name contains `text`, anywhere below `dir` (not the trash).
    pub fn search(&self, dir: &str, text: &str) -> Vec<&File> {
        let text = text.to_ascii_lowercase();
        let mut found: Vec<&File> = self.entries.iter()
            .filter(|f| f.path != dir && inside(&f.path, dir) && (!inside(&f.path, TRASH) || inside(dir, TRASH)))
            .filter(|f| f.name().to_ascii_lowercase().contains(&text))
            .collect();
        found.sort_by(|a, b| compare_names(&a.path, &b.path));
        found
    }
}

/// Alphabetical, ignoring capitals, and "note 2" before "note 10".
pub fn compare_names(a: &str, b: &str) -> core::cmp::Ordering {
    let (mut a, mut b) = (a.bytes().peekable(), b.bytes().peekable());
    let number = |it: &mut core::iter::Peekable<core::str::Bytes>| {
        let mut n = 0u64;
        while let Some(d) = it.next_if(u8::is_ascii_digit) {
            n = n.saturating_mul(10).saturating_add((d - b'0') as u64);
        }
        n
    };
    loop {
        let order = match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return core::cmp::Ordering::Equal,
            (x, y) if x.is_some_and(|x| x.is_ascii_digit()) && y.is_some_and(|y| y.is_ascii_digit()) => number(&mut a).cmp(&number(&mut b)),
            (x, y) => {
                (a.next(), b.next());
                x.map(|c| c.to_ascii_lowercase()).cmp(&y.map(|c| c.to_ascii_lowercase()))
            }
        };
        if order != core::cmp::Ordering::Equal {
            return order;
        }
    }
}
