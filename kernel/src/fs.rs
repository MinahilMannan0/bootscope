//! File system with directories, kept in RAM and saved to disk.
//!
//! Every entry (file or directory) is stored under its full path, like
//! "/notes/todo.txt". A directory is an entry with no data; its children are
//! the entries whose path starts with "<dir>/". The shell keeps a current
//! directory, so relative names ("todo.txt", "../x", ".") work as usual.
//!
//! If a data disk is attached (ata.rs), the whole file system is written to it
//! after every change in a small format of our own ("BSFS"), and loaded again
//! at boot - so files survive a reboot:
//!
//!   sector 0:   "BSFS" magic, version, entry count, data length, checksum
//!   sector 1..: entries, one after another:
//!               kind (1 byte) | path length (2) | data length (4) | path | data

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

const MAX_ENTRIES: usize = 128;
const MAX_NAME_LEN: usize = 24;
const MAX_PATH_LEN: usize = 120;
const MAX_FILE_SIZE: usize = 32 * 1024;
const MAGIC: &[u8; 4] = b"BSFS";
const VERSION: u8 = 1;

pub struct File {
    pub path: String,
    pub is_dir: bool,
    pub data: String,
}

impl File {
    /// The last part of the path ("todo.txt" for "/notes/todo.txt").
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or("")
    }
}

#[derive(Debug)]
pub enum FsError {
    NotFound,
    AlreadyExists,
    InvalidName,
    TooManyFiles,
    FileTooLarge,
    IsDirectory,
    NotDirectory,
    NotEmpty,
}

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let message = match self {
            FsError::NotFound => "no such file or directory",
            FsError::AlreadyExists => "already exists",
            FsError::InvalidName => "invalid name (use letters, digits, '.', '_', '-'; max 24 per part)",
            FsError::TooManyFiles => "file system full (128 entries)",
            FsError::FileTooLarge => "file too large (max 32 KiB)",
            FsError::IsDirectory => "is a directory",
            FsError::NotDirectory => "not a directory",
            FsError::NotEmpty => "directory not empty",
        };
        f.write_str(message)
    }
}

pub struct RamFs {
    entries: Vec<File>,
    cwd: String,
}

impl RamFs {
    /// A fresh file system with a few example files.
    pub fn new() -> Self {
        let mut fs = RamFs { entries: Vec::new(), cwd: String::from("/") };
        let _ = fs.write("readme.txt", "Welcome to BootScope! With a data disk attached, files are saved \
            to disk and survive a reboot. Try: mkdir, cd, ls, tree.", false);
        let _ = fs.mkdir("docs");
        let _ = fs.write("docs/commands.txt", "Type 'help' for every command. Try 'run hello', \
            'threads', 'vm demo' and 'desktop'.", false);
        fs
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

    /// Turn a name relative to the current directory into a clean absolute path.
    pub fn resolve(&self, name: &str) -> Result<String, FsError> {
        let mut parts: Vec<&str> = Vec::new();
        let start = if name.starts_with('/') { "" } else { self.cwd.as_str() };
        for part in start.split('/').chain(name.split('/')) {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                p => {
                    let valid = p.len() <= MAX_NAME_LEN
                        && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-');
                    if !valid {
                        return Err(FsError::InvalidName);
                    }
                    parts.push(p);
                }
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

    fn is_dir(&self, path: &str) -> bool {
        path == "/" || self.find(path).is_some_and(|i| self.entries[i].is_dir)
    }

    fn parent(path: &str) -> &str {
        match path.rfind('/') {
            Some(0) | None => "/",
            Some(i) => &path[..i],
        }
    }

    fn add(&mut self, path: String, is_dir: bool) -> Result<usize, FsError> {
        if path == "/" || self.find(&path).is_some() {
            return Err(FsError::AlreadyExists);
        }
        if !self.is_dir(Self::parent(&path)) {
            return Err(FsError::NotFound);
        }
        if self.entries.len() >= MAX_ENTRIES {
            return Err(FsError::TooManyFiles);
        }
        self.entries.push(File { path, is_dir, data: String::new() });
        Ok(self.entries.len() - 1)
    }

    /// Entries directly inside a directory, directories first, sorted by name.
    pub fn list(&self, dir: &str) -> Result<Vec<&File>, FsError> {
        let path = self.resolve(dir)?;
        if !self.is_dir(&path) {
            return Err(if self.find(&path).is_some() { FsError::NotDirectory } else { FsError::NotFound });
        }
        let mut out: Vec<&File> = self.entries.iter().filter(|f| Self::parent(&f.path) == path).collect();
        out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.path.cmp(&b.path)));
        Ok(out)
    }

    pub fn create(&mut self, name: &str) -> Result<(), FsError> {
        let path = self.resolve(name)?;
        self.add(path, false).map(|_| ())
    }

    pub fn mkdir(&mut self, name: &str) -> Result<(), FsError> {
        let path = self.resolve(name)?;
        self.add(path, true).map(|_| ())
    }

    pub fn cd(&mut self, name: &str) -> Result<(), FsError> {
        let path = self.resolve(if name.is_empty() { "/" } else { name })?;
        if !self.is_dir(&path) {
            return Err(if self.find(&path).is_some() { FsError::NotDirectory } else { FsError::NotFound });
        }
        self.cwd = path;
        Ok(())
    }

    /// Write text to a file (creating it if needed). `append` adds a new line.
    pub fn write(&mut self, name: &str, text: &str, append: bool) -> Result<(), FsError> {
        let path = self.resolve(name)?;
        let index = match self.find(&path) {
            Some(i) => i,
            None => self.add(path, false)?,
        };
        let file = &mut self.entries[index];
        if file.is_dir {
            return Err(FsError::IsDirectory);
        }
        let new_len = if append { file.data.len() + text.len() + 1 } else { text.len() };
        if new_len > MAX_FILE_SIZE {
            return Err(FsError::FileTooLarge);
        }
        if append {
            if !file.data.is_empty() {
                file.data.push('\n');
            }
            file.data.push_str(text);
        } else {
            file.data = String::from(text);
        }
        Ok(())
    }

    pub fn read(&self, name: &str) -> Result<&str, FsError> {
        let path = self.resolve(name)?;
        let file = &self.entries[self.find(&path).ok_or(FsError::NotFound)?];
        if file.is_dir {
            return Err(FsError::IsDirectory);
        }
        Ok(&file.data)
    }

    /// Delete a file or an empty directory.
    pub fn remove(&mut self, name: &str) -> Result<(), FsError> {
        let path = self.resolve(name)?;
        let index = self.find(&path).ok_or(FsError::NotFound)?;
        if self.entries[index].is_dir && self.entries.iter().any(|f| Self::parent(&f.path) == path) {
            return Err(FsError::NotEmpty);
        }
        self.entries.remove(index);
        if self.cwd == path || self.cwd.starts_with(&(path.to_string() + "/")) {
            self.cwd = String::from("/");
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Saving to and loading from the data disk
    // -----------------------------------------------------------------------

    /// The whole file system as bytes in BSFS format (padded to whole sectors).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut body = Vec::new();
        for f in &self.entries {
            body.push(f.is_dir as u8);
            body.extend_from_slice(&(f.path.len() as u16).to_le_bytes());
            body.extend_from_slice(&(f.data.len() as u32).to_le_bytes());
            body.extend_from_slice(f.path.as_bytes());
            body.extend_from_slice(f.data.as_bytes());
        }
        let mut out = alloc::vec![0u8; crate::ata::SECTOR_SIZE];
        out[..4].copy_from_slice(MAGIC);
        out[4] = VERSION;
        out[8..12].copy_from_slice(&(self.entries.len() as u32).to_le_bytes());
        out[12..16].copy_from_slice(&(body.len() as u32).to_le_bytes());
        out[16..24].copy_from_slice(&crate::integrity::fnv1a(&body).to_le_bytes());
        out.extend_from_slice(&body);
        out.resize(out.len().div_ceil(crate::ata::SECTOR_SIZE) * crate::ata::SECTOR_SIZE, 0);
        out
    }

    /// Size of the body (after sector 0) if `header` is a valid BSFS header.
    pub fn body_len(header: &[u8]) -> Option<usize> {
        if &header[..4] != MAGIC || header[4] != VERSION {
            return None;
        }
        Some(u32::from_le_bytes(header[12..16].try_into().ok()?) as usize)
    }

    /// Rebuild the file system from bytes written by `to_bytes`.
    pub fn from_bytes(header: &[u8], body: &[u8]) -> Option<RamFs> {
        let count = u32::from_le_bytes(header[8..12].try_into().ok()?) as usize;
        let checksum = u64::from_le_bytes(header[16..24].try_into().ok()?);
        if crate::integrity::fnv1a(body) != checksum {
            return None;
        }
        let mut fs = RamFs { entries: Vec::new(), cwd: String::from("/") };
        let mut at = 0;
        for _ in 0..count.min(MAX_ENTRIES) {
            let is_dir = *body.get(at)? == 1;
            let path_len = u16::from_le_bytes(body.get(at + 1..at + 3)?.try_into().ok()?) as usize;
            let data_len = u32::from_le_bytes(body.get(at + 3..at + 7)?.try_into().ok()?) as usize;
            at += 7;
            let path = core::str::from_utf8(body.get(at..at + path_len)?).ok()?;
            at += path_len;
            let data = core::str::from_utf8(body.get(at..at + data_len)?).ok()?;
            at += data_len;
            fs.entries.push(File { path: String::from(path), is_dir, data: String::from(data) });
        }
        Some(fs)
    }
}
