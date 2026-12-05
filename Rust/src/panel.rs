// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! One file panel: drive bar, path bar, file list and status line.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AO};
use std::time::Instant;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::popmenu::{Icon, PopMenu};
use crate::remote;
use crate::util::{
    base_name, disk_space, disp, filemode, format_time, group_digits, home, human_size, icon_folder, icon_for_file,
    icon_up, mount_point_of, natural_cmp, split_ext, tree_size,
};
use crate::window::Win;

pub const LONG_PRESS_MS: u128 = 800; // "right button selects" mode: hold this long for the context menu
pub const COLUMNS: [(&str, &str, i32); 5] =
    [("name", "Name", 220), ("ext", "Ext", 60), ("size", "Size", 105), ("date", "Date", 128), ("attr", "Attr", 92)];

#[derive(Clone, Debug)]
pub struct Item {
    pub name: OsString,
    pub disp: String,
    pub is_dir: bool,
    #[allow(dead_code)] // kept for a future "symlink" marker in the list
    pub is_link: bool,
    pub size: u64,
    pub mtime: i64,
    pub mode: u32,
}

/// One row of the list model.
pub struct Row {
    /// Index into Panel.items, or -1 for "..".
    idx: i64,
    name: String,
    ext: String,
    size: String,
    date: String,
    attr: String,
    icon: gio::Icon,
    marked: bool,
    cells: Vec<glib::WeakRef<gtk::Widget>>,
    size_label: Option<glib::WeakRef<gtk::Label>>,
    name_box: Option<glib::WeakRef<gtk::Box>>,
}

struct CellTag {
    cell: glib::WeakRef<gtk::ColumnViewCell>,
    col: &'static str,
}

struct RDrag {
    state: Option<bool>,
    last: Option<u32>,
    start: Instant,
    moved: bool,
}

struct Renaming {
    item: Item,
    entry: gtk::Entry,
    label: gtk::Label,
}

#[derive(Default)]
pub struct State {
    pub path: PathBuf,
    pub items: Vec<Item>,
    row_of: HashMap<OsString, u32>,
    pub marked: HashSet<OsString>,
    dir_sizes: HashMap<OsString, u64>,
    pub history: Vec<PathBuf>,
    pub hist_idx: usize,
    pub sort_key: String,
    pub sort_rev: bool,
    monitor: Option<gio::FileMonitor>,
    reload_pending: bool,
    pub qs_active: bool,
    qs_text: String,
    rdrag: Option<RDrag>,
    rename_timer: Option<glib::SourceId>,
    rename_row: Option<u32>,
    is_active: bool,
}

pub struct Panel {
    win: Weak<Win>,
    pub side: Cell<usize>,
    pub root: gtk::Box,
    pub tab_widget: gtk::Box,
    tab_label: gtk::Label,
    drive_btn: gtk::Button,
    drive_label: gtk::Label,
    free_label: gtk::Label,
    pub path_entry: gtk::Entry,
    pub view: gtk::ColumnView,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    scroller: gtk::ScrolledWindow,
    columns: Vec<(&'static str, gtk::ColumnViewColumn)>,
    qs_box: gtk::Box,
    qs_label: gtk::Label,
    pub status: gtk::Label,
    pub st: RefCell<State>,
    renaming: RefCell<Option<Renaming>>,
    syncing_sort: Cell<bool>,
    size_job: Arc<AtomicU64>,
    sizes_tx: async_channel::Sender<SizeMsg>,
}

enum SizeMsg {
    Size(PathBuf, OsString, u64),
    Done(PathBuf, u64),
}

fn row_obj(o: &glib::Object) -> &glib::BoxedAnyObject {
    o.downcast_ref::<glib::BoxedAnyObject>().expect("row object")
}

impl Panel {
    pub fn new(win: &Rc<Win>, side: usize, path: &str, sort_key: &str, sort_rev: bool) -> Rc<Panel> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 2);

        // --- header: drive button + free space
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let drive_btn = gtk::Button::builder().has_frame(false).focus_on_click(false).build();
        drive_btn.set_tooltip_text(Some("Drives and mounts (Alt+F1 / Alt+F2)"));
        let bb = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bb.append(&gtk::Image::from_icon_name("drive-harddisk"));
        let drive_label = gtk::Label::new(None);
        bb.append(&drive_label);
        bb.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
        drive_btn.set_child(Some(&bb));
        header.append(&drive_btn);
        let free_label = gtk::Label::new(None);
        free_label.set_xalign(0.0);
        free_label.set_hexpand(true);
        free_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        free_label.add_css_class("dim-label");
        header.append(&free_label);
        root.append(&header);

        let path_entry = gtk::Entry::new();
        path_entry.add_css_class("lc-path");
        path_entry.set_tooltip_text(Some("Double-click for the folder menu (parents, history, hotlist)"));
        root.append(&path_entry);

        // --- file list
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::new(Some(store.clone()));
        selection.set_autoselect(true);
        selection.set_can_unselect(false);
        let view = gtk::ColumnView::new(Some(selection.clone()));
        view.add_css_class("lc-list");
        view.set_reorderable(false);
        view.set_tab_behavior(gtk::ListTabBehavior::Item);

        let scroller = gtk::ScrolledWindow::builder().child(&view).vexpand(true).build();
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&scroller));
        let qs_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        qs_box.set_halign(gtk::Align::Start);
        qs_box.set_valign(gtk::Align::End);
        {
            let m = 8;
            qs_box.set_margin_start(m);
            qs_box.set_margin_bottom(m);
        }
        qs_box.add_css_class("lc-quicksearch");
        qs_box.append(&gtk::Image::from_icon_name("edit-find-symbolic"));
        let qs_label = gtk::Label::new(None);
        qs_box.append(&qs_label);
        qs_box.set_visible(false);
        overlay.add_overlay(&qs_box);
        root.append(&overlay);

        let status = gtk::Label::new(None);
        status.set_xalign(0.0);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        status.add_css_class("lc-status");
        root.append(&status);

        // Tab label: middle click closes the tab
        let tab_widget = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let tab_label = gtk::Label::new(None);
        tab_widget.append(&tab_label);

        let (sizes_tx, sizes_rx) = async_channel::unbounded::<SizeMsg>();
        let sort_key = if ["name", "ext", "size", "date", "attr"].contains(&sort_key) { sort_key } else { "name" };

        let panel = Rc::new_cyclic(|weak: &Weak<Panel>| {
            let mut columns = vec![];
            for (key, title, width) in COLUMNS {
                let factory = Self::make_factory(weak.clone(), key);
                let col = gtk::ColumnViewColumn::new(Some(title), Some(factory));
                col.set_fixed_width(width);
                col.set_resizable(true);
                col.set_expand(key == "name");
                col.set_sorter(Some(&gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal)));
                view.append_column(&col);
                columns.push((key, col));
            }
            Panel {
                win: Rc::downgrade(win),
                side: Cell::new(side),
                root,
                tab_widget,
                tab_label,
                drive_btn,
                drive_label,
                free_label,
                path_entry,
                view,
                store,
                selection,
                scroller,
                columns,
                qs_box,
                qs_label,
                status,
                st: RefCell::new(State { sort_key: sort_key.to_string(), sort_rev, ..Default::default() }),
                renaming: RefCell::new(None),
                syncing_sort: Cell::new(false),
                size_job: Arc::new(AtomicU64::new(0)),
                sizes_tx,
            }
        });
        panel.connect_signals();
        let weak = Rc::downgrade(&panel);
        glib::spawn_future_local(async move {
            while let Ok(msg) = sizes_rx.recv().await {
                let Some(p) = weak.upgrade() else { break };
                match msg {
                    SizeMsg::Size(path, name, size) => p.set_dir_size(&path, &name, size),
                    SizeMsg::Done(path, job) => p.sizes_done(&path, job),
                }
            }
        });
        panel.update_sort_indicators();
        for p in [path.to_string(), crate::util::home_str(), "/".to_string()] {
            if !p.is_empty() && panel.chdir_opts(&p, None, true, true, false) {
                break;
            }
        }
        panel
    }

    fn win(&self) -> Rc<Win> {
        self.win.upgrade().expect("window")
    }

    fn parent_window(&self) -> gtk::Window {
        self.win().window.clone().upcast()
    }

    // ------------------------------------------------------------ list cells

    fn make_factory(panel: Weak<Panel>, key: &'static str) -> gtk::SignalListItemFactory {
        let f = gtk::SignalListItemFactory::new();
        f.connect_setup(move |_, obj| {
            let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
            let w: gtk::Widget = if key == "name" {
                let b = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                b.append(&gtk::Image::new());
                let l = gtk::Label::new(None);
                l.set_xalign(0.0);
                l.set_hexpand(true);
                l.set_ellipsize(gtk::pango::EllipsizeMode::End);
                b.append(&l);
                b.upcast()
            } else {
                let l = gtk::Label::new(None);
                l.set_xalign(if key == "size" { 1.0 } else { 0.0 });
                l.set_ellipsize(gtk::pango::EllipsizeMode::End);
                l.upcast()
            };
            w.add_css_class("lc-cell");
            unsafe { w.set_data("lc-cell", CellTag { cell: cell.downgrade(), col: key }) };
            cell.set_child(Some(&w));
        });
        f.connect_bind(move |_, obj| {
            let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
            let (Some(item), Some(w)) = (cell.item(), cell.child()) else { return };
            let ro = row_obj(&item);
            let mut r = ro.borrow_mut::<Row>();
            let text = match key {
                "name" => r.name.clone(),
                "ext" => r.ext.clone(),
                "size" => r.size.clone(),
                "date" => r.date.clone(),
                _ => r.attr.clone(),
            };
            if key == "name" {
                let b = w.downcast_ref::<gtk::Box>().unwrap();
                let img = b.first_child().and_downcast::<gtk::Image>().unwrap();
                img.set_from_gicon(&r.icon);
                let l = img.next_sibling().and_downcast::<gtk::Label>().unwrap();
                l.set_text(&text);
                r.name_box = Some(b.downgrade());
            } else {
                let l = w.downcast_ref::<gtk::Label>().unwrap();
                l.set_text(&text);
                if key == "size" {
                    r.size_label = Some(l.downgrade());
                }
            }
            if r.marked {
                w.add_css_class("lc-marked");
            } else {
                w.remove_css_class("lc-marked");
            }
            r.cells.push(w.downgrade());
        });
        let p2 = panel.clone();
        f.connect_unbind(move |_, obj| {
            let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
            let (Some(item), Some(w)) = (cell.item(), cell.child()) else { return };
            let ro = row_obj(&item);
            let mut r = ro.borrow_mut::<Row>();
            r.cells.retain(|c| c.upgrade().is_some_and(|c| c != w));
            if key == "size" {
                r.size_label = None;
            }
            if key == "name" {
                r.name_box = None;
            }
            let _ = &p2;
        });
        f
    }

    /// The row and column under a point of the list (view coordinates).
    fn pick(&self, x: f64, y: f64) -> Option<(u32, &'static str)> {
        let mut w = self.view.pick(x, y, gtk::PickFlags::DEFAULT)?;
        loop {
            if let Some(tag) = unsafe { w.data::<CellTag>("lc-cell") } {
                let tag = unsafe { tag.as_ref() };
                let cell = tag.cell.upgrade()?;
                let pos = cell.position();
                return (pos != gtk::INVALID_LIST_POSITION).then_some((pos, tag.col));
            }
            if w == *self.view.upcast_ref::<gtk::Widget>() {
                return None;
            }
            w = w.parent()?;
        }
    }

    // ------------------------------------------------------------ signals

    fn connect_signals(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.drive_btn.connect_clicked(move |_| {
            if let Some(p) = w.upgrade() {
                p.show_drive_menu();
            }
        });

        let w = Rc::downgrade(self);
        self.path_entry.connect_activate(move |_| {
            if let Some(p) = w.upgrade() {
                p.on_path_activate();
            }
        });
        let keys = gtk::EventControllerKey::new();
        let w = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(p) = w.upgrade() {
                    p.path_entry.set_text(&p.shown_path(None));
                    p.view.grab_focus();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.path_entry.add_controller(keys);
        let dbl = gtk::GestureClick::builder().button(1).propagation_phase(gtk::PropagationPhase::Capture).build();
        let w = Rc::downgrade(self);
        dbl.connect_pressed(move |g, n, _, _| {
            if n == 2
                && let Some(p) = w.upgrade()
            {
                g.set_state(gtk::EventSequenceState::Claimed);
                let win = p.win();
                glib::idle_add_local_once(move || {
                    if let Some(p) = win.find_panel(&p) {
                        win.show_dir_menu(&p);
                    }
                });
            }
        });
        self.path_entry.add_controller(dbl);
        for widget in [self.path_entry.upcast_ref::<gtk::Widget>(), self.view.upcast_ref()] {
            let fc = gtk::EventControllerFocus::new();
            let w = Rc::downgrade(self);
            let is_view = widget.is::<gtk::ColumnView>();
            fc.connect_enter(move |_| {
                if let Some(p) = w.upgrade() {
                    p.win().on_panel_focus(&p);
                    if is_view {
                        // keep the keyboard focus row on the cursor row
                        let p2 = p.clone();
                        glib::idle_add_local_once(move || p2.focus_cursor_row());
                    }
                }
            });
            if is_view {
                let w = Rc::downgrade(self);
                fc.connect_leave(move |_| {
                    if let Some(p) = w.upgrade() {
                        p.qs_close();
                        p.cancel_click_rename();
                    }
                });
            }
            widget.add_controller(fc);
        }

        let mid = gtk::GestureClick::builder().button(2).build();
        let w = Rc::downgrade(self);
        mid.connect_pressed(move |_, _, _, _| {
            if let Some(p) = w.upgrade() {
                p.win().close_tab(&p);
            }
        });
        self.tab_widget.add_controller(mid);

        let w = Rc::downgrade(self);
        self.view.connect_activate(move |_, pos| {
            if let Some(p) = w.upgrade() {
                p.activate_row(pos);
            }
        });

        if let Some(sorter) = self.view.sorter() {
            let w = Rc::downgrade(self);
            sorter.connect_changed(move |s, _| {
                let Some(p) = w.upgrade() else { return };
                if p.syncing_sort.get() {
                    return;
                }
                let Some(s) = s.downcast_ref::<gtk::ColumnViewSorter>() else { return };
                let Some(col) = s.primary_sort_column() else { return };
                let Some(key) = p.columns.iter().find(|(_, c)| *c == col).map(|(k, _)| *k) else { return };
                {
                    let mut st = p.st.borrow_mut();
                    st.sort_key = key.to_string();
                    st.sort_rev = s.primary_sort_order() == gtk::SortType::Descending;
                }
                // after GTK has finished handling the header click (it moves the cursor to the top)
                let cur = p.cursor_name();
                let p2 = p.clone();
                glib::idle_add_local_once(move || p2.populate(cur.as_ref(), 0));
            });
        }

        // --- mouse
        let click = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        let w = Rc::downgrade(self);
        click.connect_pressed(move |g, n, x, y| {
            if let Some(p) = w.upgrade()
                && p.on_button_press(g, n, x, y)
            {
                g.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        let w = Rc::downgrade(self);
        click.connect_released(move |g, _, x, y| {
            if let Some(p) = w.upgrade() {
                p.on_button_release(g.current_button(), x, y);
            }
        });
        self.view.add_controller(click);
        let motion = gtk::EventControllerMotion::new();
        motion.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        motion.connect_motion(move |m, x, y| {
            if let Some(p) = w.upgrade() {
                p.on_motion(m.current_event_state(), x, y);
            }
        });
        self.view.add_controller(motion);
    }

    // ------------------------------------------------------------ looks

    pub fn set_active_look(&self, active: bool) {
        if active {
            self.path_entry.add_css_class("lc-active");
            self.view.remove_css_class("lc-inactive");
        } else {
            self.path_entry.remove_css_class("lc-active");
            self.view.add_css_class("lc-inactive");
        }
        self.st.borrow_mut().is_active = active;
    }

    pub fn path(&self) -> PathBuf {
        self.st.borrow().path.clone()
    }

    pub fn tab_title(&self) -> String {
        let path = self.path();
        if path.as_os_str().is_empty() {
            return "?".into();
        }
        if let Some(info) = remote::remote_info(&path)
            && path == info.root
        {
            return info.host;
        }
        let b = base_name(&path);
        if b.is_empty() { "/".into() } else { b }
    }

    /// The folder as the user sees it (remote folders as sftp://user@host/folder).
    pub fn shown_path(&self, path: Option<&Path>) -> String {
        let p = path.map(Path::to_path_buf).unwrap_or_else(|| self.path());
        remote::pretty_path(&disp(&p))
    }

    pub fn remote_root(&self) -> Option<PathBuf> {
        remote::remote_info(&self.path()).map(|i| i.root)
    }

    pub fn full(&self, name: &OsString) -> PathBuf {
        self.path().join(name)
    }

    // ------------------------------------------------------------ navigation

    pub fn chdir(self: &Rc<Self>, path: &str) -> bool {
        self.chdir_opts(path, None, true, false, false)
    }

    pub fn chdir_select(self: &Rc<Self>, path: &str, select: Option<&OsString>) -> bool {
        self.chdir_opts(path, select, true, false, false)
    }

    pub fn chdir_opts(
        self: &Rc<Self>,
        path: &str,
        select: Option<&OsString>,
        add_history: bool,
        quiet: bool,
        keep_scroll: bool,
    ) -> bool {
        if let Some(uri) = remote::normalize_uri(path) {
            // sftp://… / ssh://… : connect first, then come back here with the local path
            if !quiet {
                self.win().connect_uri(&uri, self, select.cloned());
            }
            return false;
        }
        let expanded = remote::expand_user(path);
        let abs = if expanded.starts_with('/') { expanded } else { format!("{}/{}", disp(&self.path()), expanded) };
        let path = PathBuf::from(remote::normpath(&abs));
        if let Some(info) = remote::remote_info(&path)
            && !quiet
            && !info.root.is_dir()
        {
            // a folder on a server that is no longer connected (hotlist, history, saved tab): reconnect
            self.win().connect_uri(&remote::info_uri(&info, None), self, select.cloned());
            return false;
        }
        let same = path == self.path();
        if !same {
            self.qs_close();
        }
        if self.renaming.borrow().is_some() {
            return false; // don't pull the list away from under an inline rename (auto-refresh)
        }
        let Some(items) = self.read_dir(&path, quiet) else { return false };
        let mut prev_row = self.cursor_row();
        let scroll = (same && keep_scroll).then(|| self.scroller.vadjustment().value());
        let select = match select {
            Some(s) => Some(s.clone()),
            None if same => self.cursor_name(),
            None => None,
        };
        {
            let mut st = self.st.borrow_mut();
            if same {
                let names: HashSet<&OsString> = items.iter().map(|i| &i.name).collect();
                st.marked.retain(|n| names.contains(n));
                st.dir_sizes.retain(|n, _| names.contains(n));
            } else {
                st.marked.clear();
                st.dir_sizes.clear();
                prev_row = 0;
            }
            st.path = path.clone();
            if add_history && st.history.get(st.hist_idx) != Some(&path) {
                let keep = if st.history.is_empty() { 0 } else { st.hist_idx + 1 };
                st.history.truncate(keep);
                st.history.push(path.clone());
                st.hist_idx = st.history.len() - 1;
            }
            st.items = items;
        }
        if !same {
            self.size_job.fetch_add(1, AO::SeqCst); // stop any size calculation for the old folder
        }
        self.populate(select.as_ref(), prev_row);
        if let Some(v) = scroll {
            let adj = self.scroller.vadjustment();
            glib::idle_add_local_once(move || adj.set_value(v));
        }
        if !self.path_entry.has_focus() && !self.path_entry_focused() {
            self.path_entry.set_text(&self.shown_path(None));
        }
        if !same {
            self.update_header();
            self.watch();
            self.update_tab();
            self.win().on_panel_path_changed(self);
        }
        true
    }

    fn path_entry_focused(&self) -> bool {
        self.path_entry.root().and_then(|r| r.focus()).is_some_and(|f| f.is_ancestor(&self.path_entry))
    }

    pub fn reload(self: &Rc<Self>) {
        self.reload_select(None);
    }

    pub fn reload_select(self: &Rc<Self>, select: Option<&OsString>) {
        let cur = self.path();
        let mut p = cur.clone();
        if let Some(root) = self.remote_root()
            && !root.is_dir()
        {
            p = home(); // the server was disconnected
        }
        while p != Path::new("/") && !p.is_dir() {
            p = p.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"));
        }
        if p != cur {
            self.chdir_opts(&disp(&p), None, true, true, false);
        } else {
            self.chdir_opts(&disp(&p), select, false, true, true);
            self.update_header();
        }
    }

    pub fn go_up(self: &Rc<Self>) {
        let path = self.path();
        if path == Path::new("/") || Some(&path) == self.remote_root().as_ref() {
            return;
        }
        let name = path.file_name().map(|n| n.to_os_string());
        if let Some(parent) = path.parent() {
            self.chdir_select(&disp(parent), name.as_ref());
        }
    }

    pub fn go_history(self: &Rc<Self>, delta: i64) {
        let (target, i) = {
            let st = self.st.borrow();
            let i = st.hist_idx as i64 + delta;
            if i < 0 || i as usize >= st.history.len() {
                return;
            }
            (st.history[i as usize].clone(), i as usize)
        };
        if self.chdir_opts(&disp(&target), None, false, false, false) {
            self.st.borrow_mut().hist_idx = i;
        }
    }

    pub fn activate_row(self: &Rc<Self>, pos: u32) {
        let Some(idx) = self.row_idx(pos) else { return };
        if idx < 0 {
            self.go_up();
            return;
        }
        let it = self.st.borrow().items[idx as usize].clone();
        let full = self.full(&it.name);
        if it.is_dir {
            self.chdir(&disp(&full));
        } else {
            self.win().open_file(&full);
        }
    }

    fn read_dir(&self, path: &Path, quiet: bool) -> Option<Vec<Item>> {
        let rd = match std::fs::read_dir(path) {
            Ok(rd) => rd,
            Err(e) => {
                if !quiet {
                    crate::dialogs::error(
                        &self.parent_window(),
                        "Cannot open folder",
                        Some(&format!("{}\n{}", self.shown_path(Some(path)), crate::fileops::err_text(&e))),
                    );
                }
                return None;
            }
        };
        let show_hidden = self.win().config.borrow().show_hidden;
        let mut items = vec![];
        for e in rd.flatten() {
            let name = e.file_name();
            let disp_name = name.to_string_lossy().into_owned();
            if !show_hidden && disp_name.starts_with('.') {
                continue;
            }
            let lmd = e.metadata(); // does not follow symlinks
            let is_link = lmd.as_ref().map(|m| m.file_type().is_symlink()).unwrap_or(false);
            let md = if is_link { std::fs::metadata(e.path()).or(lmd) } else { lmd };
            let Ok(md) = md else { continue };
            let mut mode = md.mode();
            let is_dir = md.is_dir();
            if is_link && let Ok(l) = std::fs::symlink_metadata(e.path()) {
                mode = l.mode();
            }
            items.push(Item { name, disp: disp_name, is_dir, is_link, size: md.len(), mtime: md.mtime(), mode });
        }
        Some(items)
    }

    fn on_path_activate(self: &Rc<Self>) {
        let text = remote::expand_user(self.path_entry.text().trim());
        if remote::normalize_uri(&text).is_some() {
            self.path_entry.set_text(&self.shown_path(None));
            self.chdir(&text);
            self.view.grab_focus();
            return;
        }
        let full = if text.starts_with('/') { PathBuf::from(&text) } else { self.path().join(&text) };
        if full.is_dir() {
            self.chdir(&disp(&full));
        } else if std::fs::symlink_metadata(&full).is_ok() {
            let name = full.file_name().map(|n| n.to_os_string());
            if let Some(parent) = full.parent() {
                self.chdir_select(&disp(parent), name.as_ref());
            }
        } else {
            crate::dialogs::error(&self.parent_window(), "Folder not found", Some(&disp(&full)));
            self.path_entry.set_text(&self.shown_path(None));
            return;
        }
        self.path_entry.set_text(&self.shown_path(None));
        self.view.grab_focus();
    }

    // ------------------------------------------------------------ list

    fn sort_items(st: &mut State) {
        let key = st.sort_key.clone();
        let rev = st.sort_rev;
        let sizes = st.dir_sizes.clone();
        let cmp = |a: &Item, b: &Item, for_dirs: bool| -> std::cmp::Ordering {
            let name = natural_cmp(&a.disp, &b.disp);
            let ord = match key.as_str() {
                "ext" if !for_dirs => split_ext(&a.disp, false)
                    .1
                    .to_lowercase()
                    .cmp(&split_ext(&b.disp, false).1.to_lowercase())
                    .then(name),
                "size" => {
                    let sa =
                        if a.is_dir { sizes.get(&a.name).map(|&s| s as i128).unwrap_or(-1) } else { a.size as i128 };
                    let sb =
                        if b.is_dir { sizes.get(&b.name).map(|&s| s as i128).unwrap_or(-1) } else { b.size as i128 };
                    sa.cmp(&sb).then(name)
                }
                "date" => a.mtime.cmp(&b.mtime).then(name),
                "attr" => a.mode.cmp(&b.mode).then(name),
                _ => name,
            };
            if rev { ord.reverse() } else { ord }
        };
        let (mut dirs, mut files): (Vec<Item>, Vec<Item>) =
            std::mem::take(&mut st.items).into_iter().partition(|i| i.is_dir);
        dirs.sort_by(|a, b| cmp(a, b, true));
        files.sort_by(|a, b| cmp(a, b, false));
        dirs.extend(files);
        st.items = dirs;
    }

    fn make_row(st: &State, idx: usize) -> Row {
        let it = &st.items[idx];
        let (stem, ext) = split_ext(&it.disp, it.is_dir);
        let (size, icon) = if it.is_dir {
            (st.dir_sizes.get(&it.name).map(|s| group_digits(*s)).unwrap_or_else(|| "<DIR>".into()), icon_folder())
        } else {
            (group_digits(it.size), icon_for_file(&it.disp))
        };
        Row {
            idx: idx as i64,
            name: stem.to_string(),
            ext: ext.to_string(),
            size,
            date: format_time(it.mtime, false),
            attr: filemode(it.mode),
            icon,
            marked: st.marked.contains(&it.name),
            cells: vec![],
            size_label: None,
            name_box: None,
        }
    }

    fn populate(&self, select: Option<&OsString>, fallback_row: u32) {
        let objs: Vec<glib::BoxedAnyObject> = {
            let mut st = self.st.borrow_mut();
            Self::sort_items(&mut st);
            let has_up =
                st.path != Path::new("/") && Some(&st.path) != remote::remote_info(&st.path).map(|i| i.root).as_ref();
            let mut objs = Vec::with_capacity(st.items.len() + 1);
            st.row_of.clear();
            if has_up {
                objs.push(glib::BoxedAnyObject::new(Row {
                    idx: -1,
                    name: "..".into(),
                    ext: String::new(),
                    size: "<UP>".into(),
                    date: String::new(),
                    attr: String::new(),
                    icon: icon_up(),
                    marked: false,
                    cells: vec![],
                    size_label: None,
                    name_box: None,
                }));
            }
            for i in 0..st.items.len() {
                let name = st.items[i].name.clone();
                st.row_of.insert(name, (i + has_up as usize) as u32);
                objs.push(glib::BoxedAnyObject::new(Self::make_row(&st, i)));
            }
            objs
        };
        // Replacing the rows destroys the focused row widget; keep the keyboard focus in the list.
        let had_focus = self.focus_inside();
        self.store.splice(0, self.store.n_items(), &objs);
        let lost = self.view.root().and_then(|r| r.focus()).is_none_or(|f| f.root().is_none());
        if had_focus || (lost && self.st.borrow().is_active) {
            self.view.grab_focus();
        }
        let n = self.store.n_items();
        if n > 0 {
            let row = select.and_then(|s| self.st.borrow().row_of.get(s).copied()).unwrap_or(fallback_row.min(n - 1));
            self.set_cursor(row);
        }
        self.update_status();
    }

    /// Does the keyboard focus (of this window) sit in the file list?
    pub fn focus_inside(&self) -> bool {
        self.view
            .root()
            .and_then(|r| r.focus())
            .is_some_and(|f| f == *self.view.upcast_ref::<gtk::Widget>() || f.is_ancestor(&self.view))
    }

    /// Put the cursor (selection + keyboard focus row) on a row and scroll it into view.
    pub fn set_cursor(&self, row: u32) {
        let n = self.store.n_items();
        if n == 0 {
            return;
        }
        let row = row.min(n - 1);
        self.selection.set_selected(row);
        let flags = if self.focus_inside() {
            gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT
        } else {
            gtk::ListScrollFlags::SELECT
        };
        self.view.scroll_to(row, None, flags, None);
    }

    fn set_cursor_center(&self, row: u32) {
        self.set_cursor(row);
    }

    /// Where a menu for the cursor row opens (list coordinates): under the start of its name.
    pub fn cursor_point(&self) -> (f64, f64) {
        let name_box = self
            .store
            .item(self.cursor_row())
            .and_then(|o| row_obj(&o).borrow::<Row>().name_box.as_ref().and_then(|b| b.upgrade()));
        if let Some(b) = name_box {
            let p = gtk::graphene::Point::new(24.0, b.height() as f32);
            if let Some(p) = b.compute_point(&self.view, &p) {
                return (p.x() as f64, p.y() as f64);
            }
        }
        (24.0, 40.0) // empty list: near the top
    }

    pub fn focus_cursor_row(&self) {
        let row = self.cursor_row();
        if self.store.n_items() > 0 {
            self.view.scroll_to(row, None, gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT, None);
        }
    }

    pub fn cursor_row(&self) -> u32 {
        let s = self.selection.selected();
        if s == gtk::INVALID_LIST_POSITION { 0 } else { s }
    }

    fn row_idx(&self, pos: u32) -> Option<i64> {
        self.store.item(pos).map(|o| row_obj(&o).borrow::<Row>().idx)
    }

    /// Item under the cursor, or None for ".." / empty list.
    pub fn cursor_item(&self) -> Option<Item> {
        if self.selection.selected() == gtk::INVALID_LIST_POSITION {
            return None;
        }
        let idx = self.row_idx(self.cursor_row())?;
        (idx >= 0).then(|| self.st.borrow().items[idx as usize].clone())
    }

    pub fn cursor_is_parent(&self) -> bool {
        self.row_idx(self.cursor_row()) == Some(-1)
    }

    pub fn cursor_name(&self) -> Option<OsString> {
        self.cursor_item().map(|i| i.name)
    }

    /// Marked items, or the item under the cursor when nothing is marked.
    pub fn selected_names(&self) -> Vec<OsString> {
        let st = self.st.borrow();
        if !st.marked.is_empty() {
            return st.items.iter().filter(|i| st.marked.contains(&i.name)).map(|i| i.name.clone()).collect();
        }
        drop(st);
        self.cursor_name().into_iter().collect()
    }

    pub fn move_cursor(&self, delta: i64) {
        let n = self.store.n_items() as i64;
        if n == 0 {
            return;
        }
        let row = (self.cursor_row() as i64 + delta).clamp(0, n - 1);
        self.set_cursor(row as u32);
    }

    // ------------------------------------------------------------ sorting

    pub fn set_sort(&self, key: &str) {
        {
            let mut st = self.st.borrow_mut();
            if st.sort_key == key {
                st.sort_rev = !st.sort_rev;
            } else {
                st.sort_key = key.to_string();
                st.sort_rev = false;
            }
        }
        self.update_sort_indicators();
        self.populate(self.cursor_name().as_ref(), 0);
    }

    fn update_sort_indicators(&self) {
        let (key, rev) = {
            let st = self.st.borrow();
            (st.sort_key.clone(), st.sort_rev)
        };
        if let Some((_, col)) = self.columns.iter().find(|(k, _)| *k == key) {
            self.syncing_sort.set(true);
            self.view.sort_by_column(Some(col), if rev { gtk::SortType::Descending } else { gtk::SortType::Ascending });
            self.syncing_sort.set(false);
        }
    }

    // ------------------------------------------------------------ marking

    fn set_row_mark(&self, pos: u32, marked: bool) {
        if let Some(o) = self.store.item(pos) {
            let ro = row_obj(&o);
            let mut r = ro.borrow_mut::<Row>();
            r.marked = marked;
            for c in r.cells.iter().filter_map(|c| c.upgrade()) {
                if marked {
                    c.add_css_class("lc-marked");
                } else {
                    c.remove_css_class("lc-marked");
                }
            }
        }
    }

    fn toggle_mark_at(&self, pos: u32) -> Option<bool> {
        let idx = self.row_idx(pos)?;
        if idx < 0 {
            return None;
        }
        let state = {
            let mut st = self.st.borrow_mut();
            let name = st.items[idx as usize].name.clone();
            let state = !st.marked.contains(&name);
            if state {
                st.marked.insert(name);
            } else {
                st.marked.remove(&name);
            }
            state
        };
        self.set_row_mark(pos, state);
        self.update_status();
        Some(state)
    }

    pub fn toggle_cursor(&self, mv: i64, calc_size: bool) {
        if self.store.n_items() == 0 {
            return;
        }
        let state = self.toggle_mark_at(self.cursor_row());
        if calc_size
            && state == Some(true)
            && let Some(it) = self.cursor_item().filter(|i| i.is_dir)
        {
            self.calc_dir_size(&it.name);
        }
        if mv != 0 {
            self.move_cursor(mv);
        }
    }

    fn refresh_marks(&self) {
        for pos in 0..self.store.n_items() {
            let Some(idx) = self.row_idx(pos) else { continue };
            let m = idx >= 0 && {
                let st = self.st.borrow();
                st.marked.contains(&st.items[idx as usize].name)
            };
            let cur = self.store.item(pos).map(|o| row_obj(&o).borrow::<Row>().marked).unwrap_or(false);
            if cur != m {
                self.set_row_mark(pos, m);
            }
        }
        self.update_status();
    }

    pub fn mark_all(&self, state: bool) {
        {
            let mut st = self.st.borrow_mut();
            st.marked = if state { st.items.iter().map(|i| i.name.clone()).collect() } else { HashSet::new() };
        }
        self.refresh_marks();
    }

    pub fn unmark_all(&self) {
        self.mark_all(false);
    }

    /// Num *: every file and folder flips (marked <-> unmarked).
    pub fn invert_marks(&self) {
        {
            let mut st = self.st.borrow_mut();
            let new: HashSet<OsString> =
                st.items.iter().filter(|i| !st.marked.contains(&i.name)).map(|i| i.name.clone()).collect();
            st.marked = new;
        }
        self.refresh_marks();
    }

    pub fn mark_pattern(&self, pattern: &str, state: bool) {
        let pats: Vec<glob::Pattern> = pattern
            .split(|c: char| c == ';' || c.is_whitespace())
            .filter(|p| !p.is_empty())
            .map(|p| if p == "*.*" { "*".to_string() } else { p.to_lowercase() })
            .filter_map(|p| glob::Pattern::new(&p).ok())
            .collect();
        let with_dirs = self.win().config.borrow().mark_group_dirs;
        {
            let mut st = self.st.borrow_mut();
            let names: Vec<OsString> = st
                .items
                .iter()
                .filter(|it| with_dirs || !it.is_dir)
                .filter(|it| {
                    let n = it.disp.to_lowercase();
                    pats.iter().any(|p| p.matches(&n))
                })
                .map(|it| it.name.clone())
                .collect();
            for n in names {
                if state {
                    st.marked.insert(n);
                } else {
                    st.marked.remove(&n);
                }
            }
        }
        self.refresh_marks();
    }

    fn mark_range(&self, a: u32, b: u32) {
        for pos in a.min(b)..=a.max(b) {
            if let Some(idx) = self.row_idx(pos).filter(|i| *i >= 0) {
                let mut st = self.st.borrow_mut();
                let name = st.items[idx as usize].name.clone();
                st.marked.insert(name);
            }
        }
        self.refresh_marks();
    }

    // ------------------------------------------------------------ folder sizes

    pub fn calc_dir_size(&self, name: &OsString) {
        let path = self.path();
        let full = path.join(name);
        let name = name.clone();
        let tx = self.sizes_tx.clone();
        std::thread::spawn(move || {
            let (size, _) = tree_size(&full, None);
            let _ = tx.send_blocking(SizeMsg::Size(path, name, size));
        });
    }

    /// Calculate the size of every folder shown in this panel, one after another.
    pub fn calc_all_dir_sizes(&self) {
        let (names, path) = {
            let st = self.st.borrow();
            (st.items.iter().filter(|i| i.is_dir).map(|i| i.name.clone()).collect::<Vec<_>>(), st.path.clone())
        };
        if names.is_empty() {
            return;
        }
        let job = self.size_job.fetch_add(1, AO::SeqCst) + 1;
        for name in &names {
            let (row, known) = {
                let st = self.st.borrow();
                (st.row_of.get(name).copied(), st.dir_sizes.contains_key(name))
            };
            if let (Some(row), false) = (row, known) {
                self.set_size_text(row, "…");
            }
        }
        let tx = self.sizes_tx.clone();
        let jobs = self.size_job.clone();
        std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            for name in names {
                if jobs.load(AO::SeqCst) != job {
                    cancel.store(true, AO::SeqCst);
                    return;
                }
                let (size, _) = tree_size(&path.join(&name), Some(&cancel));
                let _ = tx.send_blocking(SizeMsg::Size(path.clone(), name, size));
            }
            let _ = tx.send_blocking(SizeMsg::Done(path, job));
        });
    }

    fn sizes_done(&self, path: &Path, job: u64) {
        let sort_by_size = self.st.borrow().sort_key == "size";
        if path == self.path() && job == self.size_job.load(AO::SeqCst) && sort_by_size {
            self.populate(self.cursor_name().as_ref(), self.cursor_row());
        }
    }

    fn set_size_text(&self, row: u32, text: &str) {
        if let Some(o) = self.store.item(row) {
            let ro = row_obj(&o);
            let mut r = ro.borrow_mut::<Row>();
            r.size = text.to_string();
            if let Some(l) = r.size_label.as_ref().and_then(|l| l.upgrade()) {
                l.set_text(text);
            }
        }
    }

    fn set_dir_size(&self, path: &Path, name: &OsString, size: u64) {
        let row = {
            let mut st = self.st.borrow_mut();
            if path != st.path {
                return;
            }
            let Some(row) = st.row_of.get(name).copied() else { return };
            st.dir_sizes.insert(name.clone(), size);
            row
        };
        self.set_size_text(row, &group_digits(size));
        self.update_status();
    }

    // ------------------------------------------------------------ status / header

    pub fn update_status(&self) {
        let st = self.st.borrow();
        let (mut nf, mut nd, mut mf, mut md, mut total, mut marked) = (0, 0, 0, 0, 0u64, 0u64);
        for i in &st.items {
            let m = st.marked.contains(&i.name);
            if i.is_dir {
                nd += 1;
                if m {
                    md += 1;
                    marked += st.dir_sizes.get(&i.name).copied().unwrap_or(0);
                }
            } else {
                nf += 1;
                total += i.size;
                if m {
                    mf += 1;
                    marked += i.size;
                }
            }
        }
        self.status.set_text(&format!(
            "{} / {} in {mf} / {nf} files, {md} / {nd} folders",
            human_size(marked),
            human_size(total)
        ));
    }

    fn update_header(&self) {
        let path = self.path();
        let mp = mount_point_of(&path);
        let mut name = mp.clone();
        if let Ok(m) = gio::File::for_path(&path).find_enclosing_mount(gio::Cancellable::NONE) {
            name = m.name().to_string();
        }
        self.drive_label.set_text(if mp != "/" { &name } else { "/" });
        match disk_space(&path) {
            Some((free, total)) => {
                self.free_label.set_text(&format!("{} free of {}", human_size(free), human_size(total)))
            }
            None => self.free_label.set_text(""),
        }
    }

    pub fn update_tab(&self) {
        self.tab_label.set_text(&self.tab_title());
        self.tab_widget.set_tooltip_text(Some(&format!("{}\nMiddle-click to close", self.shown_path(None))));
    }

    // ------------------------------------------------------------ watching

    fn watch(self: &Rc<Self>) {
        self.stop_watching();
        let path = self.path();
        if let Ok(m) =
            gio::File::for_path(&path).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            let w = Rc::downgrade(self);
            m.connect_changed(move |_, _, _, _| {
                let Some(p) = w.upgrade() else { return };
                if p.st.borrow().reload_pending {
                    return;
                }
                p.st.borrow_mut().reload_pending = true;
                let w = Rc::downgrade(&p);
                glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || {
                    if let Some(p) = w.upgrade() {
                        p.st.borrow_mut().reload_pending = false;
                        p.reload();
                    }
                });
            });
            self.st.borrow_mut().monitor = Some(m);
        }
    }

    pub fn stop_watching(&self) {
        if let Some(m) = self.st.borrow_mut().monitor.take() {
            m.cancel();
        }
    }

    // ------------------------------------------------------------ mouse

    fn on_button_press(self: &Rc<Self>, g: &gtk::GestureClick, n: i32, x: f64, y: f64) -> bool {
        let button = g.current_button();
        if n >= 2 {
            self.cancel_click_rename(); // a double click opens, it doesn't rename
            return false;
        }
        self.qs_close();
        match button {
            8 => {
                self.go_history(-1);
                return true;
            }
            9 => {
                self.go_history(1);
                return true;
            }
            _ => {}
        }
        let hit = self.pick(x, y);
        let mods = g.current_event_state() & gtk::accelerator_get_default_mod_mask();
        let win = self.win();
        let (right_selects, click_rename) = {
            let c = win.config.borrow();
            (c.right_click_selects, c.click_rename)
        };
        if button == 3 {
            self.view.grab_focus();
            self.cancel_click_rename();
            if !right_selects {
                if let Some((pos, _)) = hit {
                    self.set_cursor(pos);
                }
                self.win().show_context_menu(self, x, y);
                return true;
            }
            // Total Commander style: right button marks; drag to mark more; hold for the context menu.
            self.st.borrow_mut().rdrag = Some(RDrag { state: None, last: None, start: Instant::now(), moved: false });
            if let Some((pos, _)) = hit {
                self.rdrag_apply(pos);
            }
            return true;
        }
        if button == 1 {
            let Some((pos, col)) = hit else { return false };
            if mods.is_empty() && click_rename {
                let focused = self.view.root().and_then(|r| r.focus()).is_some_and(|f| f.is_ancestor(&self.view));
                // A click on the name of the file that already has the cursor (in the focused panel) renames it.
                if focused && self.cursor_row() == pos && col == "name" && self.row_idx(pos).is_some_and(|i| i >= 0) {
                    self.schedule_click_rename(pos);
                } else {
                    self.cancel_click_rename();
                }
            }
            if mods == gdk::ModifierType::CONTROL_MASK {
                self.view.grab_focus();
                self.toggle_mark_at(pos);
                self.set_cursor(pos);
                return true;
            }
            if mods == gdk::ModifierType::SHIFT_MASK {
                self.view.grab_focus();
                self.mark_range(self.cursor_row(), pos);
                self.set_cursor(pos);
                return true;
            }
        }
        false
    }

    // ------------------------------------------------------------ right-button selecting

    /// Mark/unmark every row from the last one touched up to row. The first row decides
    /// whether this drag marks or unmarks (like Total Commander).
    fn rdrag_apply(&self, row: u32) {
        let (last, mut state) = {
            let st = self.st.borrow();
            let Some(d) = st.rdrag.as_ref() else { return };
            (d.last, d.state)
        };
        let rows: Vec<u32> = match last {
            None => vec![row],
            Some(l) => (l.min(row)..=l.max(row)).collect(),
        };
        for r in rows {
            if Some(r) == last {
                continue;
            }
            let Some(idx) = self.row_idx(r).filter(|i| *i >= 0) else { continue };
            let s = {
                let mut st = self.st.borrow_mut();
                let name = st.items[idx as usize].name.clone();
                let s = *state.get_or_insert(!st.marked.contains(&name));
                if s {
                    st.marked.insert(name);
                } else {
                    st.marked.remove(&name);
                }
                s
            };
            self.set_row_mark(r, s);
        }
        if let Some(d) = self.st.borrow_mut().rdrag.as_mut() {
            d.last = Some(row);
            d.state = state;
        }
        self.set_cursor(row);
        self.update_status();
    }

    fn on_motion(&self, state: gdk::ModifierType, x: f64, y: f64) {
        let last = {
            let st = self.st.borrow();
            match st.rdrag.as_ref() {
                None => return,
                Some(d) => d.last,
            }
        };
        if !state.contains(gdk::ModifierType::BUTTON3_MASK) {
            self.st.borrow_mut().rdrag = None;
            return;
        }
        let n = self.store.n_items();
        let header_h = self.view.first_child().map(|h| h.height()).unwrap_or(0) as f64;
        let row = match self.pick(x, y) {
            Some((pos, _)) => pos,
            None => match last {
                Some(l) if y < header_h => l.saturating_sub(1), // dragged above the list: scroll up
                Some(l) if y >= self.view.height() as f64 => (l + 1).min(n.saturating_sub(1)), // below: scroll down
                _ => return,
            },
        };
        if Some(row) != last {
            if let Some(d) = self.st.borrow_mut().rdrag.as_mut() {
                d.moved = true;
            }
            self.rdrag_apply(row);
        }
    }

    fn on_button_release(self: &Rc<Self>, button: u32, x: f64, y: f64) {
        if button != 3 {
            return;
        }
        let Some(d) = self.st.borrow_mut().rdrag.take() else { return };
        if !d.moved && d.start.elapsed().as_millis() >= LONG_PRESS_MS {
            // Long right click: keep the clicked item marked so the menu acts on it, then show the menu.
            if let Some(last) = d.last
                && let Some(idx) = self.row_idx(last).filter(|i| *i >= 0)
            {
                {
                    let mut st = self.st.borrow_mut();
                    let name = st.items[idx as usize].name.clone();
                    st.marked.insert(name);
                }
                self.set_row_mark(last, true);
                self.update_status();
            }
            self.win().show_context_menu(self, x, y);
        }
    }

    // ------------------------------------------------------------ quick search

    fn qs_match(name: &str, text: &str) -> bool {
        let (name, text) = (name.to_lowercase(), text.to_lowercase());
        if text.contains(['*', '?']) {
            return glob::Pattern::new(&format!("{text}*")).map(|p| p.matches(&name)).unwrap_or(false);
        }
        name.starts_with(&text)
    }

    fn qs_find(&self, text: &str, start: u32, step: i64, skip_current: bool) -> Option<u32> {
        let n = self.store.n_items() as i64;
        let st = self.st.borrow();
        for k in 0..n {
            let r = (start as i64 + (k + skip_current as i64) * step).rem_euclid(n) as u32;
            if let Some(idx) = self.row_idx(r).filter(|i| *i >= 0)
                && Self::qs_match(&st.items[idx as usize].disp, text)
            {
                return Some(r);
            }
        }
        None
    }

    pub fn qs_start(&self, ch: Option<char>) {
        {
            let mut st = self.st.borrow_mut();
            st.qs_active = true;
            st.qs_text.clear();
        }
        self.qs_show();
        if let Some(c) = ch {
            self.qs_type(c);
        }
    }

    fn qs_type(&self, ch: char) {
        let cand = format!("{}{ch}", self.st.borrow().qs_text);
        // like Total Commander: a letter that matches nothing is not accepted
        let Some(row) = self.qs_find(&cand, self.cursor_row(), 1, false) else { return };
        self.st.borrow_mut().qs_text = cand;
        self.set_cursor_center(row);
        self.qs_show();
    }

    fn qs_show(&self) {
        let t = self.st.borrow().qs_text.clone();
        self.qs_label.set_text(if t.is_empty() { " " } else { &t });
        self.qs_box.set_visible(true);
    }

    pub fn qs_close(&self) {
        let active = self.st.borrow().qs_active;
        if active {
            self.st.borrow_mut().qs_active = false;
            self.qs_box.set_visible(false);
        }
    }

    /// Handle a key while quick search is open. false = search closed, process the key normally.
    pub fn qs_key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        use gdk::Key;
        if matches!(
            key,
            Key::Shift_L
                | Key::Shift_R
                | Key::Control_L
                | Key::Control_R
                | Key::Alt_L
                | Key::Alt_R
                | Key::Meta_L
                | Key::Meta_R
                | Key::Super_L
                | Key::Super_R
                | Key::ISO_Level3_Shift
                | Key::Caps_Lock
                | Key::Num_Lock
        ) {
            return true;
        }
        if key == Key::Escape {
            self.qs_close();
            return true;
        }
        if key == Key::BackSpace {
            self.st.borrow_mut().qs_text.pop();
            self.qs_show();
            return true;
        }
        if (key == Key::Up || key == Key::Down) && mods.is_empty() {
            let text = self.st.borrow().qs_text.clone();
            if !text.is_empty() {
                let step = if key == Key::Up { -1 } else { 1 };
                if let Some(row) = self.qs_find(&text, self.cursor_row(), step, true) {
                    self.set_cursor_center(row);
                }
            }
            return true;
        }
        let ctrl_only = mods.contains(gdk::ModifierType::CONTROL_MASK) && !mods.contains(gdk::ModifierType::ALT_MASK);
        if let Some(c) = key.to_unicode().filter(|c| !c.is_control())
            && !ctrl_only
        {
            self.qs_type(c);
            return true;
        }
        self.qs_close();
        false
    }

    // ------------------------------------------------------------ inline rename

    fn schedule_click_rename(self: &Rc<Self>, row: u32) {
        self.cancel_click_rename();
        let delay = gtk::Settings::default().map(|s| s.gtk_double_click_time()).unwrap_or(400) + 150;
        let w = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(std::time::Duration::from_millis(delay as u64), move || {
            if let Some(p) = w.upgrade() {
                p.st.borrow_mut().rename_timer = None;
                let focused = p.view.root().and_then(|r| r.focus()).is_some_and(|f| f.is_ancestor(&p.view));
                if focused && p.cursor_row() == row {
                    p.start_rename();
                }
            }
        });
        let mut st = self.st.borrow_mut();
        st.rename_timer = Some(id);
        st.rename_row = Some(row);
    }

    pub fn cancel_click_rename(&self) {
        if let Some(id) = self.st.borrow_mut().rename_timer.take() {
            id.remove();
        }
    }

    pub fn is_renaming(&self) -> bool {
        self.renaming.borrow().is_some()
    }

    /// Edit the focused file's name in place (F2 / Shift+F6 / slow click).
    pub fn start_rename(self: &Rc<Self>) {
        if self.is_renaming() {
            return;
        }
        let Some(item) = self.cursor_item() else { return };
        self.cancel_click_rename();
        self.qs_close();
        let pos = self.cursor_row();
        self.view.scroll_to(pos, None, gtk::ListScrollFlags::FOCUS, None);
        let Some(o) = self.store.item(pos) else { return };
        let Some(name_box) = row_obj(&o).borrow::<Row>().name_box.as_ref().and_then(|b| b.upgrade()) else { return };
        let Some(label) = name_box.last_child().and_downcast::<gtk::Label>() else { return };
        let entry = gtk::Entry::builder().text(&item.disp).hexpand(true).build();
        entry.add_css_class("lc-rename");
        label.set_visible(false);
        name_box.append(&entry);
        let stem_only = self.win().config.borrow().rename_select_stem && !item.is_dir;
        let end = if stem_only { split_ext(&item.disp, false).0.chars().count() as i32 } else { -1 };
        *self.renaming.borrow_mut() = Some(Renaming { item, entry: entry.clone(), label });
        entry.grab_focus();
        entry.select_region(0, end);
        let e = entry.clone();
        glib::idle_add_local_once(move || e.select_region(0, end));

        let w = Rc::downgrade(self);
        entry.connect_activate(move |_| {
            if let Some(p) = w.upgrade() {
                p.finish_rename(true);
            }
        });
        let keys = gtk::EventControllerKey::new();
        let w = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(p) = w.upgrade() {
                    p.finish_rename(false);
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        entry.add_controller(keys);
        let fc = gtk::EventControllerFocus::new();
        let w = Rc::downgrade(self);
        fc.connect_leave(move |_| {
            if let Some(p) = w.upgrade() {
                // Clicking elsewhere in the window ends the rename; switching to another window doesn't.
                let p2 = p.clone();
                glib::idle_add_local_once(move || {
                    let active = p2.view.root().and_downcast::<gtk::Window>().is_some_and(|w| w.is_active());
                    let still_in_entry = p2.renaming.borrow().as_ref().is_some_and(|r| {
                        r.entry.root().and_then(|root| root.focus()).is_some_and(|f| f.is_ancestor(&r.entry))
                    });
                    if active && !still_in_entry {
                        p2.finish_rename(true);
                    }
                });
            }
        });
        entry.add_controller(fc);
    }

    fn finish_rename(self: &Rc<Self>, commit: bool) {
        let Some(r) = self.renaming.borrow_mut().take() else { return };
        let text = r.entry.text().to_string();
        r.entry.unparent();
        r.label.set_visible(true);
        self.view.grab_focus();
        self.focus_cursor_row();
        if commit {
            self.win().rename_item(self, &r.item, &text);
        }
    }

    // ------------------------------------------------------------ drives

    pub fn show_drive_menu(self: &Rc<Self>) {
        let menu = PopMenu::new();
        let win = self.win();
        let p = Rc::downgrade(self);
        let go = move |path: String| {
            let p = p.clone();
            move || {
                if let Some(p) = p.upgrade() {
                    p.chdir(&path);
                }
            }
        };
        menu.item("/   File System", Icon::Name("drive-harddisk"), None, false, go("/".into()));
        menu.item("~   Home", Icon::Name("user-home"), None, false, go(crate::util::home_str()));
        let vm = gio::VolumeMonitor::get();
        let mounts: Vec<gio::Mount> = vm
            .mounts()
            .into_iter()
            .filter(|m| {
                !m.is_shadowed() && m.root().path().is_some() && m.root().uri_scheme().as_deref() != Some("sftp")
            })
            .collect();
        let volumes: Vec<gio::Volume> =
            vm.volumes().into_iter().filter(|v| v.get_mount().is_none() && v.can_mount()).collect();
        if !mounts.is_empty() || !volumes.is_empty() {
            menu.separator();
        }
        for m in &mounts {
            let root = m.root().path().unwrap();
            menu.item(
                &format!("{}   ({})", m.name(), disp(&root)),
                Icon::GIcon(m.icon()),
                None,
                false,
                go(disp(&root)),
            );
        }
        for v in volumes {
            let w = Rc::downgrade(self);
            let label = format!("Mount “{}”", v.name());
            let icon = v.icon();
            menu.item(&label, Icon::GIcon(icon), None, false, move || {
                if let Some(p) = w.upgrade() {
                    p.mount_volume(&v);
                }
            });
        }

        // --- SSH / SFTP: connected servers, then saved sites
        menu.separator();
        let connected = remote::connected_servers();
        let mut live = HashSet::new();
        for (_, root, info) in &connected {
            live.insert((info.host.clone(), info.user.clone(), info.port));
            menu.item(
                &format!("{}   (connected)", remote::server_label(info)),
                Icon::Name("network-server"),
                None,
                false,
                go(disp(root)),
            );
        }
        let (mut sites, show_cfg) = {
            let c = win.config.borrow();
            (c.sites.clone(), c.show_ssh_config_hosts)
        };
        if show_cfg {
            let cfg_hosts = remote::ssh_config_hosts();
            let extra: Vec<_> = cfg_hosts.into_iter().filter(|s| !sites.iter().any(|x| x.host == s.host)).collect();
            sites.extend(extra);
        }
        for site in sites {
            let key = (site.host.clone(), site.user.clone(), if site.port == 0 { 22 } else { site.port });
            if live.contains(&key) {
                continue;
            }
            let w = Rc::downgrade(self);
            let label = remote::site_label(&site);
            menu.item(&label, Icon::Name("network-workgroup"), None, false, move || {
                if let Some(p) = w.upgrade() {
                    p.win().connect_site(&site, &p);
                }
            });
        }
        for (_, _, info) in connected {
            let wn = Rc::downgrade(&win);
            let label = format!("Disconnect {}", remote::server_label(&info));
            menu.item(&label, Icon::Name("network-offline"), None, false, move || {
                if let Some(win) = wn.upgrade() {
                    win.disconnect_server(&info);
                }
            });
        }
        let w = Rc::downgrade(self);
        menu.item("Connect to Server…   (Ctrl+N)", Icon::Name("network-server"), None, false, move || {
            if let Some(p) = w.upgrade() {
                p.win().act_connect(Some(&p));
            }
        });
        menu.popup_below(&self.drive_btn);
    }

    fn mount_volume(self: &Rc<Self>, volume: &gio::Volume) {
        let op = gtk::MountOperation::new(Some(&self.parent_window()));
        let w = Rc::downgrade(self);
        let v = volume.clone();
        volume.mount(gio::MountMountFlags::NONE, Some(&op), gio::Cancellable::NONE, move |res| {
            let Some(p) = w.upgrade() else { return };
            match res {
                Ok(()) => {
                    if let Some(path) = v.get_mount().and_then(|m| m.root().path()) {
                        p.chdir(&disp(&path));
                    }
                }
                Err(e) => crate::dialogs::error(&p.parent_window(), "Could not mount volume", Some(e.message())),
            }
        });
    }
}
