//! The apps. Each one is a struct that implements `App` (see desktop/mod.rs).

mod activity;
mod calculator;
mod editor;
mod files;
mod internet;
mod learn;
mod memory;
mod monitor;
mod paint;
mod settings;
mod snake;
mod terminal;

use super::{App, AppId};
use alloc::boxed::Box;

pub fn create(id: AppId) -> Box<dyn App> {
    match id {
        AppId::Learn => Box::new(learn::Learn::new()),
        AppId::Activity => Box::new(activity::Activity::new()),
        AppId::Terminal => Box::new(terminal::Terminal::new()),
        AppId::Files => Box::new(files::Files::new()),
        AppId::Editor => Box::new(editor::Editor::new()),
        AppId::Paint => Box::new(paint::Paint::new()),
        AppId::Internet => Box::new(internet::Internet::new()),
        AppId::Memory => Box::new(memory::Memory::new()),
        AppId::Monitor => Box::new(monitor::Monitor::new()),
        AppId::Calculator => Box::new(calculator::Calculator::new()),
        AppId::Snake => Box::new(snake::Snake::new()),
        AppId::Settings => Box::new(settings::Settings::new()),
    }
}

/// Make a picture the wallpaper. A copy is saved, so it is there next time.
fn use_as_wallpaper(picture: crate::picture::Picture, sys: &mut super::Sys) {
    use crate::wallpaper;
    let png = crate::picture::encode_png(picture.w, picture.h, &picture.px);
    let _ = sys.shell.change_files(|fs| fs.write_bytes(wallpaper::FILE, png));
    wallpaper::set_own(Some(picture));
    sys.ask(super::Request::Wallpaper(wallpaper::PALETTES.len()));
}

/// Start a program or a demo thread and tell the user if that failed.
fn start_demo(name: &str, sys: &mut super::Sys) {
    use alloc::string::String;
    let result = if let Some(p) = crate::process::PROGRAMS.iter().find(|p| p.name == name) {
        crate::process::spawn(p).map(|_| ())
    } else if let Some((name, entry, _)) = crate::thread::DEMOS.iter().find(|d| d.0 == name) {
        crate::thread::spawn(name, *entry).map(|_| ()).ok_or("too many threads")
    } else {
        Err("unknown program")
    };
    if let Err(e) = result {
        sys.ask(super::Request::Toast("info-20", crate::theme::ORANGE, String::from("Could not start it"), String::from(e)));
    }
}
