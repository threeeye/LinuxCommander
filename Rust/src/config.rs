// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! Persistent settings stored as JSON in ~/.config/linuxcommander/config.json.
//! The format is the same as the Python version's, so both read the same settings.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::util::home;

pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"));
    base.join("linuxcommander")
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.json")
}

#[derive(Clone, Debug)]
pub struct Tab {
    pub path: String,
    pub sort: String,
    pub rev: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HotEntry {
    /// Custom name, or "" to show the folder's own name.
    pub name: String,
    /// A local path or an sftp:// URI.
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Site {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub path: String,
    /// Not saved: the site comes from ~/.ssh/config.
    pub ssh_config: bool,
    /// Not saved: the HostName given in ~/.ssh/config.
    pub hostname: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub colors: BTreeMap<String, String>,
    pub cursor_style: String,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub tabs: [Vec<Tab>; 2],
    pub current_tab: [usize; 2],
    pub active_side: usize,
    pub show_hidden: bool,
    pub window_size: (i32, i32),
    pub maximized: bool,
    pub pane_ratio: f64,
    pub hotlist: Vec<HotEntry>,
    pub cmd_history: Vec<String>,
    /// File list colors; a missing entry means "use the GTK theme's color".
    /// Keys: bg, fg, cursor_bg, cursor_fg, cursor_frame, marked_fg
    pub colors: BTreeMap<String, String>,
    /// "filled" (theme) or "frame" (outline only, like Total Commander)
    pub cursor_style: String,
    pub minimize_to_tray: bool,
    pub tray_always: bool,
    pub right_click_selects: bool,
    pub click_rename: bool,
    pub rename_select_stem: bool,
    pub mark_group_dirs: bool,
    /// "off" | "ctrl_alt" | "alt" | "letters"
    pub quick_search: String,
    pub themes: BTreeMap<String, Theme>,
    pub menu_show_parents: bool,
    pub menu_show_recent: bool,
    pub menu_show_bookmarks: bool,
    /// Saved SSH/SFTP sites. Passwords are never stored here.
    pub sites: Vec<Site>,
    pub show_ssh_config_hosts: bool,
    pub disconnect_on_exit: bool,
    /// Draw with the graphics card (loads the GPU drivers: about 100 MB more memory).
    pub gpu_rendering: bool,
}

/// Names of the on/off settings, for the Preferences window.
pub const BOOL_KEYS: &[&str] = &[
    "show_hidden",
    "minimize_to_tray",
    "tray_always",
    "right_click_selects",
    "click_rename",
    "rename_select_stem",
    "mark_group_dirs",
    "menu_show_parents",
    "menu_show_recent",
    "menu_show_bookmarks",
    "show_ssh_config_hosts",
    "disconnect_on_exit",
    "gpu_rendering",
];

impl Default for Config {
    fn default() -> Self {
        let home = home().to_string_lossy().into_owned();
        let tab = || vec![Tab { path: home.clone(), sort: "name".into(), rev: false }];
        Config {
            tabs: [tab(), tab()],
            current_tab: [0, 0],
            active_side: 0,
            show_hidden: false,
            window_size: (1200, 760),
            maximized: false,
            pane_ratio: 0.5,
            hotlist: vec![],
            cmd_history: vec![],
            colors: BTreeMap::new(),
            cursor_style: "filled".into(),
            minimize_to_tray: false,
            tray_always: false,
            right_click_selects: false,
            click_rename: true,
            rename_select_stem: true,
            mark_group_dirs: false,
            quick_search: "ctrl_alt".into(),
            themes: BTreeMap::new(),
            menu_show_parents: true,
            menu_show_recent: true,
            menu_show_bookmarks: true,
            sites: vec![],
            show_ssh_config_hosts: true,
            disconnect_on_exit: true,
            gpu_rendering: false,
        }
    }
}

fn colors_from(v: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(Value::Object(m)) = v {
        for (k, v) in m {
            if let Some(s) = v.as_str().filter(|s| !s.is_empty()) {
                out.insert(k.clone(), s.to_string());
            }
        }
    }
    out
}

impl Config {
    pub fn bool_mut(&mut self, key: &str) -> Option<&mut bool> {
        Some(match key {
            "show_hidden" => &mut self.show_hidden,
            "minimize_to_tray" => &mut self.minimize_to_tray,
            "tray_always" => &mut self.tray_always,
            "right_click_selects" => &mut self.right_click_selects,
            "click_rename" => &mut self.click_rename,
            "rename_select_stem" => &mut self.rename_select_stem,
            "mark_group_dirs" => &mut self.mark_group_dirs,
            "menu_show_parents" => &mut self.menu_show_parents,
            "menu_show_recent" => &mut self.menu_show_recent,
            "menu_show_bookmarks" => &mut self.menu_show_bookmarks,
            "show_ssh_config_hosts" => &mut self.show_ssh_config_hosts,
            "disconnect_on_exit" => &mut self.disconnect_on_exit,
            "gpu_rendering" => &mut self.gpu_rendering,
            _ => return None,
        })
    }

    pub fn get_bool(&self, key: &str) -> bool {
        match key {
            "show_hidden" => self.show_hidden,
            "minimize_to_tray" => self.minimize_to_tray,
            "tray_always" => self.tray_always,
            "right_click_selects" => self.right_click_selects,
            "click_rename" => self.click_rename,
            "rename_select_stem" => self.rename_select_stem,
            "mark_group_dirs" => self.mark_group_dirs,
            "menu_show_parents" => self.menu_show_parents,
            "menu_show_recent" => self.menu_show_recent,
            "menu_show_bookmarks" => self.menu_show_bookmarks,
            "show_ssh_config_hosts" => self.show_ssh_config_hosts,
            "disconnect_on_exit" => self.disconnect_on_exit,
            "gpu_rendering" => self.gpu_rendering,
            _ => false,
        }
    }

    pub fn load() -> Config {
        let mut cfg = Config::default();
        let data: Value = std::fs::read_to_string(config_file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Value::Null);
        let Value::Object(m) = data else { return cfg };

        for key in BOOL_KEYS {
            if let Some(b) = m.get(*key).and_then(Value::as_bool) {
                *cfg.bool_mut(key).unwrap() = b;
            }
        }
        if let Some(b) = m.get("maximized").and_then(Value::as_bool) {
            cfg.maximized = b;
        }
        if let Some(Value::Array(sides)) = m.get("tabs")
            && sides.len() == 2
        {
            let mut tabs: [Vec<Tab>; 2] = [vec![], vec![]];
            for (side, list) in sides.iter().enumerate() {
                for t in list.as_array().into_iter().flatten() {
                    if let Some(path) = t.get("path").and_then(Value::as_str) {
                        tabs[side].push(Tab {
                            path: path.to_string(),
                            sort: t.get("sort").and_then(Value::as_str).unwrap_or("name").to_string(),
                            rev: t.get("rev").and_then(Value::as_bool).unwrap_or(false),
                        });
                    }
                }
            }
            if tabs.iter().all(|t| !t.is_empty()) {
                cfg.tabs = tabs;
            }
        }
        if let Some(Value::Array(ct)) = m.get("current_tab")
            && ct.len() == 2
        {
            cfg.current_tab = [ct[0].as_u64().unwrap_or(0) as usize, ct[1].as_u64().unwrap_or(0) as usize];
        }
        if let Some(s) = m.get("active_side").and_then(Value::as_u64) {
            cfg.active_side = if s == 1 { 1 } else { 0 };
        }
        if let Some(Value::Array(ws)) = m.get("window_size")
            && let (Some(w), Some(h)) = (ws.first().and_then(Value::as_i64), ws.get(1).and_then(Value::as_i64))
        {
            cfg.window_size = (w.clamp(300, 10000) as i32, h.clamp(200, 10000) as i32);
        }
        if let Some(r) = m.get("pane_ratio").and_then(Value::as_f64) {
            cfg.pane_ratio = r;
        }
        for e in m.get("hotlist").and_then(Value::as_array).into_iter().flatten() {
            match e {
                Value::String(p) => cfg.hotlist.push(HotEntry { name: String::new(), path: p.clone() }),
                Value::Object(o) => {
                    if let Some(p) = o.get("path").and_then(Value::as_str) {
                        let name = o.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                        cfg.hotlist.push(HotEntry { name, path: p.to_string() });
                    }
                }
                _ => {}
            }
        }
        cfg.cmd_history = m
            .get("cmd_history")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(String::from))
            .collect();
        cfg.colors = colors_from(m.get("colors"));
        if let Some(s) = m.get("cursor_style").and_then(Value::as_str)
            && (s == "filled" || s == "frame")
        {
            cfg.cursor_style = s.to_string();
        }
        if let Some(s) = m.get("quick_search").and_then(Value::as_str)
            && ["off", "ctrl_alt", "alt", "letters"].contains(&s)
        {
            cfg.quick_search = s.to_string();
        }
        if let Some(Value::Object(themes)) = m.get("themes") {
            for (name, t) in themes {
                if t.is_object() {
                    cfg.themes.insert(
                        name.clone(),
                        Theme {
                            colors: colors_from(t.get("colors")),
                            cursor_style: t.get("cursor_style").and_then(Value::as_str).unwrap_or("filled").to_string(),
                        },
                    );
                }
            }
        }
        for s in m.get("sites").and_then(Value::as_array).into_iter().flatten() {
            let host = s.get("host").and_then(Value::as_str).unwrap_or("").trim().to_string();
            if host.is_empty() {
                continue;
            }
            let port = match s.get("port") {
                Some(Value::Number(n)) => n.as_i64().unwrap_or(22),
                Some(Value::String(p)) => p.trim().parse().unwrap_or(22),
                _ => 22,
            };
            let text = |k: &str| s.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            cfg.sites.push(Site {
                name: text("name"),
                host,
                port: if (1..65536).contains(&port) { port as u16 } else { 22 },
                user: text("user"),
                path: text("path"),
                ..Default::default()
            });
        }
        cfg
    }

    fn to_json(&self) -> Value {
        let mut m = Map::new();
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .map(|side| {
                Value::Array(side.iter().map(|t| json!({"path": t.path, "sort": t.sort, "rev": t.rev})).collect())
            })
            .collect();
        m.insert("tabs".into(), Value::Array(tabs));
        m.insert("current_tab".into(), json!(self.current_tab));
        m.insert("active_side".into(), json!(self.active_side));
        m.insert("window_size".into(), json!([self.window_size.0, self.window_size.1]));
        m.insert("maximized".into(), json!(self.maximized));
        m.insert("pane_ratio".into(), json!(self.pane_ratio));
        m.insert(
            "hotlist".into(),
            Value::Array(self.hotlist.iter().map(|e| json!({"name": e.name, "path": e.path})).collect()),
        );
        m.insert("cmd_history".into(), json!(self.cmd_history));
        m.insert("colors".into(), json!(self.colors));
        m.insert("cursor_style".into(), json!(self.cursor_style));
        m.insert("quick_search".into(), json!(self.quick_search));
        let themes: Map<String, Value> = self
            .themes
            .iter()
            .map(|(k, t)| (k.clone(), json!({"colors": t.colors, "cursor_style": t.cursor_style})))
            .collect();
        m.insert("themes".into(), Value::Object(themes));
        m.insert(
            "sites".into(),
            Value::Array(
                self.sites
                    .iter()
                    .map(|s| json!({"name": s.name, "host": s.host, "port": s.port, "user": s.user, "path": s.path}))
                    .collect(),
            ),
        );
        for key in BOOL_KEYS {
            m.insert((*key).into(), json!(self.get_bool(key)));
        }
        Value::Object(m)
    }

    /// Write the settings, readable by the owner only (600): the file lists servers, user names and folders.
    pub fn save(&self) {
        let result = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(config_dir())?;
            let file = config_file();
            let tmp = file.with_extension("json.tmp");
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
            // also if a stale .tmp with other permissions was left behind
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            f.write_all(serde_json::to_string_pretty(&self.to_json())?.as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, &file)
        })();
        if let Err(e) = result {
            eprintln!("linux-commander: could not save config: {e}");
        }
    }
}
