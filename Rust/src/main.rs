// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

mod config;
mod dialogs;
mod fileops;
mod panel;
mod popmenu;
mod prefs;
mod remote;
mod sites;
mod tray;
mod updates;
mod util;
mod viewer;
mod window;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

pub const APP_ID: &str = "io.github.threeeye.LinuxCommander";
pub const APP_NAME: &str = "Linux Commander";
pub const REPO: &str = "threeeye/LinuxCommander";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Icons that come with the program (the source folder's data/icons, or the installed copy).
pub fn icon_dir() -> PathBuf {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/icons");
    if src.is_dir() { src } else { util::home().join(".local/share/icons") }
}

/// Environment variables changed at startup to draw without the GPU, with their original values.
/// Programs started from Linux Commander get the original values back.
static RENDER_ENV: std::sync::OnceLock<Vec<(&'static str, Option<String>)>> = std::sync::OnceLock::new();

pub fn render_env() -> &'static [(&'static str, Option<String>)] {
    RENDER_ENV.get().map(Vec::as_slice).unwrap_or(&[])
}

/// GTK 4 loads the graphics drivers (OpenGL, and with them e.g. LLVM or NVIDIA's libraries) even for a
/// simple window, which costs about 100 MB of memory. A file list draws fine in software, so unless
/// Preferences → Behavior → "Use the graphics card" is on (or GSK_RENDERER is set), draw with cairo and
/// keep OpenGL from being loaded at all.
fn use_software_rendering() {
    if config::Config::load().gpu_rendering || std::env::var_os("GSK_RENDERER").is_some() {
        return;
    }
    let debug = std::env::var("GDK_DEBUG").ok();
    let new_debug = match &debug {
        Some(d) if !d.is_empty() => format!("{d},gl-disable"),
        _ => "gl-disable".to_string(),
    };
    let changes = vec![
        ("GSK_RENDERER", None, "cairo".to_string()),
        ("GDK_DEBUG", debug, new_debug), // GTK up to 4.14
        ("GDK_DISABLE", std::env::var("GDK_DISABLE").ok(), "gl".to_string()), // GTK 4.16 and later
    ];
    let mut saved = vec![];
    for (name, original, value) in changes {
        // SAFETY: called first thing in main, before any other thread exists.
        unsafe { std::env::set_var(name, value) };
        saved.push((name, original));
    }
    let _ = RENDER_ENV.set(saved);
}

fn main() -> glib::ExitCode {
    use_software_rendering();
    // LC_NON_UNIQUE=1 allows a second, separate instance (used for testing).
    let flags = if std::env::var_os("LC_NON_UNIQUE").is_some() {
        gio::ApplicationFlags::NON_UNIQUE
    } else {
        gio::ApplicationFlags::empty()
    };
    let app = gtk::Application::builder().application_id(APP_ID).flags(flags).build();
    let win: Rc<RefCell<Option<Rc<window::Win>>>> = Rc::new(RefCell::new(None));
    app.connect_startup(|_| {
        glib::set_application_name(APP_NAME);
        glib::set_prgname(Some("linux-commander"));
        if let Some(display) = gdk::Display::default() {
            gtk::IconTheme::for_display(&display).add_search_path(icon_dir());
        }
        gtk::Window::set_default_icon_name("linux-commander");
    });
    let w = win.clone();
    app.connect_activate(move |app| {
        // a second start only brings the existing window to the front
        if let Some(existing) = w.borrow().as_ref() {
            existing.window.set_visible(true);
            existing.window.present();
            return;
        }
        *w.borrow_mut() = Some(window::Win::new(app));
    });
    let code = app.run_with_args::<&str>(&[]);
    win.borrow_mut().take();
    code
}
