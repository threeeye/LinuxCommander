// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! SSH / SFTP connections, WinSCP style.
//!
//! Connections go through GVFS (the same SFTP backend Nemo's "Connect to Server" uses). GVFS also exposes
//! every connected server as a normal folder under $XDG_RUNTIME_DIR/gvfs, so once a server is connected the
//! panels, copy/move, the viewer and the editor all work on it with ordinary file paths. Authentication is
//! done by the system's own ssh: keys, ssh-agent and ~/.ssh/config all apply. Passwords are asked for by
//! GTK's standard dialog, which can remember them in the GNOME keyring; this app never stores passwords.

use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gio, glib};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

use crate::config::Site;
use crate::util::home;

const USER_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
const PATH_SET: &AsciiSet = &USER_SET.remove(b'/');

#[derive(Clone, Debug, PartialEq)]
pub struct RemoteInfo {
    pub host: String,
    pub user: String,
    pub port: u16,
    /// The folder's path on the server.
    pub remote: String,
    /// The local GVFS folder of the server's "/".
    pub root: PathBuf,
}

pub fn gvfs_root() -> PathBuf {
    glib::user_runtime_dir().join("gvfs")
}

pub fn unquote(s: &str) -> String {
    percent_decode_str(s).decode_utf8_lossy().into_owned()
}

fn quote_path(s: &str) -> String {
    utf8_percent_encode(s, PATH_SET).to_string()
}

fn quote_user(s: &str) -> String {
    utf8_percent_encode(s, USER_SET).to_string()
}

fn bracket_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_string() }
}

// ---------------------------------------------------------------- sites

pub fn site_label(site: &Site) -> String {
    if !site.name.is_empty() {
        return site.name.clone();
    }
    if site.user.is_empty() { site.host.clone() } else { format!("{}@{}", site.user, site.host) }
}

/// sftp://user@host:port/folder for a saved site.
pub fn site_uri(site: &Site) -> String {
    let host = bracket_host(site.host.trim());
    let user = site.user.trim();
    let auth = if user.is_empty() { String::new() } else { format!("{}@", quote_user(user)) };
    let port = if site.port != 22 && site.port != 0 { format!(":{}", site.port) } else { String::new() };
    let mut folder = site.path.trim().to_string();
    if !folder.is_empty() && !folder.starts_with('/') {
        folder.insert(0, '/'); // GVFS paths are absolute; "~" is not understood
    }
    if folder.is_empty() {
        folder.push('/');
    }
    format!("sftp://{auth}{host}{port}{}", quote_path(&folder))
}

/// "ssh://…" -> "sftp://…". None if text isn't an SFTP/SSH URI.
pub fn normalize_uri(text: &str) -> Option<String> {
    let text = text.trim();
    let (scheme, rest) = text.split_once("://")?;
    let mut chars = scheme.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    if !first_ok || !chars.all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)) {
        return None;
    }
    if !matches!(scheme.to_ascii_lowercase().as_str(), "sftp" | "ssh") {
        return None;
    }
    let mut rest = rest.to_string();
    if !rest.contains('/') {
        rest.push('/');
    }
    Some(format!("sftp://{rest}"))
}

/// Host aliases from ~/.ssh/config (without wildcards), so they appear in the site list.
pub fn ssh_config_hosts() -> Vec<Site> {
    let Ok(text) = std::fs::read_to_string(home().join(".ssh").join("config")) else { return vec![] };
    let mut hosts: Vec<Site> = vec![];
    let mut cur: Vec<usize> = vec![];
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let split = line.find(|c: char| c == '=' || c.is_whitespace());
        let Some(i) = split else { continue };
        let key = line[..i].to_ascii_lowercase();
        let value = line[i..].trim_start_matches(|c: char| c == '=' || c.is_whitespace()).trim();
        match key.as_str() {
            "match" => cur.clear(),
            "host" => {
                cur.clear();
                for alias in value.split_whitespace() {
                    if !alias.contains(['*', '?', '!']) {
                        hosts.push(Site {
                            name: alias.into(),
                            host: alias.into(),
                            port: 22,
                            ssh_config: true,
                            ..Default::default()
                        });
                        cur.push(hosts.len() - 1);
                    }
                }
            }
            "hostname" => {
                for &i in &cur {
                    hosts[i].hostname = value.to_string();
                }
            }
            _ => {}
        }
    }
    hosts
}

// ---------------------------------------------------------------- remote paths

/// For a folder inside a connected (or once connected) SFTP server, its server and path there.
pub fn remote_info(path: &Path) -> Option<RemoteInfo> {
    let root = gvfs_root();
    let rel = path.strip_prefix(&root).ok()?;
    let rel = rel.to_str()?;
    if rel.is_empty() {
        return None;
    }
    let (top, rest) = rel.split_once('/').unwrap_or((rel, ""));
    let spec = top.strip_prefix("sftp:")?;
    let mut info =
        RemoteInfo { host: String::new(), user: String::new(), port: 22, remote: String::new(), root: root.join(top) };
    for kv in spec.split(',') {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        let v = unquote(v);
        match k {
            "host" => info.host = v,
            "user" => info.user = v,
            "port" => info.port = v.parse().unwrap_or(22),
            _ => {}
        }
    }
    if info.host.is_empty() {
        return None;
    }
    info.remote = format!("/{rest}");
    Some(info)
}

pub fn info_uri(info: &RemoteInfo, remote: Option<&str>) -> String {
    let host = bracket_host(&info.host);
    let auth = if info.user.is_empty() { String::new() } else { format!("{}@", quote_user(&info.user)) };
    let port = if info.port != 22 { format!(":{}", info.port) } else { String::new() };
    format!("sftp://{auth}{host}{port}{}", quote_path(remote.unwrap_or(&info.remote)))
}

/// What the path bar shows: sftp://user@host/folder for remote folders, the path itself otherwise.
pub fn pretty_path(path: &str) -> String {
    if let Some(uri) = normalize_uri(path) {
        return unquote(&uri);
    }
    match remote_info(Path::new(path)) {
        None => path.to_string(),
        Some(info) => {
            let auth = if info.user.is_empty() { String::new() } else { format!("{}@", info.user) };
            let port = if info.port != 22 { format!(":{}", info.port) } else { String::new() };
            format!("sftp://{auth}{}{port}{}", info.host, info.remote)
        }
    }
}

pub fn server_label(info: &RemoteInfo) -> String {
    if info.user.is_empty() { info.host.clone() } else { format!("{}@{}", info.user, info.host) }
}

pub fn same_server(a: Option<&RemoteInfo>, b: Option<&RemoteInfo>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.host == b.host && a.user == b.user && a.port == b.port,
        _ => false,
    }
}

/// Like Python's os.path.normpath for absolute paths.
pub fn normpath(p: &str) -> String {
    let mut parts: Vec<&str> = vec![];
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    if p.starts_with('/') || p.is_empty() { format!("/{}", parts.join("/")) } else { parts.join("/") }
}

pub fn expand_user(text: &str) -> String {
    if text == "~" {
        return crate::util::home_str();
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return format!("{}/{rest}", crate::util::home_str());
    }
    text.to_string()
}

/// How a folder is kept in the hotlist: remote folders as sftp:// URIs (they still work after the
/// server was disconnected), local folders as normalized paths.
pub fn storable_path(text: &str) -> String {
    if let Some(uri) = normalize_uri(text) {
        return uri;
    }
    let path = normpath(&expand_user(text));
    match remote_info(Path::new(&path)) {
        Some(info) => info_uri(&info, None),
        None => path,
    }
}

/// Is the hotlist/bookmark entry `stored` (a path or sftp:// URI) the folder `path`?
pub fn same_folder(stored: &str, path: &Path) -> bool {
    if stored.is_empty() || path.as_os_str().is_empty() {
        return false;
    }
    let Some(uri) = normalize_uri(stored) else {
        return Path::new(&normpath(&expand_user(stored))) == path;
    };
    let Some(info) = remote_info(path) else { return false };
    let Ok(u) = url::Url::parse(&uri) else { return false };
    let remote_path = normpath(&unquote(u.path()));
    let host = u.host_str().unwrap_or("").trim_matches(|c| c == '[' || c == ']').to_lowercase();
    let user = unquote(u.username());
    host == info.host.to_lowercase()
        && (user.is_empty() || user == info.user)
        && u.port().unwrap_or(22) == info.port
        && remote_path == normpath(&info.remote)
}

// ---------------------------------------------------------------- connect / disconnect

/// Connect (mount) uri, then call done(local path, error, new). On success local path is the folder under
/// the GVFS mount for uri, and new is false when the server was already connected (by us earlier, or by
/// another program such as Nemo). An empty error means the user cancelled.
pub fn connect<F>(parent: &gtk::Window, uri: &str, done: F)
where
    F: FnOnce(Option<PathBuf>, Option<String>, bool) + 'static,
{
    let file = gio::File::for_uri(uri);
    let already = file.find_enclosing_mount(gio::Cancellable::NONE).is_ok();
    let op = gtk::MountOperation::new(Some(parent));
    let f2 = file.clone();
    file.mount_enclosing_volume(gio::MountMountFlags::NONE, Some(&op), gio::Cancellable::NONE, move |res| {
        if let Err(e) = res {
            if e.matches(gio::IOErrorEnum::FailedHandled) {
                done(None, Some(String::new()), false); // the user cancelled the password dialog
                return;
            }
            if !e.matches(gio::IOErrorEnum::AlreadyMounted) {
                done(None, Some(e.message().to_string()), false);
                return;
            }
        }
        match f2.path() {
            Some(p) => done(Some(p), None, !already),
            None => done(
                None,
                Some(
                    "The server is connected, but no local folder is available for it.\n\
                     Make sure the gvfs-fuse package is installed."
                        .into(),
                ),
                false,
            ),
        }
    });
}

pub fn find_mount(info: &RemoteInfo) -> Option<gio::Mount> {
    gio::File::for_uri(&info_uri(info, Some("/"))).find_enclosing_mount(gio::Cancellable::NONE).ok()
}

/// Disconnect the server that info belongs to; done(error message or None).
pub fn disconnect<F>(parent: Option<&gtk::Window>, info: &RemoteInfo, done: F)
where
    F: FnOnce(Option<String>) + 'static,
{
    let Some(mount) = find_mount(info) else {
        done(None);
        return;
    };
    let op = gtk::MountOperation::new(parent);
    mount.unmount_with_operation(gio::MountUnmountFlags::NONE, Some(&op), gio::Cancellable::NONE, move |res| {
        done(res.err().map(|e| e.message().to_string()));
    });
}

/// (label, local root path, info) for every SFTP server currently connected.
pub fn connected_servers() -> Vec<(String, PathBuf, RemoteInfo)> {
    let mut out = vec![];
    for m in gio::VolumeMonitor::get().mounts() {
        let root = m.root();
        if root.uri_scheme().as_deref() != Some("sftp") {
            continue;
        }
        if let Some(path) = root.path()
            && let Some(info) = remote_info(&path)
        {
            out.push((m.name().to_string(), path, info));
        }
    }
    out
}

/// Shell command that opens an interactive ssh session in the remote folder.
pub fn ssh_terminal_command(info: &RemoteInfo) -> String {
    let mut argv = vec!["ssh".to_string(), "-t".into()];
    if info.port != 22 {
        argv.extend(["-p".into(), info.port.to_string()]);
    }
    argv.push(server_label(info));
    argv.push(format!("cd {} 2>/dev/null; exec \"$SHELL\" -l", crate::util::shell_quote(&info.remote)));
    argv.iter().map(|a| crate::util::shell_quote(a)).collect::<Vec<_>>().join(" ")
}
