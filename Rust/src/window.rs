// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! Main window: two tabbed panels, command line, function-key bar.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::config::{Config, HotEntry, Site};
use crate::dialogs::{self, Dialog};
use crate::fileops::{FileOperation, OpKind};
use crate::panel::{Item, Panel};
use crate::popmenu::{Icon, PopMenu};
use crate::remote::{self, RemoteInfo};
use crate::util::{
    disp, home, home_str, hotlist_label, physical_keys_down, read_gtk_bookmarks, shell_quote, spawn, spawn_shell,
    terminal_argv,
};
use crate::{APP_NAME, REPO};

const CSS: &str = "
entry.lc-path { font-weight: bold; }
entry.lc-path.lc-active {
    background-image: none;
    background-color: @theme_selected_bg_color;
    color: @theme_selected_fg_color;
}
.lc-status { padding: 1px 4px; }
.lc-fkeys button { padding: 2px 4px; }
.lc-toolbar { padding: 2px 4px; }
.lc-toolbar button { padding: 2px 6px; }
.lc-quicksearch {
    background-color: @theme_bg_color;
    color: @theme_fg_color;
    border: 1px solid @theme_selected_bg_color;
    border-radius: 4px;
    padding: 3px 8px;
}
columnview.lc-list > listview > row { padding: 0; min-height: 0; }
columnview.lc-list > listview > row > cell { padding: 1px 4px; }
columnview.lc-list entry.lc-rename { min-height: 0; padding-top: 0; padding-bottom: 0; }
popover.lc-popmenu > contents { padding: 4px 0; }
button.lc-menuitem { padding: 3px 12px; border-radius: 0; font-weight: normal; }
label.lc-menu-heading { padding: 4px 12px 2px 12px; font-size: smaller; }
textview.monospace, .monospace { font-family: monospace; }
";

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Global,
    Tree,
}

type ActionFn = Rc<dyn Fn(&Rc<Win>)>;

struct ActionDef {
    id: &'static str,
    label: &'static str,
    accels: Vec<(gdk::Key, gdk::ModifierType)>,
    accel_text: Option<String>,
    scope: Scope,
    f: ActionFn,
}

pub struct Win {
    pub window: gtk::ApplicationWindow,
    pub config: RefCell<Config>,
    active_side: Cell<usize>,
    notebooks: [gtk::Notebook; 2],
    panels: [RefCell<Vec<Rc<Panel>>>; 2],
    cmd_entry: gtk::Entry,
    cmd_label: gtk::Label,
    paned: gtk::Paned,
    hidden_btn: gtk::ToggleButton,
    actions: RefCell<Vec<ActionDef>>,
    ready: Cell<bool>,
    syncing: Cell<bool>,
    cmd_hist_pos: Cell<Option<usize>>,
    last_mask: RefCell<String>,
    held: RefCell<HashSet<gdk::Key>>,
    /// Servers this app connected; disconnected on exit.
    my_servers: RefCell<Vec<RemoteInfo>>,
    closing: Cell<bool>,
    color_css: gtk::CssProvider,
    tray: RefCell<Option<crate::tray::Tray>>,
    restoring: Cell<bool>,
    hidden_to_tray: Cell<bool>,
    /// Whether the window was maximized when it was hidden to the tray (hiding forgets it).
    was_maximized: Cell<bool>,
}

fn parse_accel(a: &str) -> Option<(gdk::Key, gdk::ModifierType)> {
    gtk::accelerator_parse(a)
}

fn accel_label(k: gdk::Key, m: gdk::ModifierType) -> String {
    gtk::accelerator_get_label(k, m).to_string()
}

fn margin(w: &impl IsA<gtk::Widget>, m: i32) {
    let w = w.as_ref();
    w.set_margin_top(m);
    w.set_margin_bottom(m);
    w.set_margin_start(m);
    w.set_margin_end(m);
}

impl Win {
    pub fn new(app: &gtk::Application) -> Rc<Win> {
        let config = Config::load();
        let window = gtk::ApplicationWindow::builder().application(app).title(APP_NAME).build();
        window.set_icon_name(Some("linux-commander"));
        let (w, h) = config.window_size;
        window.set_default_size(w, h);

        let display = gdk::Display::default().expect("display");
        let provider = gtk::CssProvider::new();
        provider.load_from_string(CSS);
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        let color_css = gtk::CssProvider::new();
        color_css.load_from_string(&crate::prefs::build_css(&config.colors, &config.cursor_style));
        gtk::style_context_add_provider_for_display(&display, &color_css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);

        let cmd_label = gtk::Label::new(None);
        cmd_label.set_xalign(1.0);
        cmd_label.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        cmd_label.set_max_width_chars(45);
        let cmd_entry = gtk::Entry::builder()
            .placeholder_text("Command line  (Enter: run · Shift+Enter: run in terminal · cd <dir>: change folder)")
            .hexpand(true)
            .build();
        let hidden_btn = gtk::ToggleButton::new();

        let win = Rc::new(Win {
            window,
            config: RefCell::new(config),
            active_side: Cell::new(0),
            notebooks: [gtk::Notebook::new(), gtk::Notebook::new()],
            panels: [RefCell::new(vec![]), RefCell::new(vec![])],
            cmd_entry,
            cmd_label,
            paned: gtk::Paned::new(gtk::Orientation::Horizontal),
            hidden_btn,
            actions: RefCell::new(vec![]),
            ready: Cell::new(false),
            syncing: Cell::new(false),
            cmd_hist_pos: Cell::new(None),
            last_mask: RefCell::new("*.*".into()),
            held: RefCell::new(HashSet::new()),
            my_servers: RefCell::new(vec![]),
            closing: Cell::new(false),
            color_css,
            tray: RefCell::new(None),
            restoring: Cell::new(false),
            hidden_to_tray: Cell::new(false),
            was_maximized: Cell::new(false),
        });
        win.active_side.set(win.config.borrow().active_side);
        win.define_actions();
        win.build();
        win
    }

    // ================================================================ actions

    fn act(
        &self,
        id: &'static str,
        label: &'static str,
        accels: &[&str],
        scope: Scope,
        f: impl Fn(&Rc<Win>) + 'static,
    ) {
        let parsed: Vec<_> = accels.iter().filter_map(|a| parse_accel(a)).collect();
        let accel_text = accels.first().map(|a| a.to_string());
        self.actions.borrow_mut().push(ActionDef { id, label, accels: parsed, accel_text, scope, f: Rc::new(f) });
    }

    fn define_actions(&self) {
        use Scope::{Global as G, Tree as T};
        let ap = |w: &Rc<Win>| w.active_panel();
        // --- work everywhere (also while typing in the command line)
        self.act("view", "_View", &["F3"], G, |w| w.act_view());
        self.act("edit", "_Edit", &["F4"], G, |w| w.act_edit());
        self.act("newfile", "New _File…", &["<Shift>F4"], G, |w| w.act_newfile());
        self.act("copy", "_Copy…", &["F5"], G, |w| w.copy_move(false));
        self.act("move", "_Move…", &["F6"], G, |w| w.copy_move(true));
        self.act("rename", "_Rename…", &["<Shift>F6", "F2"], G, |w| w.active_panel().start_rename());
        self.act("mkdir", "New F_older…", &["F7"], G, |w| w.act_mkdir());
        self.act("delete", "Move to _Trash", &["F8"], G, |w| w.act_delete(false));
        self.act("delete_perm", "_Delete Permanently", &["<Shift>F8"], G, |w| w.act_delete(true));
        self.act("terminal", "Open _Terminal Here", &["F9"], G, |w| w.act_terminal());
        self.act("quit", "_Quit", &["<Ctrl>q"], G, |w| w.window.close());
        self.act("hidden", "Show _Hidden Files", &["<Ctrl>h"], G, |w| {
            let v = !w.config.borrow().show_hidden;
            w.set_show_hidden(v)
        });
        self.act("refresh", "_Refresh", &["<Ctrl>r"], G, |w| w.refresh_all(true));
        self.act("newtab", "_New Tab", &["<Ctrl>t"], G, |w| w.act_newtab());
        self.act("closetab", "_Close Tab", &["<Ctrl>w"], G, |w| w.close_tab(&w.active_panel()));
        self.act("nexttab", "Ne_xt Tab", &["<Ctrl>Tab"], G, |w| w.cycle_tab(1));
        self.act("prevtab", "Pre_vious Tab", &["<Ctrl><Shift>ISO_Left_Tab"], G, |w| w.cycle_tab(-1));
        self.act("swap", "_Swap Panels", &["<Ctrl>u"], G, |w| w.act_swap());
        self.act("target_eq", "_Target = Source", &["<Alt>equal"], G, |w| {
            let p = disp(&w.active_panel().path());
            w.other_panel().chdir(&p);
        });
        self.act("hotlist", "Directory _Hotlist…", &["<Ctrl>d"], G, |w| w.act_hotlist());
        self.act("drives_left", "Drives (_Left)…", &["<Alt>F1"], G, |w| w.panel_for_side(0).show_drive_menu());
        self.act("drives_right", "Drives (_Right)…", &["<Alt>F2"], G, |w| w.panel_for_side(1).show_drive_menu());
        self.act("sort_name", "Sort by _Name", &["<Ctrl>F3"], G, move |w| ap(w).set_sort("name"));
        self.act("sort_ext", "Sort by _Extension", &["<Ctrl>F4"], G, move |w| ap(w).set_sort("ext"));
        self.act("sort_date", "Sort by _Date", &["<Ctrl>F5"], G, move |w| ap(w).set_sort("date"));
        self.act("sort_size", "Sort by _Size", &["<Ctrl>F6"], G, move |w| ap(w).set_sort("size"));
        self.act("back", "_Back", &["<Alt>Left"], G, move |w| ap(w).go_history(-1));
        self.act("forward", "_Forward", &["<Alt>Right"], G, move |w| ap(w).go_history(1));
        self.act("home", "_Home Folder", &["<Alt>Home"], G, move |w| {
            ap(w).chdir(&home_str());
        });
        self.act("focus_path", "Edit _Path", &["<Ctrl>l"], G, move |w| {
            let p = ap(w);
            p.path_entry.grab_focus();
        });
        self.act("copy_paths", "Copy Full _Path(s)", &["<Ctrl><Shift>c"], G, |w| w.act_copy_paths());
        self.act("help", "_Keyboard Shortcuts", &["F1"], G, |w| w.act_help());
        self.act("prefs", "_Preferences…", &[], G, |w| crate::prefs::show(w, None));
        self.act("connect", "_Connect to Server…", &["<Ctrl>n"], G, |w| w.act_connect(None));
        self.act("disconnect", "_Disconnect", &["<Ctrl><Shift>n"], G, |w| w.act_disconnect());
        self.act("calc_all", "Calculate All Folder _Sizes   (Right Alt+Right Shift+Enter)", &[], G, move |w| {
            ap(w).calc_all_dir_sizes()
        });
        self.act("check_updates", "Check for _Updates…", &[], G, crate::updates::show);
        self.act("about", "_About", &[], G, |w| w.act_about());
        self.act("open_cursor", "_Open", &[], G, move |w| {
            let p = ap(w);
            p.activate_row(p.cursor_row());
        });
        self.act("open_with", "Open _With…", &[], G, move |w| {
            if let Some(it) = ap(w).cursor_item() {
                w.open_with(&ap(w).full(&it.name));
            }
        });
        self.act("open_fm", "Open Folder in File _Manager", &[], G, move |w| w.open_in_fm(&ap(w).path()));
        // --- only while the file list has focus
        self.act("switch", "Switch Panel", &["Tab", "<Shift>ISO_Left_Tab"], T, |w| w.focus_panel(&w.other_panel()));
        self.act("up", "_Parent Folder", &["BackSpace", "<Ctrl>Page_Up"], T, move |w| ap(w).go_up());
        self.act("root", "_Root Folder", &["<Ctrl>backslash"], T, move |w| {
            ap(w).chdir("/");
        });
        self.act("mark_down", "Mark & Move Down", &["Insert"], T, move |w| ap(w).toggle_cursor(1, false));
        self.act("mark", "Mark (Folders: Calculate Size)", &["space"], T, move |w| ap(w).toggle_cursor(0, true));
        self.act("mark_up_sel", "Mark & Move Up", &["<Shift>Up"], T, move |w| ap(w).toggle_cursor(-1, false));
        self.act("mark_dn_sel", "Mark & Move Down", &["<Shift>Down"], T, move |w| ap(w).toggle_cursor(1, false));
        self.act("mark_group", "_Mark Group…", &["KP_Add"], T, |w| w.act_mark_group(true));
        self.act("unmark_group", "_Unmark Group…", &["KP_Subtract"], T, |w| w.act_mark_group(false));
        self.act("invert", "_Invert Marks", &["KP_Multiply"], T, move |w| ap(w).invert_marks());
        self.act("mark_all", "Mark _All", &["<Ctrl>a"], T, move |w| ap(w).mark_all(true));
        self.act("unmark_all", "Unmark A_ll", &["<Ctrl><Shift>a", "<Ctrl>KP_Subtract"], T, move |w| ap(w).unmark_all());
        self.act("trash_del", "Move to Trash", &["Delete"], T, |w| w.act_delete(false));
        self.act("perm_del", "Delete Permanently", &["<Shift>Delete"], T, |w| w.act_delete(true));
        self.act("open_left", "Open in _Left Panel", &["<Ctrl>Left"], T, |w| w.act_open_in(0));
        self.act("open_right", "Open in _Right Panel", &["<Ctrl>Right"], T, |w| w.act_open_in(1));
        self.act("insert_name", "Name → Command Line", &["<Ctrl>Return", "<Ctrl>KP_Enter"], T, |w| {
            w.act_insert_name()
        });
        self.act("insert_path", "Path → Command Line", &["<Ctrl>p"], T, |w| w.act_insert_path());
        self.act("quick_search", "_Quick Search", &["<Ctrl>f"], T, move |w| ap(w).qs_start(None));
        self.act("context_menu", "Context Menu", &["Menu", "<Shift>F10"], T, move |w| {
            let p = ap(w);
            let (x, y) = p.cursor_point();
            w.show_context_menu(&p, x, y);
        });
    }

    fn register_gio_actions(self: &Rc<Self>) {
        for a in self.actions.borrow().iter() {
            let action = if a.id == "hidden" {
                gio::SimpleAction::new_stateful("hidden", None, &self.config.borrow().show_hidden.to_variant())
            } else {
                gio::SimpleAction::new(a.id, None)
            };
            let w = Rc::downgrade(self);
            let id = a.id;
            action.connect_activate(move |_, _| {
                if let Some(w) = w.upgrade() {
                    w.run_action(id);
                }
            });
            self.window.add_action(&action);
        }
    }

    pub fn run_action(self: &Rc<Self>, id: &str) {
        let f = self.actions.borrow().iter().find(|a| a.id == id).map(|a| a.f.clone());
        if let Some(f) = f {
            f(self);
        }
    }

    fn menu_item(&self, id: &str) -> gio::MenuItem {
        let actions = self.actions.borrow();
        let a = actions.iter().find(|a| a.id == id).expect(id);
        let item = gio::MenuItem::new(Some(a.label), Some(&format!("win.{id}")));
        if let Some(t) = &a.accel_text {
            item.set_attribute_value("accel", Some(&t.to_variant()));
        }
        item
    }

    /// A menu model: ids, with "|" between sections.
    fn menu_model(&self, ids: &[&str]) -> gio::Menu {
        let menu = gio::Menu::new();
        let mut section = gio::Menu::new();
        for id in ids {
            if *id == "|" {
                menu.append_section(None, &section);
                section = gio::Menu::new();
            } else {
                section.append_item(&self.menu_item(id));
            }
        }
        menu.append_section(None, &section);
        menu
    }

    // ================================================================ building

    fn build(self: &Rc<Self>) {
        self.register_gio_actions();
        let vbox = gtk::Box::new(gtk::Orientation::Vertical, 0);
        self.window.set_child(Some(&vbox));

        let bar = gio::Menu::new();
        let sub = |title: &str, ids: &[&str]| bar.append_submenu(Some(title), &self.menu_model(ids));
        sub(
            "_Files",
            &[
                "view",
                "edit",
                "newfile",
                "|",
                "copy",
                "move",
                "rename",
                "mkdir",
                "|",
                "delete",
                "delete_perm",
                "|",
                "terminal",
                "|",
                "quit",
            ],
        );
        sub("_Mark", &["mark_group", "unmark_group", "mark_all", "unmark_all", "invert", "|", "copy_paths"]);
        sub(
            "_Navigate",
            &[
                "back",
                "forward",
                "up",
                "root",
                "home",
                "focus_path",
                "|",
                "hotlist",
                "drives_left",
                "drives_right",
                "|",
                "swap",
                "target_eq",
                "open_left",
                "open_right",
            ],
        );
        sub("N_et", &["connect", "disconnect"]);
        sub(
            "_View",
            &[
                "hidden",
                "|",
                "sort_name",
                "sort_ext",
                "sort_size",
                "sort_date",
                "|",
                "calc_all",
                "refresh",
                "|",
                "newtab",
                "closetab",
                "nexttab",
                "prevtab",
                "|",
                "prefs",
            ],
        );
        sub("_Help", &["help", "|", "check_updates", "about"]);
        let menubar = gtk::PopoverMenuBar::from_model(Some(&bar));
        vbox.append(&menubar);
        vbox.append(&self.build_toolbar());

        let (tabs, current) = {
            let c = self.config.borrow();
            (c.tabs.clone(), c.current_tab)
        };
        for side in 0..2 {
            let nb = &self.notebooks[side];
            nb.set_scrollable(true);
            nb.set_show_border(false);
            nb.set_focusable(false);
            for t in &tabs[side] {
                self.add_tab(side, &t.path, &t.sort, t.rev, false);
            }
            if nb.n_pages() == 0 {
                self.add_tab(side, &home_str(), "name", false, false);
            }
            nb.set_current_page(Some(current[side].min(nb.n_pages().saturating_sub(1) as usize) as u32));
            let w = Rc::downgrade(self);
            nb.connect_switch_page(move |_, page, _| {
                let Some(w) = w.upgrade() else { return };
                if w.ready.get() {
                    let page = page.clone();
                    let w2 = w.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(p) = w2.panel_of_page(&page) {
                            w2.focus_panel(&p);
                        }
                    });
                }
            });
            let w = Rc::downgrade(self);
            nb.connect_page_reordered(move |_, _, _| {
                if let Some(w) = w.upgrade() {
                    w.sort_panels_by_page_order();
                }
            });
            self.update_tabs_visible(side);
        }
        self.paned.set_start_child(Some(&self.notebooks[0]));
        self.paned.set_end_child(Some(&self.notebooks[1]));
        self.paned.set_resize_start_child(true);
        self.paned.set_resize_end_child(true);
        self.paned.set_shrink_start_child(false);
        self.paned.set_shrink_end_child(false);
        self.paned.set_wide_handle(true);
        self.paned.set_vexpand(true);
        let w = Rc::downgrade(self);
        let set = Cell::new(false);
        self.paned.connect_notify_local(Some("max-position"), move |paned, _| {
            let Some(w) = w.upgrade() else { return };
            let max = paned.max_position();
            if !set.get() && max > 1 {
                set.set(true);
                let ratio = w.config.borrow().pane_ratio.clamp(0.1, 0.9);
                let paned = paned.clone();
                glib::idle_add_local_once(move || paned.set_position((paned.width() as f64 * ratio) as i32));
            }
        });
        vbox.append(&self.paned);

        let cmd_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        margin(&cmd_row, 3);
        cmd_row.append(&self.cmd_label);
        cmd_row.append(&self.cmd_entry);
        vbox.append(&cmd_row);
        let w = Rc::downgrade(self);
        self.cmd_entry.connect_activate(move |_| {
            if let Some(w) = w.upgrade() {
                w.run_command(false);
            }
        });
        vbox.append(&self.build_fkeys());

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        keys.connect_key_pressed(move |c, key, _code, state| {
            let Some(w) = w.upgrade() else { return glib::Propagation::Proceed };
            w.on_key(c, key, state)
        });
        let w = Rc::downgrade(self);
        keys.connect_key_released(move |_, key, _, _| {
            if let Some(w) = w.upgrade() {
                w.held.borrow_mut().remove(&key);
            }
        });
        self.window.add_controller(keys);
        let w = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |win| {
            if !win.is_active()
                && let Some(w) = w.upgrade()
            {
                w.held.borrow_mut().clear();
            }
        });
        let w = Rc::downgrade(self);
        self.window.connect_close_request(move |_| match w.upgrade() {
            Some(w) => w.on_close_request(),
            None => glib::Propagation::Proceed,
        });
        let w = Rc::downgrade(self);
        self.window.connect_realize(move |_| {
            if let Some(w) = w.upgrade() {
                w.watch_minimize();
            }
        });

        self.window.present();
        if self.config.borrow().maximized {
            self.maximize_when_shown();
        }
        self.ready.set(true);
        let p = self.panel_for_side(self.active_side.get());
        self.focus_panel(&p);
        let (tray, always) = {
            let c = self.config.borrow();
            (c.minimize_to_tray, c.tray_always)
        };
        self.set_tray_enabled(tray, always);
    }

    fn build_toolbar(self: &Rc<Self>) -> gtk::Box {
        let tb = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        tb.add_css_class("lc-toolbar");
        let theme = gtk::IconTheme::for_display(&WidgetExt::display(&self.window));
        let icon = |names: &[&'static str]| -> &'static str {
            names.iter().copied().find(|n| theme.has_icon(n)).unwrap_or(names[names.len() - 1])
        };
        let btn = |icon_name: &str, id: &'static str, important: bool| {
            let (label, tip) = {
                let actions = self.actions.borrow();
                let a = actions.iter().find(|a| a.id == id).unwrap();
                let label = a.label.replace('_', "").trim_end_matches('…').to_string();
                let mut tip = a.label.replace('_', "");
                if let Some(&(k, m)) = a.accels.first() {
                    tip += &format!("   ({})", accel_label(k, m));
                }
                (label, tip)
            };
            let b = gtk::Button::new();
            b.set_has_frame(false);
            b.set_focus_on_click(false);
            b.set_focusable(false);
            if important {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                row.append(&gtk::Image::from_icon_name(icon_name));
                row.append(&gtk::Label::new(Some(&label)));
                b.set_child(Some(&row));
            } else {
                b.set_icon_name(icon_name);
            }
            b.set_tooltip_text(Some(&tip));
            let w = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(w) = w.upgrade() {
                    w.run_action(id);
                }
            });
            tb.append(&b);
        };
        let sep = || {
            let s = gtk::Separator::new(gtk::Orientation::Vertical);
            s.set_margin_start(4);
            s.set_margin_end(4);
            tb.append(&s);
        };
        btn(icon(&["go-previous"]), "back", false);
        btn(icon(&["go-next"]), "forward", false);
        btn(icon(&["go-up"]), "up", false);
        btn(icon(&["go-home", "user-home"]), "home", false);
        btn(icon(&["view-refresh"]), "refresh", false);
        sep();
        btn(icon(&["bookmarks", "user-bookmarks", "bookmark-new"]), "hotlist", false);
        btn(icon(&["object-flip-horizontal", "view-dual", "view-refresh"]), "swap", false);
        btn(icon(&["tab-new", "list-add"]), "newtab", false);
        sep();
        btn(icon(&["network-server", "network-workgroup"]), "connect", true);
        btn(icon(&["utilities-terminal"]), "terminal", false);
        sep();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.append(&gtk::Image::from_icon_name(icon(&["view-reveal-symbolic", "view-hidden", "dialog-information"])));
        row.append(&gtk::Label::new(Some("Hidden")));
        self.hidden_btn.set_child(Some(&row));
        self.hidden_btn.set_has_frame(false);
        self.hidden_btn.set_focusable(false);
        self.hidden_btn.set_tooltip_text(Some("Show hidden files   (Ctrl+H)"));
        self.hidden_btn.set_active(self.config.borrow().show_hidden);
        let w = Rc::downgrade(self);
        self.hidden_btn.connect_toggled(move |b| {
            if let Some(w) = w.upgrade() {
                w.set_show_hidden(b.is_active());
            }
        });
        tb.append(&self.hidden_btn);
        tb
    }

    fn build_fkeys(self: &Rc<Self>) -> gtk::Box {
        let bx = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        bx.set_homogeneous(true);
        margin(&bx, 2);
        bx.add_css_class("lc-fkeys");
        for (label, id) in [
            ("F3 View", "view"),
            ("F4 Edit", "edit"),
            ("F5 Copy", "copy"),
            ("F6 Move", "move"),
            ("F7 New Folder", "mkdir"),
            ("F8 Delete", "delete"),
            ("F9 Terminal", "terminal"),
            ("Ctrl+Q Exit", "quit"),
        ] {
            let b = gtk::Button::with_label(label);
            b.set_focus_on_click(false);
            b.set_focusable(false);
            let w = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(w) = w.upgrade() {
                    w.run_action(id);
                }
            });
            bx.append(&b);
        }
        bx
    }

    // ================================================================ panels & tabs

    fn panel_of_page(&self, page: &gtk::Widget) -> Option<Rc<Panel>> {
        self.panels.iter().flat_map(|v| v.borrow().clone()).find(|p| p.root.upcast_ref::<gtk::Widget>() == page)
    }

    pub fn find_panel(&self, panel: &Rc<Panel>) -> Option<Rc<Panel>> {
        self.panels.iter().flat_map(|v| v.borrow().clone()).find(|p| Rc::ptr_eq(p, panel))
    }

    pub fn panel_for_side(&self, side: usize) -> Rc<Panel> {
        let nb = &self.notebooks[side];
        nb.nth_page(nb.current_page())
            .and_then(|page| self.panel_of_page(&page))
            .or_else(|| self.panels[side].borrow().first().cloned())
            .expect("a panel")
    }

    pub fn active_panel(&self) -> Rc<Panel> {
        self.panel_for_side(self.active_side.get())
    }

    pub fn other_panel(&self) -> Rc<Panel> {
        self.panel_for_side(1 - self.active_side.get())
    }

    pub fn all_panels(&self) -> Vec<Rc<Panel>> {
        self.panels.iter().flat_map(|v| v.borrow().clone()).collect()
    }

    fn sort_panels_by_page_order(&self) {
        for side in 0..2 {
            let nb = &self.notebooks[side];
            let mut v = self.panels[side].borrow_mut();
            v.sort_by_key(|p| nb.page_num(&p.root).unwrap_or(u32::MAX));
        }
    }

    pub fn add_tab(self: &Rc<Self>, side: usize, path: &str, sort: &str, rev: bool, switch: bool) -> Rc<Panel> {
        let panel = Panel::new(self, side, path, sort, rev);
        let nb = &self.notebooks[side];
        let idx = nb.append_page(&panel.root, Some(&panel.tab_widget));
        nb.set_tab_reorderable(&panel.root, true);
        self.panels[side].borrow_mut().push(panel.clone());
        if self.ready.get() {
            self.update_tabs_visible(side);
        }
        if switch {
            nb.set_current_page(Some(idx));
        }
        panel
    }

    fn update_tabs_visible(&self, side: usize) {
        let nb = &self.notebooks[side];
        nb.set_show_tabs(nb.n_pages() > 1);
    }

    pub fn focus_panel(&self, panel: &Rc<Panel>) {
        self.active_side.set(panel.side.get());
        panel.view.grab_focus();
        panel.focus_cursor_row();
        self.update_active_looks();
    }

    pub fn on_panel_focus(&self, panel: &Rc<Panel>) {
        if !self.ready.get() {
            return;
        }
        let side = panel.side.get();
        if Rc::ptr_eq(&self.panel_for_side(side), panel) {
            self.active_side.set(side);
            self.update_active_looks();
        }
    }

    pub fn on_panel_path_changed(&self, panel: &Rc<Panel>) {
        if self.ready.get() && Rc::ptr_eq(panel, &self.active_panel()) {
            self.update_active_looks();
        }
    }

    fn update_active_looks(&self) {
        for side in 0..2 {
            self.panel_for_side(side).set_active_look(side == self.active_side.get());
        }
        let p = self.active_panel();
        if !p.path().as_os_str().is_empty() {
            let shown = p.shown_path(None);
            self.cmd_label.set_text(&format!("{shown} >"));
            self.window.set_title(Some(&format!("{shown} — {APP_NAME}")));
        }
    }

    fn act_newtab(self: &Rc<Self>) {
        let p = self.active_panel();
        let (key, rev) = {
            let st = p.st.borrow();
            (st.sort_key.clone(), st.sort_rev)
        };
        self.add_tab(self.active_side.get(), &disp(&p.path()), &key, rev, true);
    }

    /// Close a tab (Ctrl+W, or middle-click on any tab). The last tab of a side stays open.
    pub fn close_tab(&self, panel: &Rc<Panel>) {
        let side = panel.side.get();
        let nb = &self.notebooks[side];
        if nb.n_pages() <= 1 {
            return;
        }
        panel.stop_watching();
        if let Some(n) = nb.page_num(&panel.root) {
            nb.remove_page(Some(n));
        }
        self.panels[side].borrow_mut().retain(|p| !Rc::ptr_eq(p, panel));
        self.update_tabs_visible(side);
        self.focus_panel(&self.active_panel());
    }

    fn cycle_tab(&self, delta: i32) {
        let nb = &self.notebooks[self.active_side.get()];
        let n = nb.n_pages() as i32;
        if n > 1 {
            let cur = nb.current_page().unwrap_or(0) as i32;
            nb.set_current_page(Some(((cur + delta).rem_euclid(n)) as u32));
        }
    }

    pub fn refresh_all(&self, all_tabs: bool) {
        if all_tabs {
            for p in self.all_panels() {
                p.reload();
            }
        } else {
            for side in 0..2 {
                self.panel_for_side(side).reload();
            }
        }
    }

    fn set_show_hidden(&self, value: bool) {
        if self.syncing.get() {
            return;
        }
        self.syncing.set(true);
        self.config.borrow_mut().show_hidden = value;
        self.hidden_btn.set_active(value);
        if let Some(a) = self.window.lookup_action("hidden") {
            a.change_state(&value.to_variant());
        }
        self.syncing.set(false);
        self.refresh_all(true);
    }

    // ================================================================ keyboard

    const RIGHT_ALT_KEYS: [gdk::Key; 3] = [gdk::Key::Alt_R, gdk::Key::ISO_Level3_Shift, gdk::Key::Meta_R];

    /// GTK's modifier state only says "Shift" and "Alt", not which side. Cinnamon also swallows the Shift
    /// press while Alt is held, so the app can't track it from key events. Ask the X server instead.
    fn right_alt_shift_held(&self, state: gdk::ModifierType) -> bool {
        if !state.contains(gdk::ModifierType::SHIFT_MASK) {
            return false;
        }
        match (physical_keys_down(&[gdk::Key::Shift_R]), physical_keys_down(&Self::RIGHT_ALT_KEYS)) {
            (Some(s), Some(a)) => s && a,
            _ => {
                let held = self.held.borrow();
                held.contains(&gdk::Key::Shift_R) && Self::RIGHT_ALT_KEYS.iter().any(|k| held.contains(k))
            }
        }
    }

    fn focus_widget(&self) -> Option<gtk::Widget> {
        gtk::prelude::GtkWindowExt::focus(&self.window)
    }

    fn on_key(
        self: &Rc<Self>,
        _c: &gtk::EventControllerKey,
        key: gdk::Key,
        state: gdk::ModifierType,
    ) -> glib::Propagation {
        use gdk::Key;
        use glib::Propagation::{Proceed, Stop};
        self.held.borrow_mut().insert(key);
        // only the main window's own keys (not those of popovers and menus)
        let kv = key.to_lower();
        let mods = state & gtk::accelerator_get_default_mod_mask();
        let focus = self.focus_widget();
        let p = self.active_panel();
        if focus.as_ref().is_some_and(|f| f.ancestor(gtk::Popover::static_type()).is_some()) {
            return Proceed;
        }

        // Right Alt + Right Shift + Enter: calculate the size of every folder in the active panel.
        if (kv == Key::Return || kv == Key::KP_Enter) && self.right_alt_shift_held(state) {
            p.calc_all_dir_sizes();
            return Stop;
        }

        if p.is_renaming() {
            return Proceed; // the inline rename box gets its own keys
        }

        let find = |scope: Scope| -> Option<ActionFn> {
            self.actions
                .borrow()
                .iter()
                .filter(|a| a.scope == scope)
                .find(|a| a.accels.iter().any(|&(k, m)| k == kv && m == mods))
                .map(|a| a.f.clone())
        };
        if let Some(f) = find(Scope::Global) {
            f(self);
            return Stop;
        }

        let in_cmd = focus
            .as_ref()
            .is_some_and(|f| f.is_ancestor(&self.cmd_entry) || f == self.cmd_entry.upcast_ref::<gtk::Widget>());
        if in_cmd {
            if kv == Key::Escape {
                self.cmd_entry.set_text("");
                p.view.grab_focus();
                return Stop;
            }
            if (kv == Key::Return || kv == Key::KP_Enter) && mods == gdk::ModifierType::SHIFT_MASK {
                self.run_command(true);
                return Stop;
            }
            if (kv == Key::Up || kv == Key::Down) && mods.is_empty() {
                self.cmd_history_step(if kv == Key::Up { -1 } else { 1 });
                return Stop;
            }
            return Proceed;
        }

        let in_tree = focus.as_ref().is_some_and(|f| f.is_ancestor(&p.view) || f == p.view.upcast_ref::<gtk::Widget>());
        if !in_tree {
            return Proceed;
        }

        p.cancel_click_rename();
        if p.st.borrow().qs_active && p.qs_key(key, mods) {
            return Stop;
        }

        let cmd_text = self.cmd_entry.text().to_string();
        if (kv == Key::Return || kv == Key::KP_Enter) && !cmd_text.trim().is_empty() {
            self.run_command(mods == gdk::ModifierType::SHIFT_MASK);
            return Stop;
        }
        if kv == Key::space && mods.is_empty() && !cmd_text.is_empty() {
            self.cmd_append(" ", true);
            return Stop;
        }
        if kv == Key::Escape && !cmd_text.is_empty() {
            self.cmd_entry.set_text("");
            return Stop;
        }
        if (kv == Key::Return || kv == Key::KP_Enter) && mods.is_empty() {
            p.activate_row(p.cursor_row());
            return Stop;
        }

        if let Some(f) = find(Scope::Tree) {
            f(self);
            return Stop;
        }

        // Typed characters start a quick search (depending on the setting) or go to the command line.
        if let Some(c) = key.to_unicode().filter(|c| !c.is_control() && *c != ' ') {
            let qs = self.config.borrow().quick_search.clone();
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            let alt = mods.contains(gdk::ModifierType::ALT_MASK);
            if (qs == "ctrl_alt" && ctrl && alt) || (qs == "alt" && alt && !ctrl) || (qs == "letters" && !ctrl && !alt)
            {
                p.qs_start(Some(c));
                return Stop;
            }
            if !ctrl && !alt {
                self.cmd_append(&c.to_string(), true);
                return Stop;
            }
        }
        Proceed
    }

    fn cmd_append(&self, text: &str, focus: bool) {
        let e = &self.cmd_entry;
        e.set_text(&format!("{}{text}", e.text()));
        if focus {
            e.grab_focus_without_selecting();
        }
        e.set_position(-1);
    }

    // ================================================================ command line

    fn run_command(self: &Rc<Self>, in_terminal: bool) {
        let cmd = self.cmd_entry.text().trim().to_string();
        let p = self.active_panel();
        if cmd.is_empty() {
            if in_terminal {
                self.act_terminal();
            }
            return;
        }
        {
            let mut c = self.config.borrow_mut();
            c.cmd_history.retain(|h| *h != cmd);
            c.cmd_history.push(cmd.clone());
            let n = c.cmd_history.len();
            if n > 100 {
                c.cmd_history.drain(..n - 100);
            }
        }
        self.cmd_hist_pos.set(None);
        self.cmd_entry.set_text("");
        let path = p.path();
        if cmd == "cd" || cmd.starts_with("cd ") {
            let arg = cmd[2..].trim();
            let arg = if arg.is_empty() {
                "~".to_string()
            } else {
                shlex::split(arg).and_then(|v| v.into_iter().next()).unwrap_or_else(|| arg.to_string())
            };
            let target = remote::expand_user(&arg);
            let target = if target.starts_with('/') { target } else { format!("{}/{target}", disp(&path)) };
            p.chdir(&target);
        } else {
            let res = if in_terminal {
                match terminal_argv(&path, Some(&cmd)) {
                    Some(argv) => spawn(&argv, &path),
                    None => Err(std::io::Error::other("No terminal emulator found")),
                }
            } else {
                spawn_shell(&cmd, &path)
            };
            if let Err(e) = res {
                dialogs::error(self.parent(), "Could not run command", Some(&e.to_string()));
            }
        }
        p.view.grab_focus();
    }

    fn cmd_history_step(&self, delta: i64) {
        let hist = self.config.borrow().cmd_history.clone();
        if hist.is_empty() {
            return;
        }
        let pos = self.cmd_hist_pos.get().unwrap_or(hist.len()) as i64;
        let pos = (pos + delta).clamp(0, hist.len() as i64) as usize;
        self.cmd_hist_pos.set(Some(pos));
        self.cmd_entry.set_text(hist.get(pos).map(String::as_str).unwrap_or(""));
        self.cmd_entry.set_position(-1);
    }

    fn act_insert_name(&self) {
        if let Some(name) = self.active_panel().cursor_name() {
            let cur = self.cmd_entry.text();
            let sep = if !cur.is_empty() && !cur.ends_with(' ') { " " } else { "" };
            self.cmd_append(&format!("{sep}{} ", shell_quote(&name.to_string_lossy())), false);
        }
    }

    fn act_insert_path(&self) {
        let cur = self.cmd_entry.text();
        let sep = if !cur.is_empty() && !cur.ends_with(' ') { " " } else { "" };
        self.cmd_append(&format!("{sep}{} ", shell_quote(&disp(&self.active_panel().path()))), false);
    }

    // ================================================================ opening files

    pub fn parent(&self) -> &gtk::Window {
        self.window.upcast_ref()
    }

    fn launch_ctx(&self) -> gdk::AppLaunchContext {
        let ctx = WidgetExt::display(&self.window).app_launch_context();
        // programs started from here draw as they normally would (see main.rs: software drawing)
        for (name, original) in crate::render_env() {
            match original {
                Some(v) => ctx.setenv(name, v),
                None => ctx.unsetenv(name),
            }
        }
        ctx
    }

    pub fn open_file(&self, path: &Path) {
        let file = gio::File::for_path(path);
        if gio::AppInfo::launch_default_for_uri(&file.uri(), Some(&self.launch_ctx())).is_err() {
            if crate::util::is_executable(path) {
                if let Err(e) = spawn(&[disp(path)], path.parent().unwrap_or(Path::new("/"))) {
                    dialogs::error(self.parent(), "Could not run program", Some(&e.to_string()));
                }
            } else {
                self.open_with(path);
            }
        }
    }

    #[allow(deprecated)]
    pub fn open_with(&self, path: &Path) {
        let file = gio::File::for_path(path);
        let d = gtk::AppChooserDialog::new(Some(self.parent()), gtk::DialogFlags::MODAL, &file);
        let ctx = self.launch_ctx();
        let parent = self.parent().clone();
        d.connect_response(move |d, resp| {
            if resp == gtk::ResponseType::Ok
                && let Some(app) = d.app_info()
                && let Err(e) = app.launch(std::slice::from_ref(&file), Some(&ctx))
            {
                dialogs::error(&parent, "Could not open file", Some(e.message()));
            }
            d.destroy();
        });
        d.present();
    }

    pub fn edit_file(&self, path: &Path) {
        let file = gio::File::for_path(path);
        let res = match gio::AppInfo::default_for_type("text/plain", false) {
            Some(app) => app.launch(&[file], Some(&self.launch_ctx())).map_err(|e| e.message().to_string()),
            None => spawn(&["xdg-open".into(), disp(path)], path.parent().unwrap_or(Path::new("/")))
                .map_err(|e| e.to_string()),
        };
        if let Err(e) = res {
            dialogs::error(self.parent(), "Could not start editor", Some(&e));
        }
    }

    fn act_view(self: &Rc<Self>) {
        let p = self.active_panel();
        let Some(it) = p.cursor_item() else { return };
        if it.is_dir {
            p.calc_dir_size(&it.name);
            return;
        }
        crate::viewer::open(self.parent(), &p.full(&it.name));
    }

    fn act_edit(&self) {
        let p = self.active_panel();
        if let Some(it) = p.cursor_item().filter(|i| !i.is_dir) {
            self.edit_file(&p.full(&it.name));
        }
    }

    fn act_newfile(self: &Rc<Self>) {
        let p = self.active_panel();
        let w = Rc::downgrade(self);
        dialogs::ask_text(self.parent(), "New File", "File name:", "new.txt", true, move |name| {
            let Some(w) = w.upgrade() else { return };
            let name = name.trim();
            if name.is_empty() {
                return;
            }
            let path = p.path().join(remote::expand_user(name));
            if std::fs::symlink_metadata(&path).is_err()
                && let Err(e) = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)
            {
                dialogs::error(w.parent(), "Could not create file", Some(&crate::fileops::err_text(&e)));
                return;
            }
            let sel = path.file_name().map(|n| n.to_os_string());
            p.reload_select(sel.as_ref());
            w.edit_file(&path);
        });
    }

    fn act_terminal(&self) {
        let p = self.active_panel();
        let path = p.path();
        let info = remote::remote_info(&path);
        let cwd = if info.is_some() { home() } else { path };
        // on a server: open an SSH session in the same folder (like WinSCP's "Open in PuTTY")
        let cmd = info.as_ref().map(remote::ssh_terminal_command);
        let Some(argv) = terminal_argv(&cwd, cmd.as_deref()) else {
            dialogs::error(self.parent(), "No terminal emulator found", None);
            return;
        };
        if let Err(e) = spawn(&argv, &cwd) {
            dialogs::error(self.parent(), "Could not start terminal", Some(&e.to_string()));
        }
    }

    // ================================================================ SSH / SFTP

    pub fn act_connect(self: &Rc<Self>, panel: Option<&Rc<Panel>>) {
        let panel = panel.cloned().unwrap_or_else(|| self.active_panel());
        let w = Rc::downgrade(self);
        crate::sites::show(self, move |site| {
            if let Some(w) = w.upgrade() {
                w.connect_site(&site, &panel);
            }
        });
    }

    pub fn connect_site(self: &Rc<Self>, site: &Site, panel: &Rc<Panel>) {
        self.connect_uri(&remote::site_uri(site), panel, None);
    }

    /// Connect to an sftp:// URI and show it in panel once connected.
    pub fn connect_uri(self: &Rc<Self>, uri: &str, panel: &Rc<Panel>, select: Option<OsString>) {
        panel.status.set_text(&format!("Connecting to {} …", remote::pretty_path(uri)));
        self.focus_panel(panel);
        let w = Rc::downgrade(self);
        let panel = panel.clone();
        let uri_s = uri.to_string();
        remote::connect(self.parent(), uri, move |path, error, new| {
            let Some(w) = w.upgrade() else { return };
            let info = path.as_ref().and_then(|p| remote::remote_info(p));
            if new && let Some(info) = &info {
                let mut mine = w.my_servers.borrow_mut();
                if !mine.iter().any(|s| remote::same_server(Some(s), Some(info))) {
                    mine.push(info.clone());
                }
            }
            let Some(path) = path else {
                panel.update_status();
                if let Some(e) = error.filter(|e| !e.is_empty()) {
                    dialogs::error(
                        w.parent(),
                        "Could not connect",
                        Some(&format!("{}\n\n{e}", remote::pretty_path(&uri_s))),
                    );
                }
                return;
            };
            // the FUSE folder can take a moment to appear after the mount completes
            let tries = Cell::new(0);
            let go = move || -> bool {
                if path.is_dir() || tries.get() >= 20 {
                    if !panel.chdir_select(&disp(&path), select.as_ref()) {
                        panel.update_status();
                    }
                    w.focus_panel(&panel);
                    return false;
                }
                tries.set(tries.get() + 1);
                true
            };
            if go() {
                glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
                    if go() { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
                });
            }
        });
    }

    fn act_disconnect(self: &Rc<Self>) {
        let info = match remote::remote_info(&self.active_panel().path()) {
            Some(i) => i,
            None => {
                let servers = remote::connected_servers();
                if servers.len() != 1 {
                    dialogs::error(
                        self.parent(),
                        "Not connected",
                        Some(
                            "The active panel isn't showing a server. Use the drive menu to disconnect a specific server.",
                        ),
                    );
                    return;
                }
                servers[0].2.clone()
            }
        };
        self.disconnect_server(&info);
    }

    /// Leave every tab that shows this server (to its last local folder), then disconnect.
    pub fn disconnect_server(self: &Rc<Self>, info: &RemoteInfo) {
        for p in self.all_panels() {
            if remote::same_server(remote::remote_info(&p.path()).as_ref(), Some(info)) {
                let back =
                    p.st.borrow()
                        .history
                        .iter()
                        .rev()
                        .find(|h| remote::remote_info(h).is_none() && h.is_dir())
                        .cloned()
                        .unwrap_or_else(home);
                p.chdir_opts(&disp(&back), None, true, true, false);
            }
        }
        self.my_servers.borrow_mut().retain(|s| !remote::same_server(Some(s), Some(info)));
        let w = Rc::downgrade(self);
        remote::disconnect(Some(self.parent()), info, move |err| {
            if let (Some(e), Some(w)) = (err, w.upgrade()) {
                dialogs::error(w.parent(), "Could not disconnect", Some(&e));
            }
        });
    }

    // ================================================================ file operations

    fn describe(names: &[OsString]) -> String {
        if names.len() == 1 {
            format!("“{}”", names[0].to_string_lossy())
        } else {
            format!("{} items", names.len())
        }
    }

    fn after_op(self: &Rc<Self>, panel: &Rc<Panel>) {
        panel.unmark_all();
        self.refresh_all(false);
    }

    fn copy_move(self: &Rc<Self>, mv: bool) {
        let (src, dst) = (self.active_panel(), self.other_panel());
        let names = src.selected_names();
        if names.is_empty() {
            return;
        }
        let verb = if mv { "Move" } else { "Copy" };
        let mut default = disp(&dst.path());
        if !default.ends_with('/') {
            default.push('/');
        }
        let w = Rc::downgrade(self);
        let prompt = format!("{verb} {} to:", Self::describe(&names));
        dialogs::ask_text(self.parent(), verb, &prompt, &default, false, move |target| {
            let Some(w) = w.upgrade() else { return };
            let target = target.trim();
            if target.is_empty() {
                return;
            }
            let mut target = remote::expand_user(target);
            if !target.starts_with('/') {
                target = format!("{}/{target}", disp(&src.path()));
            }
            let sources: Vec<PathBuf> = names.iter().map(|n| src.full(n)).collect();
            let w2 = Rc::downgrade(&w);
            let src2 = src.clone();
            FileOperation::start(
                w.parent(),
                if mv { OpKind::Move } else { OpKind::Copy },
                sources,
                Some(target),
                Box::new(move || {
                    if let Some(w) = w2.upgrade() {
                        w.after_op(&src2);
                    }
                }),
            );
        });
    }

    pub fn rename_item(self: &Rc<Self>, p: &Rc<Panel>, it: &Item, new: &str) {
        let new = new.trim();
        if new.is_empty() || new == it.disp {
            return;
        }
        let src = p.full(&it.name);
        let dst = p.path().join(remote::expand_user(new));
        if let Ok(dmd) = std::fs::symlink_metadata(&dst) {
            use std::os::unix::fs::MetadataExt;
            // e.g. a case-only rename on a case-insensitive file system
            let same = std::fs::symlink_metadata(&src).is_ok_and(|s| s.dev() == dmd.dev() && s.ino() == dmd.ino());
            if !same {
                dialogs::error(self.parent(), "Cannot rename", Some(&format!("“{new}” already exists.")));
                return;
            }
        }
        if let Err(e) = std::fs::rename(&src, &dst) {
            dialogs::error(self.parent(), "Cannot rename", Some(&crate::fileops::err_text(&e)));
            return;
        }
        let sel = (dst.parent() == Some(&p.path())).then(|| dst.file_name().map(|n| n.to_os_string())).flatten();
        p.reload_select(sel.as_ref());
    }

    fn act_mkdir(self: &Rc<Self>) {
        let p = self.active_panel();
        let w = Rc::downgrade(self);
        dialogs::ask_text(
            self.parent(),
            "New Folder",
            "Folder name (use / for nested folders):",
            "",
            false,
            move |name| {
                let Some(w) = w.upgrade() else { return };
                let name = name.trim();
                if name.is_empty() {
                    return;
                }
                let base = p.path();
                let path = PathBuf::from(remote::normpath(&format!("{}/{}", disp(&base), remote::expand_user(name))));
                let path = if remote::expand_user(name).starts_with('/') {
                    PathBuf::from(remote::expand_user(name))
                } else {
                    path
                };
                if path.exists() {
                    dialogs::error(w.parent(), "Cannot create folder", Some(&format!("“{name}” already exists.")));
                    return;
                }
                if let Err(e) = std::fs::create_dir_all(&path) {
                    dialogs::error(w.parent(), "Cannot create folder", Some(&crate::fileops::err_text(&e)));
                    return;
                }
                let sel = path
                    .strip_prefix(&base)
                    .ok()
                    .and_then(|r| r.components().next())
                    .map(|c| c.as_os_str().to_os_string());
                p.reload_select(sel.as_ref());
            },
        );
    }

    fn act_delete(self: &Rc<Self>, permanent: bool) {
        let p = self.active_panel();
        let names = p.selected_names();
        if names.is_empty() {
            return;
        }
        let what = Self::describe(&names);
        let w = Rc::downgrade(self);
        let go = move || {
            let Some(w) = w.upgrade() else { return };
            let sources: Vec<PathBuf> = names.iter().map(|n| p.full(n)).collect();
            let w2 = Rc::downgrade(&w);
            let p2 = p.clone();
            FileOperation::start(
                w.parent(),
                if permanent { OpKind::Delete } else { OpKind::Trash },
                sources,
                None,
                Box::new(move || {
                    if let Some(w) = w2.upgrade() {
                        w.after_op(&p2);
                    }
                }),
            );
        };
        if permanent {
            dialogs::confirm(
                self.parent(),
                &format!("Permanently delete {what}?"),
                "_Delete",
                Some("This cannot be undone."),
                go,
            );
        } else {
            dialogs::confirm(self.parent(), &format!("Move {what} to the Trash?"), "_Move to Trash", None, go);
        }
    }

    fn act_mark_group(self: &Rc<Self>, state: bool) {
        let verb = if state { "Mark" } else { "Unmark" };
        let w = Rc::downgrade(self);
        let last = self.last_mask.borrow().clone();
        dialogs::ask_text(
            self.parent(),
            verb,
            &format!("{verb} files matching (separate masks with ; ):"),
            &last,
            false,
            move |mask| {
                let Some(w) = w.upgrade() else { return };
                if !mask.is_empty() {
                    *w.last_mask.borrow_mut() = mask.clone();
                    w.active_panel().mark_pattern(&mask, state);
                }
            },
        );
    }

    fn act_copy_paths(&self) {
        let p = self.active_panel();
        let names = p.selected_names();
        let text = if names.is_empty() {
            disp(&p.path())
        } else {
            names.iter().map(|n| disp(&p.full(n))).collect::<Vec<_>>().join("\n")
        };
        WidgetExt::display(&self.window).clipboard().set_text(&text);
    }

    fn act_open_in(&self, side: usize) {
        let p = self.active_panel();
        let path = p.path();
        let target = match p.cursor_item() {
            Some(it) if it.is_dir => p.full(&it.name),
            _ if p.cursor_is_parent() => path.parent().map(Path::to_path_buf).unwrap_or(path),
            _ => path,
        };
        self.panel_for_side(side).chdir(&disp(&target));
    }

    fn act_swap(&self) {
        let (a, b) = (self.panel_for_side(0), self.panel_for_side(1));
        let (pa, pb) = (disp(&a.path()), disp(&b.path()));
        a.chdir(&pb);
        b.chdir(&pa);
        self.focus_panel(&self.active_panel());
    }

    // ================================================================ hotlist & menus

    pub fn save_hotlist(&self, hot: Vec<HotEntry>) {
        self.config.borrow_mut().hotlist = hot;
        self.save_config();
    }

    fn add_hotlist_items(self: &Rc<Self>, menu: &PopMenu, p: &Rc<Panel>) {
        let (hot, show_bm) = {
            let c = self.config.borrow();
            (c.hotlist.clone(), c.menu_show_bookmarks)
        };
        let path = p.path();
        let go = |target: String| {
            let p = Rc::downgrade(p);
            move || {
                if let Some(p) = p.upgrade() {
                    p.chdir(&target);
                }
            }
        };
        if !hot.is_empty() {
            menu.heading("Hotlist   (right-click an entry to edit it)");
            for entry in &hot {
                let b = menu.item(
                    &hotlist_label(entry),
                    Icon::None,
                    Some(remote::same_folder(&entry.path, &path)),
                    false,
                    go(entry.path.clone()),
                );
                b.set_tooltip_text(Some(&remote::pretty_path(&entry.path)));
                let w = Rc::downgrade(self);
                let entry = entry.clone();
                menu.on_right_click(&b, move || {
                    if let Some(w) = w.upgrade() {
                        let entry = entry.clone();
                        glib::idle_add_local_once(move || w.edit_hotlist_entry(&entry));
                    }
                });
            }
        }
        let bookmarks = if show_bm { read_gtk_bookmarks() } else { vec![] };
        if !bookmarks.is_empty() {
            if !hot.is_empty() {
                menu.separator();
            }
            menu.heading("Bookmarks (shared with Nemo)");
            for (label, bpath) in bookmarks.iter() {
                menu.item(label, Icon::None, Some(bpath == &path), false, go(disp(bpath)));
            }
        }
        if !hot.is_empty() || !bookmarks.is_empty() {
            menu.separator();
        }
        let current = hot.iter().position(|e| remote::same_folder(&e.path, &path));
        let w = Rc::downgrade(self);
        match current {
            Some(i) => {
                menu.item("Remove current folder from hotlist", Icon::None, None, false, move || {
                    if let Some(w) = w.upgrade() {
                        let mut hot = w.config.borrow().hotlist.clone();
                        if i < hot.len() {
                            hot.remove(i);
                        }
                        w.save_hotlist(hot);
                    }
                });
            }
            None => {
                let stored = remote::storable_path(&disp(&path));
                menu.item("Add current folder to hotlist", Icon::None, None, false, move || {
                    if let Some(w) = w.upgrade() {
                        let mut hot = w.config.borrow().hotlist.clone();
                        hot.push(HotEntry { name: String::new(), path: stored.clone() });
                        w.save_hotlist(hot);
                    }
                });
            }
        }
        let w = Rc::downgrade(self);
        menu.item("Edit hotlist…", Icon::None, None, false, move || {
            if let Some(w) = w.upgrade() {
                crate::prefs::show(&w, Some("hotlist"));
            }
        });
    }

    fn edit_hotlist_entry(self: &Rc<Self>, entry: &HotEntry) {
        let d = Dialog::new(Some(self.parent()), "Edit Hotlist Entry");
        let grid = gtk::Grid::builder().column_spacing(12).row_spacing(8).build();
        let default_name = hotlist_label(&HotEntry { name: String::new(), path: entry.path.clone() });
        let name = gtk::Entry::builder()
            .text(&entry.name)
            .activates_default(true)
            .width_chars(40)
            .placeholder_text(format!("{default_name}  (folder name)"))
            .build();
        let path = gtk::Entry::builder()
            .text(remote::pretty_path(&entry.path))
            .activates_default(true)
            .width_chars(40)
            .build();
        let l1 = gtk::Label::new(Some("Name:"));
        l1.set_xalign(0.0);
        let l2 = gtk::Label::new(Some("Folder:"));
        l2.set_xalign(0.0);
        grid.attach(&l1, 0, 0, 1, 1);
        grid.attach(&name, 1, 0, 1, 1);
        grid.attach(&l2, 0, 1, 1, 1);
        grid.attach(&path, 1, 1, 1, 1);
        grid.attach(&dialogs::note_label("Leave the name empty to show the folder's own name."), 1, 2, 1, 1);
        d.content.append(&grid);
        let remove = d.add_button("_Remove", false);
        let cancel = d.add_button("_Cancel", false);
        let save = d.add_button("_Save", true);
        let win = d.window.clone();
        cancel.connect_clicked(move |_| win.close());
        let (w, win, old) = (Rc::downgrade(self), d.window.clone(), entry.clone());
        remove.connect_clicked(move |_| {
            win.close();
            if let Some(w) = w.upgrade() {
                let mut hot = w.config.borrow().hotlist.clone();
                if let Some(i) = hot.iter().position(|e| *e == old) {
                    hot.remove(i);
                }
                w.save_hotlist(hot);
            }
        });
        let (w, win, old) = (Rc::downgrade(self), d.window.clone(), entry.clone());
        save.connect_clicked(move |_| {
            let new_name = name.text().trim().to_string();
            let new_path = path.text().trim().to_string();
            win.close();
            let Some(w) = w.upgrade() else { return };
            if new_path.is_empty() {
                return;
            }
            let new_path = remote::storable_path(&new_path);
            let default = hotlist_label(&HotEntry { name: String::new(), path: new_path.clone() });
            let mut hot = w.config.borrow().hotlist.clone();
            if let Some(e) = hot.iter_mut().find(|e| **e == old) {
                e.name = if new_name == default { String::new() } else { new_name };
                e.path = new_path;
            }
            w.save_hotlist(hot);
        });
        d.present();
    }

    fn act_hotlist(self: &Rc<Self>) {
        let p = self.active_panel();
        let menu = PopMenu::new();
        self.add_hotlist_items(&menu, &p);
        menu.popup_below(&p.path_entry);
    }

    /// Folder menu shown on double-click of a panel's path bar: parent folders, history, hotlist.
    pub fn show_dir_menu(self: &Rc<Self>, p: &Rc<Panel>) {
        self.focus_panel(p);
        let menu = PopMenu::new();
        let (parents, recent_on) = {
            let c = self.config.borrow();
            (c.menu_show_parents, c.menu_show_recent)
        };
        let cur_path = p.path();
        let go = |target: PathBuf| {
            let p = Rc::downgrade(p);
            move || {
                if let Some(p) = p.upgrade() {
                    p.chdir(&disp(&target));
                }
            }
        };
        if parents {
            menu.heading("Parent folders");
            let root = p.remote_root();
            let mut parts = vec![];
            let mut cur = cur_path.clone();
            loop {
                parts.push(cur.clone());
                if Some(&cur) == root.as_ref() {
                    break;
                }
                match cur.parent() {
                    Some(parent) => cur = parent.to_path_buf(),
                    None => break,
                }
            }
            for (depth, path) in parts.iter().rev().enumerate() {
                let name = if Some(path) == root.as_ref() {
                    p.shown_path(Some(path))
                } else {
                    let b = crate::util::base_name(path);
                    if b.is_empty() { "/".into() } else { b }
                };
                let label = format!("{}{name}", "   ".repeat(depth));
                menu.item(&label, Icon::None, None, *path == cur_path, go(path.clone()));
            }
            menu.separator();
        }
        if recent_on {
            let mut recent = vec![];
            let mut seen = HashSet::from([cur_path.clone()]);
            for path in p.st.borrow().history.iter().rev() {
                if !seen.contains(path) && path.is_dir() {
                    seen.insert(path.clone());
                    recent.push(path.clone());
                }
                if recent.len() >= 15 {
                    break;
                }
            }
            if !recent.is_empty() {
                menu.heading("Recent folders");
                for path in recent {
                    menu.item(&p.shown_path(Some(&path)), Icon::None, None, false, go(path.clone()));
                }
                menu.separator();
            }
        }
        self.add_hotlist_items(&menu, p);
        menu.popup_below(&p.path_entry);
    }

    pub fn show_context_menu(self: &Rc<Self>, panel: &Rc<Panel>, x: f64, y: f64) {
        let it = panel.cursor_item();
        let mut ids: Vec<&str> = vec![];
        if let Some(it) = &it {
            ids.push("open_cursor");
            if !it.is_dir {
                ids.extend(["open_with", "view", "edit"]);
            }
            ids.extend(["|", "copy", "move", "rename", "delete", "delete_perm", "|", "copy_paths", "|"]);
        }
        ids.extend(["mkdir", "newfile", "|", "terminal", "open_fm", "refresh"]);
        let model = self.menu_model(&ids);
        let pop = gtk::PopoverMenu::from_model(Some(&model));
        pop.set_parent(&panel.view);
        pop.set_has_arrow(false);
        pop.set_halign(gtk::Align::Start);
        pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        pop.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        pop.popup();
    }

    fn open_in_fm(&self, path: &Path) {
        if let Err(e) = gio::AppInfo::launch_default_for_uri(&gio::File::for_path(path).uri(), Some(&self.launch_ctx()))
        {
            dialogs::error(self.parent(), "Could not open file manager", Some(e.message()));
        }
    }

    // ================================================================ help

    fn act_help(&self) {
        let d = Dialog::new(Some(self.parent()), "Keyboard Shortcuts");
        d.window.set_resizable(true);
        d.window.set_default_size(560, 640);
        let grid = gtk::Grid::builder().column_spacing(24).row_spacing(3).build();
        margin(&grid, 12);
        let extra = [
            ("Enter", "Open folder / file with default app"),
            ("Ctrl+F", "Quick search in list"),
            ("Right Alt+Right Shift+Enter", "Calculate size of all folders shown"),
            ("Middle click on tab", "Close tab"),
            ("Slow click on focused name", "Rename in place (option)"),
            ("Right click / right drag", "Mark files; hold for context menu (option)"),
            ("Ctrl+Alt+letters", "Quick search (configurable)"),
            ("W / H / L (viewer)", "Wrap / hex / line numbers"),
            ("Type text", "Goes to the command line"),
            ("Ctrl+click / Shift+click", "Mark / mark range"),
            ("Right click", "Context menu"),
            ("Esc (viewer)", "Close viewer"),
        ];
        let mut entries: Vec<(String, String)> = self
            .actions
            .borrow()
            .iter()
            .filter(|a| !a.accels.is_empty())
            .map(|a| {
                let keys = a.accels.iter().map(|&(k, m)| accel_label(k, m)).collect::<Vec<_>>().join(", ");
                (keys, a.label.replace('_', ""))
            })
            .collect();
        entries.extend(extra.iter().map(|(a, b)| (a.to_string(), b.to_string())));
        for (row, (keys, label)) in entries.iter().enumerate() {
            let k = gtk::Label::new(None);
            k.set_xalign(0.0);
            k.set_markup(&format!("<b>{}</b>", glib::markup_escape_text(keys)));
            let l = gtk::Label::new(Some(label));
            l.set_xalign(0.0);
            grid.attach(&k, 0, row as i32, 1, 1);
            grid.attach(&l, 1, row as i32, 1, 1);
        }
        let sw = gtk::ScrolledWindow::builder().child(&grid).vexpand(true).build();
        d.content.append(&sw);
        let close = d.add_button("_Close", true);
        let win = d.window.clone();
        close.connect_clicked(move |_| win.close());
        d.present();
    }

    pub fn apply_appearance(&self, colors: &std::collections::BTreeMap<String, String>, cursor_style: &str) {
        {
            let mut c = self.config.borrow_mut();
            c.colors = colors.clone();
            c.cursor_style = cursor_style.to_string();
        }
        self.color_css.load_from_string(&crate::prefs::build_css(colors, cursor_style));
    }

    fn act_about(&self) {
        let d = gtk::AboutDialog::builder()
            .transient_for(&self.window)
            .modal(true)
            .program_name(APP_NAME)
            .version(crate::updates::version_string())
            .website(format!("https://github.com/{REPO}"))
            .website_label("GitHub page")
            .license_type(gtk::License::Gpl30)
            .copyright("Copyright © 2026 threeeye")
            .logo_icon_name("linux-commander")
            .comments("A dual-pane, keyboard-driven file manager\ninspired by Total Commander.")
            .build();
        d.present();
    }

    // ================================================================ tray

    pub fn set_tray_enabled(self: &Rc<Self>, enabled: bool, always: bool) {
        {
            let mut c = self.config.borrow_mut();
            c.minimize_to_tray = enabled;
            c.tray_always = always;
        }
        if !enabled && self.hidden_to_tray.get() {
            self.restore_from_tray();
        }
        self.update_tray_visibility();
    }

    fn update_tray_visibility(self: &Rc<Self>) {
        let (enabled, always) = {
            let c = self.config.borrow();
            (c.minimize_to_tray, c.tray_always)
        };
        let want = enabled && (always || self.hidden_to_tray.get());
        let mut tray = self.tray.borrow_mut();
        match (want, tray.is_some()) {
            (true, false) => {
                let w = Rc::downgrade(self);
                *tray = crate::tray::Tray::start(move |msg| {
                    if let Some(w) = w.upgrade() {
                        match msg {
                            crate::tray::TrayMsg::Activate => w.toggle_from_tray(),
                            crate::tray::TrayMsg::Quit => w.quit_from_tray(),
                        }
                    }
                });
            }
            (false, true) => {
                if let Some(t) = tray.take() {
                    t.stop();
                }
            }
            _ => {}
        }
    }

    /// Visible windows that belong to this one (dialogs, and dialogs opened from those dialogs).
    fn open_dialogs(&self, modal_only: bool) -> Vec<gtk::Window> {
        let mut result: Vec<gtk::Window> = vec![];
        let mut parents: Vec<gtk::Window> = vec![self.window.clone().upcast()];
        let mut changed = true;
        while changed {
            changed = false;
            for w in gtk::Window::list_toplevels() {
                let Ok(w) = w.downcast::<gtk::Window>() else { continue };
                if parents.contains(&w) || !w.is_visible() {
                    continue;
                }
                if w.transient_for().is_some_and(|t| parents.contains(&t)) {
                    parents.push(w.clone());
                    result.push(w);
                    changed = true;
                }
            }
        }
        if modal_only { result.into_iter().filter(|w| w.is_modal()).collect() } else { result }
    }

    fn raise_dialogs(&self, dialogs: Option<Vec<gtk::Window>>) {
        for d in dialogs.unwrap_or_else(|| self.open_dialogs(false)) {
            d.present();
        }
    }

    fn watch_minimize(self: &Rc<Self>) {
        let Some(surface) = self.window.surface() else { return };
        let Ok(top) = surface.downcast::<gdk::Toplevel>() else { return };
        let w = Rc::downgrade(self);
        let was_min = Cell::new(false);
        top.connect_state_notify(move |t| {
            let Some(w) = w.upgrade() else { return };
            let min = t.state().contains(gdk::ToplevelState::MINIMIZED);
            if was_min.get() && !min && !w.open_dialogs(false).is_empty() {
                // restored from the taskbar: bring back dialogs the window manager minimized with us
                let w2 = w.clone();
                glib::idle_add_local_once(move || w2.raise_dialogs(None));
            }
            if min && !was_min.get() && w.config.borrow().minimize_to_tray && !w.restoring.get() {
                let w2 = w.clone();
                glib::idle_add_local_once(move || w2.hide_if_still_minimized());
            }
            was_min.set(min);
        });
    }

    fn hide_if_still_minimized(self: &Rc<Self>) {
        let min = self
            .window
            .surface()
            .and_then(|s| s.downcast::<gdk::Toplevel>().ok())
            .is_some_and(|t| t.state().contains(gdk::ToplevelState::MINIMIZED));
        if min && !self.restoring.get() {
            self.hide_to_tray();
        }
    }

    fn hide_to_tray(self: &Rc<Self>) {
        if !self.open_dialogs(false).is_empty() {
            // A dialog is open (e.g. Connect to Server). Hiding the main window would leave the dialog
            // minimized out of sight, blocking the window. So stay on the taskbar this time.
            self.window.minimize();
            return;
        }
        self.was_maximized.set(self.window.is_maximized());
        self.hidden_to_tray.set(true);
        self.window.set_visible(false);
        self.update_tray_visibility();
    }

    /// Maximize once the window is on screen. A maximize asked for before the window is mapped (at
    /// startup, or while coming back from the tray) is ignored by the window manager.
    fn maximize_when_shown(self: &Rc<Self>) {
        let win = self.window.clone();
        if win.is_mapped() {
            glib::idle_add_local_once(move || win.maximize());
            return;
        }
        let id: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::new(RefCell::new(None));
        let id2 = id.clone();
        *id.borrow_mut() = Some(self.window.connect_map(move |w| {
            if let Some(h) = id2.borrow_mut().take() {
                w.disconnect(h);
            }
            let w = w.clone();
            glib::idle_add_local_once(move || w.maximize());
        }));
    }

    /// A second start of the program: bring this window back, from the tray if it is hidden there.
    pub fn bring_to_front(self: &Rc<Self>) {
        if self.hidden_to_tray.get() || !self.window.is_visible() {
            self.restore_from_tray();
        } else {
            self.window.unminimize();
            self.window.present();
        }
    }

    fn restore_from_tray(self: &Rc<Self>) {
        // While mapping again the window manager may still report "minimized" for a moment;
        // ignore that so the window doesn't bounce straight back into the tray.
        self.restoring.set(true);
        self.hidden_to_tray.set(false);
        self.window.set_visible(true);
        self.window.unminimize();
        self.window.present();
        if self.was_maximized.get() {
            self.maximize_when_shown();
        }
        self.raise_dialogs(None);
        self.update_tray_visibility();
        let w = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
            if let Some(w) = w.upgrade() {
                w.restoring.set(false);
            }
        });
    }

    fn toggle_from_tray(self: &Rc<Self>) {
        if self.window.is_visible() && !self.open_dialogs(false).is_empty() {
            self.restore_from_tray(); // minimized to the taskbar with a dialog open: bring both back
        } else if self.window.is_visible() {
            self.hide_to_tray();
        } else {
            self.restore_from_tray();
        }
    }

    pub fn quit_from_tray(self: &Rc<Self>) {
        if !self.window.is_visible() {
            self.restore_from_tray();
        }
        // Close open dialogs first; a modal dialog would otherwise block closing the window.
        let modal = self.open_dialogs(true);
        for d in modal.iter().rev() {
            d.close();
        }
        if !modal.is_empty() {
            let w = Rc::downgrade(self);
            glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
                if let Some(w) = w.upgrade() {
                    w.quit_from_tray();
                }
            });
        } else {
            self.window.close();
        }
    }

    /// Close normally (saving settings, disconnecting servers), then start again. The new process waits
    /// until this one has exited, because only one instance can run at a time.
    pub fn restart(self: &Rc<Self>) {
        if let Ok(exe) = std::env::current_exe() {
            let script = "while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; exec \"$2\"";
            let _ = spawn(
                &["sh".into(), "-c".into(), script.into(), "sh".into(), std::process::id().to_string(), disp(&exe)],
                &home(),
            );
        }
        self.quit_from_tray(); // same as Quit: closes open dialogs first
    }

    // ================================================================ shutdown

    fn on_close_request(self: &Rc<Self>) -> glib::Propagation {
        let modal = self.open_dialogs(true);
        if !modal.is_empty() {
            self.raise_dialogs(Some(modal)); // answer the open dialog first (it may be minimized or behind)
            return glib::Propagation::Stop;
        }
        if !self.closing.get() && self.config.borrow().disconnect_on_exit && self.disconnect_all_then_close() {
            return glib::Propagation::Stop; // closes once the servers are disconnected
        }
        self.save_config();
        for p in self.all_panels() {
            p.stop_watching();
        }
        if let Some(t) = self.tray.borrow_mut().take() {
            t.stop();
        }
        if let Some(app) = self.window.application() {
            app.quit();
        }
        glib::Propagation::Proceed
    }

    /// Disconnect the servers this app connected, then close the window. false if there are none.
    fn disconnect_all_then_close(self: &Rc<Self>) -> bool {
        let live: Vec<RemoteInfo> = remote::connected_servers().into_iter().map(|(_, _, i)| i).collect();
        let servers: Vec<RemoteInfo> = self
            .my_servers
            .borrow()
            .iter()
            .filter(|s| live.iter().any(|i| remote::same_server(Some(s), Some(i))))
            .cloned()
            .collect();
        if servers.is_empty() {
            return false;
        }
        self.save_config(); // remember tabs before the panels leave the remote folders
        self.closing.set(true);
        for p in self.all_panels() {
            if remote::remote_info(&p.path()).is_some() {
                p.stop_watching();
            }
        }
        self.window.set_visible(false);
        let pending = Rc::new(Cell::new(servers.len() as i64));
        let finish = {
            let w = Rc::downgrade(self);
            let pending = pending.clone();
            move || {
                if pending.get() >= 0 {
                    pending.set(-1);
                    if let Some(w) = w.upgrade() {
                        w.window.close();
                    }
                }
            }
        };
        for s in &servers {
            let pending = pending.clone();
            let finish = finish.clone();
            remote::disconnect(None, s, move |_| {
                pending.set(pending.get() - 1);
                if pending.get() == 0 {
                    finish();
                }
            });
        }
        glib::timeout_add_local_once(std::time::Duration::from_secs(5), finish); // don't hang on an unreachable server
        true
    }

    pub fn save_config(&self) {
        let mut c = self.config.borrow_mut();
        for side in 0..2 {
            let nb = &self.notebooks[side];
            let panels = self.panels[side].borrow();
            let mut ordered: Vec<&Rc<Panel>> = panels.iter().collect();
            ordered.sort_by_key(|p| nb.page_num(&p.root).unwrap_or(u32::MAX));
            c.tabs[side] = ordered
                .iter()
                .map(|p| {
                    let st = p.st.borrow();
                    crate::config::Tab { path: disp(&st.path), sort: st.sort_key.clone(), rev: st.sort_rev }
                })
                .collect();
            c.current_tab[side] = nb.current_page().unwrap_or(0) as usize;
        }
        c.active_side = self.active_side.get();
        if self.window.is_visible() {
            c.maximized = self.window.is_maximized();
            if !c.maximized {
                let (w, h) = self.window.default_size();
                if w > 0 && h > 0 {
                    c.window_size = (w, h);
                }
            }
            let width = self.paned.width();
            if width > 0 {
                c.pane_ratio = self.paned.position() as f64 / width as f64;
            }
        } else if self.hidden_to_tray.get() {
            c.maximized = self.was_maximized.get(); // quit from the tray
        }
        c.save();
    }
}
