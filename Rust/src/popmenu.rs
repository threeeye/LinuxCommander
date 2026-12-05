// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! Menus built on the fly (drives, hotlist, folder menu): a popover with menu-like buttons.
//! Unlike a model-based menu these can show icons, check marks and bold entries, and tell
//! a left click from a right click.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

pub enum Icon<'a> {
    None,
    Name(&'a str),
    GIcon(gio::Icon),
}

pub struct PopMenu {
    pub popover: gtk::Popover,
    list: gtk::Box,
    items: Rc<RefCell<Vec<gtk::Button>>>,
}

impl PopMenu {
    pub fn new() -> PopMenu {
        let popover = gtk::Popover::new();
        popover.set_has_arrow(false);
        popover.add_css_class("menu");
        popover.add_css_class("lc-popmenu");
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let sw = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .max_content_height(700)
            .child(&list)
            .build();
        popover.set_child(Some(&sw));
        let items: Rc<RefCell<Vec<gtk::Button>>> = Rc::new(RefCell::new(vec![]));
        // ↑/↓ move between entries, Home/End jump to the first/last one
        let keys = gtk::EventControllerKey::new();
        let it = items.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            let items = it.borrow();
            if items.is_empty() {
                return glib::Propagation::Proceed;
            }
            let cur = items.iter().position(|b| b.has_focus());
            let n = items.len();
            let next = match key {
                gdk::Key::Down => Some(cur.map_or(0, |i| (i + 1) % n)),
                gdk::Key::Up => Some(cur.map_or(n - 1, |i| (i + n - 1) % n)),
                gdk::Key::Home => Some(0),
                gdk::Key::End => Some(n - 1),
                _ => None,
            };
            match next {
                Some(i) => {
                    items[i].grab_focus();
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });
        popover.add_controller(keys);
        PopMenu { popover, list, items }
    }

    pub fn heading(&self, text: &str) {
        let l = gtk::Label::new(Some(text));
        l.set_xalign(0.0);
        l.add_css_class("lc-menu-heading");
        l.add_css_class("dim-label");
        self.list.append(&l);
    }

    pub fn separator(&self) {
        let s = gtk::Separator::new(gtk::Orientation::Horizontal);
        s.set_margin_top(3);
        s.set_margin_bottom(3);
        self.list.append(&s);
    }

    /// Add an entry. checked: Some(true/false) reserves room for a check mark.
    pub fn item<F: Fn() + 'static>(
        &self,
        label: &str,
        icon: Icon,
        checked: Option<bool>,
        bold: bool,
        on_activate: F,
    ) -> gtk::Button {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        if let Some(c) = checked {
            let img = gtk::Image::from_icon_name("object-select-symbolic");
            img.set_opacity(if c { 1.0 } else { 0.0 });
            row.append(&img);
        }
        match icon {
            Icon::None => {}
            Icon::Name(n) => row.append(&gtk::Image::from_icon_name(n)),
            Icon::GIcon(g) => row.append(&gtk::Image::from_gicon(&g)),
        }
        let l = gtk::Label::new(None);
        l.set_xalign(0.0);
        l.set_hexpand(true);
        if bold {
            l.set_markup(&format!("<b>{}</b>", glib::markup_escape_text(label)));
        } else {
            l.set_text(label);
        }
        row.append(&l);
        let b = gtk::Button::builder().child(&row).has_frame(false).build();
        b.add_css_class("lc-menuitem");
        let pop = self.popover.downgrade();
        b.connect_clicked(move |_| {
            if let Some(p) = pop.upgrade() {
                p.popdown();
            }
            on_activate();
        });
        self.list.append(&b);
        self.items.borrow_mut().push(b.clone());
        b
    }

    /// Run f on a right click on this entry (and close the menu) instead of activating it.
    pub fn on_right_click<F: Fn() + 'static>(&self, button: &gtk::Button, f: F) {
        let g = gtk::GestureClick::builder().button(3).build();
        let pop = self.popover.downgrade();
        g.connect_released(move |g, _, _, _| {
            g.set_state(gtk::EventSequenceState::Claimed);
            if let Some(p) = pop.upgrade() {
                p.popdown();
            }
            f();
        });
        button.add_controller(g);
    }

    fn attach(&self, parent: &impl IsA<gtk::Widget>) {
        self.popover.set_parent(parent);
        // free the popover once it is closed
        self.popover.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
    }

    /// Show below the widget, left-aligned.
    pub fn popup_below(&self, widget: &impl IsA<gtk::Widget>) {
        self.attach(widget);
        self.popover.set_position(gtk::PositionType::Bottom);
        self.popover.set_halign(gtk::Align::Start);
        let h = widget.as_ref().height();
        self.popover.set_pointing_to(Some(&gdk::Rectangle::new(0, 0, 1, h)));
        self.popover.popup();
        if let Some(first) = self.items.borrow().first() {
            first.grab_focus();
        }
    }
}
