// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! SSH / SFTP site manager window (like WinSCP's Login window).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use crate::config::Site;
use crate::dialogs::{self, Dialog};
use crate::remote::{site_label, site_uri, ssh_config_hosts};
use crate::window::Win;

const AUTH_NOTE: &str = "Keys, ssh-agent and ~/.ssh/config are used automatically. If the server asks for a \
                         password, you'll be asked when connecting and can choose to remember it in the system keyring.";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Site,
    SshCfg,
}

struct SiteManager {
    win: Rc<Win>,
    dialog: Dialog,
    sites: RefCell<Vec<Site>>,
    cfg_hosts: Vec<Site>,
    /// The selected entry; None = a new, unsaved site.
    current: Cell<Option<(Kind, usize)>>,
    /// List rows: None for headings.
    row_keys: RefCell<Vec<Option<(Kind, usize)>>>,
    loading: Cell<bool>,
    list: gtk::ListBox,
    del_btn: gtk::Button,
    save_btn: gtk::Button,
    connect_btn: gtk::Button,
    e_name: gtk::Entry,
    e_host: gtk::Entry,
    e_port: gtk::SpinButton,
    e_user: gtk::Entry,
    e_path: gtk::Entry,
    uri_label: gtk::Label,
    origin_label: gtk::Label,
    on_connect: RefCell<Option<Box<dyn FnOnce(Site)>>>,
}

/// Show the site manager; on_connect gets the site to connect to.
pub fn show<F: FnOnce(Site) + 'static>(win: &Rc<Win>, on_connect: F) {
    let (sites, show_cfg) = {
        let c = win.config.borrow();
        (c.sites.clone(), c.show_ssh_config_hosts)
    };
    let dialog = Dialog::new(Some(win.parent()), "SSH / SFTP Connections");
    dialog.window.set_resizable(true);
    dialog.window.set_default_size(720, 420);
    let entry = |placeholder: &str| {
        gtk::Entry::builder().placeholder_text(placeholder).activates_default(true).hexpand(true).build()
    };
    let sm = Rc::new(SiteManager {
        win: win.clone(),
        sites: RefCell::new(sites),
        cfg_hosts: if show_cfg { ssh_config_hosts() } else { vec![] },
        current: Cell::new(None),
        row_keys: RefCell::new(vec![]),
        loading: Cell::new(false),
        list: gtk::ListBox::new(),
        del_btn: gtk::Button::with_mnemonic("_Delete"),
        save_btn: gtk::Button::with_mnemonic("_Save"),
        connect_btn: gtk::Button::with_mnemonic("C_onnect"),
        e_name: entry("(optional) e.g. Web server"),
        e_host: entry("host name, IP address or ~/.ssh/config alias"),
        e_port: gtk::SpinButton::with_range(1.0, 65535.0, 1.0),
        e_user: entry("(optional) default: from ~/.ssh/config or your user name"),
        e_path: entry("(optional) e.g. /var/www — default: /"),
        uri_label: gtk::Label::new(None),
        origin_label: gtk::Label::new(None),
        on_connect: RefCell::new(Some(Box::new(on_connect))),
        dialog,
    });
    sm.build();
}

impl SiteManager {
    fn build(self: &Rc<Self>) {
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        body.set_vexpand(true);
        self.dialog.content.append(&body);

        // --- left: site list
        let left = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let sw =
            gtk::ScrolledWindow::builder().child(&self.list).vexpand(true).has_frame(true).width_request(230).build();
        left.append(&sw);
        let bb = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bb.set_homogeneous(true);
        let new_btn = gtk::Button::with_mnemonic("_New Site");
        bb.append(&new_btn);
        bb.append(&self.del_btn);
        left.append(&bb);
        body.append(&left);
        let s = Rc::downgrade(self);
        new_btn.connect_clicked(move |_| {
            if let Some(s) = s.upgrade() {
                s.new_site();
            }
        });
        let s = Rc::downgrade(self);
        self.del_btn.connect_clicked(move |_| {
            if let Some(s) = s.upgrade() {
                s.delete_site();
            }
        });
        let s = Rc::downgrade(self);
        self.list.connect_row_selected(move |_, row| {
            if let (Some(s), Some(row)) = (s.upgrade(), row) {
                s.on_select(row.index() as usize);
            }
        });
        let s = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, _| {
            if let Some(s) = s.upgrade() {
                s.do_connect();
            }
        });

        // --- right: site form
        let grid = gtk::Grid::builder().row_spacing(8).column_spacing(10).hexpand(true).build();
        self.e_port.set_value(22.0);
        self.e_port.set_activates_default(true);
        self.e_port.set_halign(gtk::Align::Start);
        let rows: [(&str, gtk::Widget); 5] = [
            ("Site _name:", self.e_name.clone().upcast()),
            ("_Host:", self.e_host.clone().upcast()),
            ("_Port:", self.e_port.clone().upcast()),
            ("_User name:", self.e_user.clone().upcast()),
            ("_Remote folder:", self.e_path.clone().upcast()),
        ];
        for (i, (label, w)) in rows.iter().enumerate() {
            let lab = gtk::Label::with_mnemonic(label);
            lab.set_xalign(1.0);
            lab.set_mnemonic_widget(Some(w));
            grid.attach(&lab, 0, i as i32, 1, 1);
            grid.attach(w, 1, i as i32, 1, 1);
        }
        for e in [&self.e_name, &self.e_host, &self.e_user, &self.e_path] {
            let s = Rc::downgrade(self);
            e.connect_changed(move |_| {
                if let Some(s) = s.upgrade() {
                    s.on_form_changed();
                }
            });
        }
        let s = Rc::downgrade(self);
        self.e_port.connect_value_changed(move |_| {
            if let Some(s) = s.upgrade() {
                s.on_form_changed();
            }
        });
        self.uri_label.set_xalign(0.0);
        self.uri_label.set_selectable(true);
        self.uri_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        self.uri_label.add_css_class("dim-label");
        grid.attach(&self.uri_label, 1, 5, 1, 1);
        let note = dialogs::note_label(AUTH_NOTE);
        note.set_max_width_chars(50);
        grid.attach(&note, 0, 6, 2, 1);
        self.origin_label.set_xalign(0.0);
        self.origin_label.set_wrap(true);
        grid.attach(&self.origin_label, 0, 7, 2, 1);
        body.append(&grid);

        let close = self.dialog.add_button("_Close", false);
        self.dialog.buttons.append(&self.save_btn);
        self.connect_btn.add_css_class("suggested-action");
        self.dialog.buttons.append(&self.connect_btn);
        self.dialog.window.set_default_widget(Some(&self.connect_btn));
        let w = self.dialog.window.clone();
        close.connect_clicked(move |_| w.close());
        let s = Rc::downgrade(self);
        self.save_btn.connect_clicked(move |_| {
            if let Some(s) = s.upgrade() {
                s.save_current();
            }
        });
        let s = Rc::downgrade(self);
        self.connect_btn.connect_clicked(move |_| {
            if let Some(s) = s.upgrade() {
                s.do_connect();
            }
        });
        // the window owns this manager until it closes
        let keep = RefCell::new(Some(self.clone()));
        self.dialog.window.connect_destroy(move |_| {
            keep.borrow_mut().take();
        });

        self.fill_list(None);
        self.dialog.present();
        // select the first entry, or start a new site when there is nothing yet
        let first = self.row_keys.borrow().iter().position(Option::is_some);
        match first.and_then(|i| self.list.row_at_index(i as i32)) {
            Some(row) => self.list.select_row(Some(&row)),
            None => self.new_site(),
        }
    }

    fn heading(&self, text: &str) {
        let l = gtk::Label::new(None);
        l.set_xalign(0.0);
        l.set_markup(&format!("<b>{}</b>", glib::markup_escape_text(text)));
        l.set_margin_start(6);
        l.set_margin_top(4);
        let row = gtk::ListBoxRow::new();
        row.set_child(Some(&l));
        row.set_selectable(false);
        row.set_activatable(false);
        self.list.append(&row);
        self.row_keys.borrow_mut().push(None);
    }

    fn entry_row(&self, text: &str, key: (Kind, usize)) {
        let l = gtk::Label::new(Some(text));
        l.set_xalign(0.0);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        l.set_margin_start(18);
        l.set_margin_top(2);
        l.set_margin_bottom(2);
        self.list.append(&l);
        self.row_keys.borrow_mut().push(Some(key));
    }

    fn fill_list(&self, select: Option<(Kind, usize)>) {
        self.loading.set(true);
        self.list.remove_all();
        self.row_keys.borrow_mut().clear();
        let sites = self.sites.borrow().clone();
        if !sites.is_empty() {
            self.heading("Saved sites");
            for (i, s) in sites.iter().enumerate() {
                self.entry_row(&site_label(s), (Kind::Site, i));
            }
        }
        if !self.cfg_hosts.is_empty() {
            self.heading("From ~/.ssh/config");
            for (i, s) in self.cfg_hosts.iter().enumerate() {
                let extra = if s.hostname.is_empty() { String::new() } else { format!("  ({})", s.hostname) };
                self.entry_row(&format!("{}{extra}", s.name), (Kind::SshCfg, i));
            }
        }
        self.loading.set(false);
        if let Some(sel) = select {
            let idx = self.row_keys.borrow().iter().position(|k| *k == Some(sel));
            if let Some(row) = idx.and_then(|i| self.list.row_at_index(i as i32)) {
                self.list.select_row(Some(&row));
            }
        }
    }

    fn on_select(&self, index: usize) {
        if self.loading.get() {
            return;
        }
        let Some(Some((kind, i))) = self.row_keys.borrow().get(index).copied() else { return };
        let site = match kind {
            Kind::Site => self.sites.borrow()[i].clone(),
            Kind::SshCfg => self.cfg_hosts[i].clone(),
        };
        self.current.set(Some((kind, i)));
        self.load_form(&site);
        self.del_btn.set_sensitive(kind == Kind::Site);
        if kind == Kind::SshCfg {
            self.origin_label.set_markup(
                "<small>This host comes from ~/.ssh/config. Its host name, user and key are taken from there. \
                 <i>Save</i> stores a copy as your own site.</small>",
            );
        } else {
            self.origin_label.set_text("");
        }
    }

    fn load_form(&self, site: &Site) {
        self.loading.set(true);
        self.e_name.set_text(if site.ssh_config { "" } else { &site.name });
        self.e_host.set_text(&site.host);
        self.e_port.set_value(if site.port == 0 { 22.0 } else { site.port as f64 });
        self.e_user.set_text(&site.user);
        self.e_path.set_text(&site.path);
        self.loading.set(false);
        self.on_form_changed();
    }

    fn form_site(&self) -> Site {
        self.e_port.update();
        Site {
            name: self.e_name.text().trim().to_string(),
            host: self.e_host.text().trim().to_string(),
            port: self.e_port.value() as u16,
            user: self.e_user.text().trim().to_string(),
            path: self.e_path.text().trim().to_string(),
            ..Default::default()
        }
    }

    fn on_form_changed(&self) {
        if self.loading.get() {
            return;
        }
        let site = self.form_site();
        let ok = !site.host.is_empty();
        self.connect_btn.set_sensitive(ok);
        self.save_btn.set_sensitive(ok);
        self.uri_label.set_text(&if ok { site_uri(&site) } else { String::new() });
    }

    fn new_site(&self) {
        self.list.unselect_all();
        self.current.set(None);
        self.del_btn.set_sensitive(false);
        self.origin_label.set_text("");
        self.load_form(&Site { port: 22, ..Default::default() });
        self.e_host.grab_focus();
    }

    fn delete_site(self: &Rc<Self>) {
        let Some((Kind::Site, i)) = self.current.get() else { return };
        let label = site_label(&self.sites.borrow()[i]);
        let s = Rc::downgrade(self);
        dialogs::confirm(&self.dialog.window, &format!("Delete the site “{label}”?"), "_Delete", None, move || {
            let Some(s) = s.upgrade() else { return };
            s.sites.borrow_mut().remove(i);
            s.store_sites();
            s.fill_list(None);
            s.new_site();
        });
    }

    /// Store the form as a saved site (updating the selected one).
    fn save_current(&self) {
        let site = self.form_site();
        if site.host.is_empty() {
            return;
        }
        let idx = match self.current.get() {
            Some((Kind::Site, i)) => {
                self.sites.borrow_mut()[i] = site;
                i
            }
            _ => {
                self.sites.borrow_mut().push(site);
                self.sites.borrow().len() - 1
            }
        };
        self.store_sites();
        self.fill_list(Some((Kind::Site, idx)));
    }

    fn store_sites(&self) {
        self.win.config.borrow_mut().sites = self.sites.borrow().clone();
        self.win.save_config();
    }

    fn do_connect(&self) {
        let site = self.form_site();
        if site.host.is_empty() {
            return;
        }
        let cb = self.on_connect.borrow_mut().take();
        self.dialog.window.close();
        if let Some(cb) = cb {
            cb(site);
        }
    }
}
