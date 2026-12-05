// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! Preferences window: Appearance, Behavior, Folder Menu, Hotlist and Connections pages.
//! Appearance changes are previewed live; Cancel restores everything.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::config::{HotEntry, Theme};
use crate::dialogs::{self, Dialog};
use crate::panel::LONG_PRESS_MS;
use crate::util::hotlist_label;
use crate::window::Win;

pub const DEFAULT_MARK_COLOR: &str = "#e01b24";

/// (config key, label, fallback shown in the color button when the theme color is used)
const COLOR_SETTINGS: [(&str, &str, &str); 6] = [
    ("bg", "List background", "#ffffff"),
    ("fg", "List text", "#000000"),
    ("cursor_bg", "Focused file background (filled style)", "#3584e4"),
    ("cursor_fg", "Focused file text (filled style)", "#ffffff"),
    ("cursor_frame", "Focused file frame (frame style)", "#3584e4"),
    ("marked_fg", "Selected (marked) file text", DEFAULT_MARK_COLOR),
];

const CURSOR_STYLES: [(&str, &str); 2] =
    [("filled", "Filled row (theme default)"), ("frame", "Frame only, like Total Commander")];

const QUICK_SEARCH_MODES: [(&str, &str); 4] = [
    ("off", "Off (typing goes to the command line)"),
    ("ctrl_alt", "Ctrl+Alt+letters"),
    ("alt", "Alt+letters"),
    ("letters", "Letters only (click the command line to type commands)"),
];

const MENU_SECTIONS: [(&str, &str); 3] = [
    ("menu_show_parents", "Show “Parent folders”"),
    ("menu_show_recent", "Show “Recent folders”"),
    ("menu_show_bookmarks", "Show “Bookmarks (shared with Nemo)”"),
];

/// Built-in color themes: (id, label, colors, cursor style)
fn builtin_themes() -> Vec<(&'static str, &'static str, BTreeMap<String, String>, &'static str)> {
    let standard: BTreeMap<String, String> = [
        ("bg", "rgb(0,0,128)"),
        ("fg", "rgb(255,255,255)"),
        ("marked_fg", "rgb(0,255,0)"),
        ("cursor_frame", "rgb(0,255,0)"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    vec![
        ("gtk", "System (follow the GTK theme)", BTreeMap::new(), "filled"),
        ("standard", "Standard (classic Total Commander blue)", standard, "frame"),
    ]
}

/// CSS for the file lists from the colors.
pub fn build_css(colors: &BTreeMap<String, String>, cursor_style: &str) -> String {
    let c: BTreeMap<&str, &str> =
        colors.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut css = vec![];
    let mark = c.get("marked_fg").copied().unwrap_or(DEFAULT_MARK_COLOR);
    let mut rule = vec![];
    if let Some(bg) = c.get("bg") {
        rule.push(format!("background-color: {bg};"));
    }
    if let Some(fg) = c.get("fg") {
        rule.push(format!("color: {fg};"));
    }
    if !rule.is_empty() {
        css.push(format!("columnview.lc-list, columnview.lc-list > listview {{ {} }}", rule.join(" ")));
    }
    let row = "columnview.lc-list > listview > row";
    if let Some(fg) = c.get("fg") {
        // the theme colors row labels itself (e.g. under the mouse pointer)
        css.push(format!("{row} label, {row}:hover label {{ color: {fg}; }}"));
    }
    // GTK's own focus ring would draw a second frame
    css.push(format!("{row}:focus-visible {{ outline: none; }}"));
    let sel = format!("{row}:selected, {row}:selected:focus-visible");
    if cursor_style == "frame" {
        // Paint the cursor row like a normal row, with a frame around it (dashed in the inactive panel).
        let bg = c.get("bg").copied().unwrap_or("transparent");
        let fg = c.get("fg").copied().unwrap_or("@theme_text_color");
        let frame = c.get("cursor_frame").copied().unwrap_or("@theme_selected_bg_color");
        css.push(format!(
            "{sel} {{ background-color: {bg}; background-image: none; color: {fg}; \
             outline: 2px solid {frame}; outline-offset: -2px; }}"
        ));
        // the theme colors the labels of a selected row itself
        css.push(format!("{row}:selected label {{ color: {fg}; }}"));
        css.push("columnview.lc-list.lc-inactive > listview > row:selected { outline-style: dashed; outline-width: 1px; outline-offset: -1px; }".to_string());
    } else {
        let mut rule = vec![];
        if let Some(bg) = c.get("cursor_bg") {
            rule.push(format!("background-color: {bg}; background-image: none;"));
        }
        if let Some(fg) = c.get("cursor_fg") {
            rule.push(format!("color: {fg};"));
            css.push(format!("{row}:selected label {{ color: {fg}; }}"));
        }
        if !rule.is_empty() {
            css.push(format!("{sel} {{ {} }}", rule.join(" ")));
        }
    }
    // marked files, also on the cursor row (more specific than the rules above)
    css.push(format!(
        "{row} > cell > .lc-marked, {row} > cell > .lc-marked label, \
         {row}:selected > cell > .lc-marked, {row}:selected > cell > .lc-marked label \
         {{ color: {mark}; font-weight: bold; }}"
    ));
    css.join("\n")
}

fn rgba(text: &str) -> gdk::RGBA {
    gdk::RGBA::parse(text).unwrap_or(gdk::RGBA::BLACK)
}

fn norm(colors: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    colors.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.clone(), rgba(v).to_string())).collect()
}

fn page(title: &str) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    {
        let m = 16;
        b.set_margin_top(m);
        b.set_margin_bottom(m);
        b.set_margin_start(m);
        b.set_margin_end(m);
    }
    let head = gtk::Label::new(None);
    head.set_xalign(0.0);
    head.set_markup(&format!("<big><b>{title}</b></big>"));
    b.append(&head);
    b
}

fn bold(text: &str) -> gtk::Label {
    let l = gtk::Label::new(None);
    l.set_xalign(0.0);
    l.set_markup(&format!("<b>{}</b>", glib::markup_escape_text(text)));
    l.set_margin_top(6);
    l
}

struct Choice {
    drop: gtk::DropDown,
    ids: Vec<String>,
}

impl Choice {
    fn new(options: &[(&str, &str)], current: &str) -> Choice {
        let labels: Vec<&str> = options.iter().map(|(_, l)| *l).collect();
        let drop = gtk::DropDown::from_strings(&labels);
        let ids: Vec<String> = options.iter().map(|(i, _)| i.to_string()).collect();
        let c = Choice { drop, ids };
        c.set(current);
        c
    }
    fn set(&self, id: &str) {
        if let Some(i) = self.ids.iter().position(|x| x == id) {
            self.drop.set_selected(i as u32);
        }
    }
    fn get(&self) -> String {
        self.ids.get(self.drop.selected() as usize).cloned().unwrap_or_default()
    }
}

struct Prefs {
    win: Rc<Win>,
    dialog: Dialog,
    orig_colors: BTreeMap<String, String>,
    orig_style: String,
    themes: RefCell<BTreeMap<String, Theme>>,
    loading: Cell<bool>,
    theme_drop: RefCell<Option<Choice>>,
    del_theme_btn: gtk::Button,
    style: Choice,
    rows: Vec<(&'static str, gtk::CheckButton, gtk::ColorDialogButton)>,
    bool_checks: RefCell<Vec<(&'static str, gtk::CheckButton)>>,
    qs: RefCell<Option<Choice>>,
    tray_check: gtk::CheckButton,
    tray_mode: RefCell<Option<Choice>>,
    hot_list: gtk::ListBox,
    hot_rows: RefCell<Vec<(gtk::Entry, gtk::Entry)>>,
    saved: Cell<bool>,
}

pub fn show(win: &Rc<Win>, page_name: Option<&str>) {
    let cfg = win.config.borrow().clone();
    let dialog = Dialog::new(Some(win.parent()), "Preferences");
    dialog.window.set_resizable(true);
    dialog.window.set_default_size(780, 520);

    let style = Choice::new(&CURSOR_STYLES, &cfg.cursor_style);
    let color_dialog = gtk::ColorDialog::new();
    let rows = COLOR_SETTINGS
        .iter()
        .map(|(key, label, fallback)| {
            let current = cfg.colors.get(*key).cloned();
            let check = gtk::CheckButton::with_label(label);
            check.set_active(current.is_some());
            let button = gtk::ColorDialogButton::new(Some(color_dialog.clone()));
            button.set_rgba(&rgba(current.as_deref().unwrap_or(fallback)));
            button.set_sensitive(current.is_some());
            (*key, check, button)
        })
        .collect();

    let p = Rc::new(Prefs {
        win: win.clone(),
        dialog,
        orig_colors: cfg.colors.clone(),
        orig_style: cfg.cursor_style.clone(),
        themes: RefCell::new(cfg.themes.clone()),
        loading: Cell::new(false),
        theme_drop: RefCell::new(None),
        del_theme_btn: gtk::Button::with_mnemonic("_Delete Theme"),
        style,
        rows,
        bool_checks: RefCell::new(vec![]),
        qs: RefCell::new(None),
        tray_check: gtk::CheckButton::with_mnemonic("_Minimize to system tray"),
        tray_mode: RefCell::new(None),
        hot_list: gtk::ListBox::new(),
        hot_rows: RefCell::new(vec![]),
        saved: Cell::new(false),
    });

    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    let sidebar = gtk::StackSidebar::new();
    sidebar.set_stack(&stack);
    sidebar.set_size_request(160, -1);
    let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    body.append(&sidebar);
    body.append(&gtk::Separator::new(gtk::Orientation::Vertical));
    body.append(&stack);
    p.dialog.content.append(&body);

    stack.add_titled(&p.build_appearance(), Some("appearance"), "Appearance");
    let behavior =
        gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&p.build_behavior()).build();
    stack.add_titled(&behavior, Some("behavior"), "Behavior");
    stack.add_titled(&p.build_folder_menu(), Some("folder_menu"), "Folder Menu");
    stack.add_titled(&p.build_hotlist(), Some("hotlist"), "Hotlist");
    stack.add_titled(&p.build_connections(), Some("connections"), "Connections");
    if let Some(name) = page_name {
        stack.set_visible_child_name(name);
    }

    let cancel = p.dialog.add_button("_Cancel", false);
    let save = p.dialog.add_button("_Save", true);
    let w = p.dialog.window.clone();
    cancel.connect_clicked(move |_| w.close());
    let pw = Rc::downgrade(&p);
    save.connect_clicked(move |_| {
        if let Some(p) = pw.upgrade() {
            p.save();
            p.dialog.window.close();
        }
    });
    // closing without Save restores the colors
    let pc = p.clone();
    p.dialog.window.connect_close_request(move |_| {
        if !pc.saved.get() {
            pc.win.apply_appearance(&pc.orig_colors, &pc.orig_style);
        }
        glib::Propagation::Proceed
    });
    p.dialog.present();
}

impl Prefs {
    fn build_appearance(self: &Rc<Self>) -> gtk::Box {
        let bx = page("Appearance");
        let theme_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        theme_box.append(&gtk::Label::new(Some("Theme:")));
        let holder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        theme_box.append(&holder);
        let save_btn = gtk::Button::with_mnemonic("Save as _Theme…");
        theme_box.append(&save_btn);
        theme_box.append(&self.del_theme_btn);
        bx.append(&theme_box);
        self.fill_theme_drop(&holder);
        let pw = Rc::downgrade(self);
        save_btn.connect_clicked(move |_| {
            if let Some(p) = pw.upgrade() {
                p.on_save_theme();
            }
        });
        let pw = Rc::downgrade(self);
        self.del_theme_btn.connect_clicked(move |_| {
            if let Some(p) = pw.upgrade() {
                p.on_delete_theme();
            }
        });

        let style_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        style_box.append(&gtk::Label::new(Some("Focused file style:")));
        style_box.append(&self.style.drop);
        bx.append(&style_box);
        let pw = Rc::downgrade(self);
        self.style.drop.connect_selected_notify(move |_| {
            if let Some(p) = pw.upgrade() {
                p.on_change();
            }
        });

        bx.append(&bold("File list colors"));
        bx.append(&dialogs::note_label("Tick a box to use your own color; untick it to follow the theme."));
        let grid = gtk::Grid::builder().column_spacing(12).row_spacing(6).build();
        for (i, (_, check, button)) in self.rows.iter().enumerate() {
            grid.attach(check, 0, i as i32, 1, 1);
            grid.attach(button, 1, i as i32, 1, 1);
            let pw = Rc::downgrade(self);
            check.connect_toggled(move |_| {
                if let Some(p) = pw.upgrade() {
                    p.on_change();
                }
            });
            let pw = Rc::downgrade(self);
            button.connect_rgba_notify(move |_| {
                if let Some(p) = pw.upgrade() {
                    p.on_change();
                }
            });
        }
        bx.append(&grid);
        let reset = gtk::Button::with_mnemonic("_Reset to theme colors");
        reset.set_halign(gtk::Align::Start);
        reset.set_margin_top(6);
        let pw = Rc::downgrade(self);
        reset.connect_clicked(move |_| {
            if let Some(p) = pw.upgrade() {
                p.loading.set(true);
                for (_, check, _) in &p.rows {
                    check.set_active(false);
                }
                p.loading.set(false);
                p.on_change();
            }
        });
        bx.append(&reset);
        bx
    }

    fn all_themes(&self) -> Vec<(String, String, BTreeMap<String, String>, String)> {
        let mut out: Vec<_> = builtin_themes()
            .into_iter()
            .map(|(id, label, c, s)| (format!("builtin:{id}"), label.to_string(), c, s.to_string()))
            .collect();
        let themes = self.themes.borrow();
        let mut names: Vec<&String> = themes.keys().collect();
        names.sort_by_key(|n| n.to_lowercase());
        for name in names {
            let t = &themes[name];
            out.push((format!("user:{name}"), name.clone(), t.colors.clone(), t.cursor_style.clone()));
        }
        out
    }

    fn matching_theme(&self, colors: &BTreeMap<String, String>, style: &str) -> String {
        let n = norm(colors);
        self.all_themes()
            .into_iter()
            .find(|(_, _, c, s)| norm(c) == n && s == style)
            .map(|(id, ..)| id)
            .unwrap_or_default()
    }

    fn fill_theme_drop(self: &Rc<Self>, holder: &gtk::Box) {
        while let Some(c) = holder.first_child() {
            holder.remove(&c);
        }
        let mut options: Vec<(String, String)> = vec![(String::new(), "— custom —".into())];
        options.extend(self.all_themes().into_iter().map(|(id, label, ..)| (id, label)));
        let opts: Vec<(&str, &str)> = options.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let current = self.matching_theme(&self.collect(), &self.style.get());
        self.loading.set(true);
        let choice = Choice::new(&opts, &current);
        self.loading.set(false);
        holder.append(&choice.drop);
        let pw = Rc::downgrade(self);
        choice.drop.connect_selected_notify(move |_| {
            if let Some(p) = pw.upgrade() {
                p.on_theme_selected();
            }
        });
        *self.theme_drop.borrow_mut() = Some(choice);
        self.update_theme_buttons();
    }

    fn theme_id(&self) -> String {
        self.theme_drop.borrow().as_ref().map(|c| c.get()).unwrap_or_default()
    }

    fn set_theme_id(&self, id: &str) {
        self.loading.set(true);
        if let Some(c) = self.theme_drop.borrow().as_ref() {
            c.set(id);
        }
        self.loading.set(false);
        self.update_theme_buttons();
    }

    fn update_theme_buttons(&self) {
        self.del_theme_btn.set_sensitive(self.theme_id().starts_with("user:"));
    }

    fn on_theme_selected(self: &Rc<Self>) {
        self.update_theme_buttons();
        let tid = self.theme_id();
        if self.loading.get() || tid.is_empty() {
            return;
        }
        let Some((_, _, colors, style)) = self.all_themes().into_iter().find(|(id, ..)| *id == tid) else { return };
        self.loading.set(true);
        self.style.set(&style);
        for (key, check, button) in &self.rows {
            let value = colors.get(*key);
            check.set_active(value.is_some());
            if let Some(v) = value {
                button.set_rgba(&rgba(v));
            }
        }
        self.loading.set(false);
        self.on_change();
    }

    fn on_save_theme(self: &Rc<Self>) {
        let tid = self.theme_id();
        let default = tid.strip_prefix("user:").unwrap_or("").to_string();
        let pw = Rc::downgrade(self);
        dialogs::ask_text(&self.dialog.window, "Save Theme", "Theme name:", &default, false, move |name| {
            let Some(p) = pw.upgrade() else { return };
            let name = name.trim().to_string();
            if name.is_empty() {
                return;
            }
            p.themes.borrow_mut().insert(name.clone(), Theme { colors: p.collect(), cursor_style: p.style.get() });
            p.refill_theme_drop();
            p.set_theme_id(&format!("user:{name}"));
        });
    }

    fn refill_theme_drop(self: &Rc<Self>) {
        let holder = self.theme_drop.borrow().as_ref().and_then(|c| c.drop.parent()).and_downcast::<gtk::Box>();
        if let Some(h) = holder {
            self.fill_theme_drop(&h);
        }
    }

    fn on_delete_theme(self: &Rc<Self>) {
        let tid = self.theme_id();
        if let Some(name) = tid.strip_prefix("user:") {
            self.themes.borrow_mut().remove(name);
            self.refill_theme_drop();
        }
    }

    fn collect(&self) -> BTreeMap<String, String> {
        let mut colors = BTreeMap::new();
        for (key, check, button) in &self.rows {
            button.set_sensitive(check.is_active());
            if check.is_active() {
                colors.insert(key.to_string(), button.rgba().to_string());
            }
        }
        colors
    }

    fn on_change(&self) {
        if self.loading.get() {
            return;
        }
        let (colors, style) = (self.collect(), self.style.get());
        self.win.apply_appearance(&colors, &style);
        if self.theme_drop.borrow().is_some() {
            let id = self.matching_theme(&colors, &style);
            self.set_theme_id(&id);
        }
    }

    fn check(&self, bx: &gtk::Box, key: &'static str, label: &str, note: Option<&str>, indent: i32) {
        let c = gtk::CheckButton::with_mnemonic(label);
        c.set_active(self.win.config.borrow().get_bool(key));
        c.set_margin_start(indent);
        bx.append(&c);
        if let Some(n) = note {
            let l = dialogs::note_label(n);
            l.set_margin_start(indent + 28);
            bx.append(&l);
        }
        self.bool_checks.borrow_mut().push((key, c));
    }

    fn build_behavior(self: &Rc<Self>) -> gtk::Box {
        let cfg = self.win.config.borrow().clone();
        let bx = page("Behavior");
        bx.append(&bold("Mouse"));
        self.check(
            &bx,
            "right_click_selects",
            "_Right mouse button selects files (like Norton / Total Commander)",
            Some(&format!(
                "Right-click marks a file; drag with the right button held to mark several. Hold the right button \
                 about {} s for the context menu.",
                LONG_PRESS_MS as f64 / 1000.0
            )),
            12,
        );
        self.check(
            &bx,
            "click_rename",
            "Rename by _clicking the name of the focused file",
            Some("Click once on a file to put the cursor on it, click its name again to rename it in place. F2 and Shift+F6 rename too."),
            12,
        );
        bx.append(&bold("Renaming"));
        self.check(&bx, "rename_select_stem", "_Select only the file name when renaming (not the extension)", None, 12);
        bx.append(&bold("Selection"));
        self.check(
            &bx,
            "mark_group_dirs",
            "Num + and Num − also select / unselect _folders",
            Some("Num * always inverts the selection of both files and folders."),
            12,
        );

        bx.append(&bold("Quick search"));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_margin_start(12);
        row.append(&gtk::Label::new(Some("Jump to a file by typing its name:")));
        let qs = Choice::new(&QUICK_SEARCH_MODES, &cfg.quick_search);
        row.append(&qs.drop);
        bx.append(&row);
        *self.qs.borrow_mut() = Some(qs);
        let n = dialogs::note_label(
            "Ctrl+F also opens quick search. Use ↑/↓ for the previous/next match, Esc to close. Wildcards * and ? \
             work. Note: Cinnamon uses some Ctrl+Alt keys itself (e.g. Ctrl+Alt+T).",
        );
        n.set_margin_start(12);
        bx.append(&n);

        bx.append(&bold("Performance"));
        self.check(
            &bx,
            "gpu_rendering",
            "Use the _graphics card (GPU) to draw the window",
            Some(
                "Off: the window is drawn in software and the graphics drivers aren't loaded, which saves about \
                  100 MB of memory. Takes effect the next time Linux Commander starts.",
            ),
            12,
        );

        bx.append(&bold("System tray"));
        self.tray_check.set_active(cfg.minimize_to_tray);
        self.tray_check.set_margin_start(12);
        bx.append(&self.tray_check);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_margin_start(12);
        row.append(&gtk::Label::new(Some("Show the tray icon:")));
        let mode = Choice::new(
            &[("min", "Only when minimized"), ("always", "Always")],
            if cfg.tray_always { "always" } else { "min" },
        );
        mode.drop.set_sensitive(cfg.minimize_to_tray);
        let d = mode.drop.clone();
        self.tray_check.connect_toggled(move |c| d.set_sensitive(c.is_active()));
        row.append(&mode.drop);
        bx.append(&row);
        *self.tray_mode.borrow_mut() = Some(mode);
        let n = dialogs::note_label("Click the tray icon to show or hide the window; right-click it for Quit.");
        n.set_margin_start(12);
        bx.append(&n);
        bx
    }

    fn build_folder_menu(&self) -> gtk::Box {
        let bx = page("Folder Menu");
        bx.append(&dialogs::note_label(
            "The folder menu opens when you double-click a panel's path bar. The hotlist (Ctrl+D) uses the same bookmarks setting.",
        ));
        for (key, label) in MENU_SECTIONS {
            self.check(&bx, key, label, None, 0);
        }
        let n = dialogs::note_label("The hotlist is always shown. A check mark marks the folder the panel is in.");
        n.set_margin_top(6);
        bx.append(&n);
        bx
    }

    fn build_connections(&self) -> gtk::Box {
        let bx = page("Connections");
        bx.append(&dialogs::note_label("SSH / SFTP servers (Net → Connect to Server, Ctrl+N)."));
        self.check(
            &bx,
            "show_ssh_config_hosts",
            "_Show hosts from ~/.ssh/config",
            Some("Lists the hosts from your SSH config in the Connect to Server window and in the “Drives and mounts” menu. Your saved sites are always shown."),
            0,
        );
        self.check(
            &bx,
            "disconnect_on_exit",
            "_Disconnect servers when Linux Commander closes",
            Some("Only servers connected from Linux Commander; connections made in Nemo stay open."),
            0,
        );
        bx
    }

    // ------------------------------------------------------------ hotlist

    fn build_hotlist(self: &Rc<Self>) -> gtk::Box {
        let bx = page("Hotlist");
        bx.append(&dialogs::note_label(
            "Leave the name empty to show the folder's own name. You can also right-click an entry in the hotlist menu to edit it.",
        ));
        let entries = self.win.config.borrow().hotlist.clone();
        for e in entries {
            self.hot_add_row(&e.name, &e.path);
        }
        self.hot_refresh();
        self.hot_list.set_selection_mode(gtk::SelectionMode::Single);
        let sw = gtk::ScrolledWindow::builder().child(&self.hot_list).vexpand(true).has_frame(true).build();
        bx.append(&sw);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let add = gtk::Button::with_mnemonic("_Add Folder…");
        let remove = gtk::Button::with_mnemonic("_Remove");
        let up = gtk::Button::with_mnemonic("Move _Up");
        let down = gtk::Button::with_mnemonic("Move _Down");
        for b in [&add, &remove, &up, &down] {
            buttons.append(b);
        }
        bx.append(&buttons);
        let pw = Rc::downgrade(self);
        add.connect_clicked(move |_| {
            let Some(p) = pw.upgrade() else { return };
            let fd = gtk::FileDialog::builder().title("Add Folder to Hotlist").accept_label("_Add").modal(true).build();
            fd.set_initial_folder(Some(&gtk::gio::File::for_path(p.win.active_panel().path())));
            let pw = Rc::downgrade(&p);
            fd.select_folder(Some(&p.dialog.window), gtk::gio::Cancellable::NONE, move |res| {
                if let (Ok(f), Some(p)) = (res, pw.upgrade())
                    && let Some(path) = f.path()
                {
                    p.hot_add_row("", &path.to_string_lossy());
                    p.hot_refresh();
                }
            });
        });
        let pw = Rc::downgrade(self);
        remove.connect_clicked(move |_| {
            if let Some(p) = pw.upgrade()
                && let Some(i) = p.hot_selected()
            {
                p.hot_rows.borrow_mut().remove(i);
                p.hot_refresh();
            }
        });
        for (b, delta) in [(&up, -1i64), (&down, 1)] {
            let pw = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                let Some(p) = pw.upgrade() else { return };
                let Some(i) = p.hot_selected() else { return };
                let j = i as i64 + delta;
                let n = p.hot_rows.borrow().len() as i64;
                if j < 0 || j >= n {
                    return;
                }
                p.hot_rows.borrow_mut().swap(i, j as usize);
                p.hot_refresh();
                if let Some(row) = p.hot_list.row_at_index(j as i32) {
                    p.hot_list.select_row(Some(&row));
                }
            });
        }
        bx
    }

    fn hot_add_row(&self, name: &str, path: &str) {
        let default = hotlist_label(&HotEntry { name: String::new(), path: path.to_string() });
        let name_e = gtk::Entry::builder().text(name).placeholder_text(&default).width_chars(18).build();
        let path_e = gtk::Entry::builder().text(path).hexpand(true).build();
        let ne = name_e.clone();
        path_e.connect_changed(move |pe| {
            let d = hotlist_label(&HotEntry { name: String::new(), path: pe.text().to_string() });
            ne.set_placeholder_text(Some(&d));
        });
        self.hot_rows.borrow_mut().push((name_e, path_e));
    }

    fn hot_refresh(&self) {
        while let Some(r) = self.hot_list.first_child() {
            if let Some(row) = r.downcast_ref::<gtk::ListBoxRow>()
                && let Some(child) = row.child().and_downcast::<gtk::Box>()
            {
                while let Some(c) = child.first_child() {
                    child.remove(&c);
                }
            }
            self.hot_list.remove(&r);
        }
        for (name, path) in self.hot_rows.borrow().iter() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            {
                let m = 3;
                row.set_margin_top(m);
                row.set_margin_bottom(m);
                row.set_margin_start(m);
                row.set_margin_end(m);
            }
            row.append(name);
            row.append(path);
            self.hot_list.append(&row);
        }
    }

    fn hot_selected(&self) -> Option<usize> {
        self.hot_list.selected_row().map(|r| r.index() as usize)
    }

    // ------------------------------------------------------------ save

    fn save(&self) {
        self.saved.set(true);
        let colors = self.collect();
        let style = self.style.get();
        self.win.apply_appearance(&colors, &style);
        let tray_always = self.tray_mode.borrow().as_ref().map(|c| c.get() == "always").unwrap_or(false);
        {
            let mut cfg = self.win.config.borrow_mut();
            for (key, check) in self.bool_checks.borrow().iter() {
                if let Some(b) = cfg.bool_mut(key) {
                    *b = check.is_active();
                }
            }
            if let Some(qs) = self.qs.borrow().as_ref() {
                cfg.quick_search = qs.get();
            }
            cfg.themes = self.themes.borrow().clone();
            cfg.hotlist = self
                .hot_rows
                .borrow()
                .iter()
                .filter_map(|(n, p)| {
                    let path = p.text().trim().to_string();
                    if path.is_empty() {
                        return None;
                    }
                    let path = crate::remote::storable_path(&path);
                    let name = n.text().trim().to_string();
                    let default = hotlist_label(&HotEntry { name: String::new(), path: path.clone() });
                    Some(HotEntry { name: if name == default { String::new() } else { name }, path })
                })
                .collect();
        }
        self.win.set_tray_enabled(self.tray_check.is_active(), tray_always);
        self.win.save_config();
    }
}
