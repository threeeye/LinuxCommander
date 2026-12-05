// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! Small modal dialogs. GTK 4 dialogs don't block, so each takes a callback for the answer.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::util::{base_name, format_time, group_digits, split_ext};

/// A modal window with a content area and a button row. Esc closes it.
pub struct Dialog {
    pub window: gtk::Window,
    pub content: gtk::Box,
    pub buttons: gtk::Box,
}

impl Dialog {
    pub fn new(parent: Option<&gtk::Window>, title: &str) -> Dialog {
        let window = gtk::Window::builder().title(title).modal(true).resizable(false).build();
        window.set_transient_for(parent);
        window.set_destroy_with_parent(true);
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 12);
        {
            let m = 12;
            outer.set_margin_top(m);
            outer.set_margin_bottom(m);
            outer.set_margin_start(m);
            outer.set_margin_end(m);
        }
        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_vexpand(true);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.set_halign(gtk::Align::End);
        outer.append(&content);
        outer.append(&buttons);
        window.set_child(Some(&outer));
        let keys = gtk::EventControllerKey::new();
        let w = window.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(w) = w.upgrade() {
                    w.close();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        Dialog { window, content, buttons }
    }

    pub fn add_button(&self, label: &str, suggested: bool) -> gtk::Button {
        let b = gtk::Button::with_mnemonic(label);
        if suggested {
            b.add_css_class("suggested-action");
            self.window.set_default_widget(Some(&b));
        }
        self.buttons.append(&b);
        b
    }

    pub fn present(&self) {
        self.window.present();
    }
}

fn dim(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    l.set_wrap(true);
    l.set_max_width_chars(60);
    l.add_css_class("dim-label");
    l
}

/// An error message with an OK button.
pub fn error(parent: &gtk::Window, text: &str, secondary: Option<&str>) {
    let d = gtk::AlertDialog::builder().message(text).modal(true).build();
    if let Some(s) = secondary.filter(|s| !s.is_empty()) {
        d.set_detail(s);
    }
    d.show(Some(parent));
}

/// Ask a yes/no question; on_ok runs when the user agrees.
pub fn confirm<F: FnOnce() + 'static>(
    parent: &gtk::Window,
    text: &str,
    ok_label: &str,
    secondary: Option<&str>,
    on_ok: F,
) {
    let d = gtk::AlertDialog::builder()
        .message(text)
        .modal(true)
        .buttons(["_Cancel", ok_label])
        .cancel_button(0)
        .default_button(1)
        .build();
    if let Some(s) = secondary.filter(|s| !s.is_empty()) {
        d.set_detail(s);
    }
    d.choose(Some(parent), gtk::gio::Cancellable::NONE, move |res| {
        if res == Ok(1) {
            on_ok();
        }
    });
}

/// Ask for a line of text. select_stem selects only the name, not the extension.
pub fn ask_text<F: FnOnce(String) + 'static>(
    parent: &gtk::Window,
    title: &str,
    prompt: &str,
    default: &str,
    select_stem: bool,
    on_ok: F,
) {
    let d = Dialog::new(Some(parent), title);
    let label = gtk::Label::new(Some(prompt));
    label.set_xalign(0.0);
    let entry = gtk::Entry::builder().text(default).width_chars(60).activates_default(true).build();
    d.content.append(&label);
    d.content.append(&entry);
    let cancel = d.add_button("_Cancel", false);
    let ok = d.add_button("_OK", true);
    let w = d.window.clone();
    cancel.connect_clicked(move |_| w.close());
    let w = d.window.clone();
    let e = entry.clone();
    let cb = RefCell::new(Some(on_ok));
    ok.connect_clicked(move |_| {
        let text = e.text().to_string();
        w.close();
        if let Some(f) = cb.borrow_mut().take() {
            f(text);
        }
    });
    d.present();
    entry.grab_focus();
    let end = if select_stem && !default.is_empty() { split_ext(default, false).0.chars().count() as i32 } else { -1 };
    entry.select_region(0, end);
    let e = entry.clone();
    glib::idle_add_local_once(move || e.select_region(0, end));
}

fn file_info(path: &Path) -> (String, i64) {
    match std::fs::metadata(path) {
        Ok(md) => {
            let m = crate::util::mtime_of(&md);
            (format!("{} bytes    {}", group_digits(md.len()), format_time(m, true)), m)
        }
        Err(_) => ("?".into(), 0),
    }
}

pub const CONFLICT_BUTTONS: [(&str, &str); 8] = [
    ("_Overwrite", "overwrite"),
    ("Overwrite _All", "overwrite_all"),
    ("Overwrite All Ol_der", "older"),
    ("_Cancel", "cancel"),
    ("_Skip", "skip"),
    ("S_kip All", "skip_all"),
    ("Auto-_Rename", "rename"),
    ("Auto-Rename A_ll", "rename_all"),
];

/// Ask what to do when dst already exists; done gets one of the codes above.
pub fn conflict_dialog<F: FnOnce(&'static str) + 'static>(parent: &gtk::Window, src: &Path, dst: &Path, done: F) {
    let d = Dialog::new(Some(parent), "File already exists");
    let head = gtk::Label::new(None);
    head.set_xalign(0.0);
    head.set_markup(&format!(
        "<b>{}</b> already exists in the target folder.",
        glib::markup_escape_text(&base_name(dst))
    ));
    d.content.append(&head);
    let (old_txt, old_m) = file_info(dst);
    let (new_txt, new_m) = file_info(src);
    let grid = gtk::Grid::builder().column_spacing(12).row_spacing(4).build();
    let rows = [
        ("Existing:", format!("{old_txt}{}", if old_m > new_m { "   (newer)" } else { "" })),
        ("Replace with:", format!("{new_txt}{}", if new_m > old_m { "   (newer)" } else { "" })),
    ];
    for (i, (a, b)) in rows.iter().enumerate() {
        let la = gtk::Label::new(Some(a));
        la.set_xalign(0.0);
        let lb = gtk::Label::new(Some(b));
        lb.set_xalign(0.0);
        grid.attach(&la, 0, i as i32, 1, 1);
        grid.attach(&lb, 1, i as i32, 1, 1);
    }
    d.content.append(&grid);
    let bgrid = gtk::Grid::builder().column_spacing(6).row_spacing(6).column_homogeneous(true).build();
    let done = Rc::new(RefCell::new(Some(done)));
    for (i, (label, code)) in CONFLICT_BUTTONS.iter().enumerate() {
        let b = gtk::Button::with_mnemonic(label);
        let w = d.window.clone();
        let done = done.clone();
        let code: &'static str = code;
        b.connect_clicked(move |_| {
            if let Some(f) = done.borrow_mut().take() {
                f(code);
            }
            w.close();
        });
        bgrid.attach(&b, (i % 4) as i32, (i / 4) as i32, 1, 1);
    }
    d.content.append(&bgrid);
    // closing the window any other way cancels
    d.window.connect_close_request(move |_| {
        if let Some(f) = done.borrow_mut().take() {
            f("cancel");
        }
        glib::Propagation::Proceed
    });
    d.present();
}

pub fn note_label(text: &str) -> gtk::Label {
    dim(text)
}
