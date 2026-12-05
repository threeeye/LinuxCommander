// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! System tray icon (StatusNotifierItem, which Cinnamon's tray applet shows).

use gtk::glib;
use ksni::blocking::TrayMethods;

#[derive(Clone, Copy, Debug)]
pub enum TrayMsg {
    Activate,
    Quit,
}

struct Item {
    tx: async_channel::Sender<TrayMsg>,
    icon_dir: String,
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        "linux-commander".into()
    }
    fn title(&self) -> String {
        crate::APP_NAME.into()
    }
    fn icon_name(&self) -> String {
        "linux-commander".into()
    }
    fn icon_theme_path(&self) -> String {
        self.icon_dir.clone()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: crate::APP_NAME.into(), ..Default::default() }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send_blocking(TrayMsg::Activate);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: "_Show / Hide".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send_blocking(TrayMsg::Activate);
                }),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "_Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send_blocking(TrayMsg::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub struct Tray {
    handle: ksni::blocking::Handle<Item>,
}

impl Tray {
    /// Show the icon; on_msg runs on the main thread for clicks and menu entries.
    pub fn start(on_msg: impl Fn(TrayMsg) + 'static) -> Option<Tray> {
        let (tx, rx) = async_channel::unbounded();
        let icon_dir = crate::icon_dir().join("hicolor/scalable/apps").to_string_lossy().into_owned();
        let handle = match (Item { tx, icon_dir }).spawn() {
            Ok(h) => h,
            Err(e) => {
                eprintln!("linux-commander: no system tray available: {e}");
                return None;
            }
        };
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                on_msg(msg);
            }
        });
        Some(Tray { handle })
    }

    pub fn stop(self) {
        self.handle.shutdown().wait();
    }
}
