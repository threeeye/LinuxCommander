// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! Small helpers shared by the rest of the app.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::config::HotEntry;
use crate::remote;

pub fn home() -> PathBuf {
    glib::home_dir()
}

pub fn home_str() -> String {
    home().to_string_lossy().into_owned()
}

/// A path as text for the user (non-UTF-8 bytes are replaced).
pub fn disp(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

pub fn base_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn human_size(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if v.abs() < 1024.0 || unit == "TB" {
            return if unit == "B" { format!("{} B", v as u64) } else { format!("{v:.1} {unit}") };
        }
        v /= 1024.0;
    }
    format!("{v:.1} PB")
}

/// 1234567 -> "1 234 567"
pub fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// "archive.tar.gz" -> ("archive.tar", "gz"); ".bashrc" -> (".bashrc", "")
pub fn split_ext(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    }
}

/// Natural, case-insensitive order: "file2" before "file10".
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let a = a.to_lowercase();
    let b = b.to_lowercase();
    let (mut ia, mut ib) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ia.peek().copied(), ib.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let mut da = String::new();
                while let Some(c) = ia.peek().copied().filter(char::is_ascii_digit) {
                    da.push(c);
                    ia.next();
                }
                let mut db = String::new();
                while let Some(c) = ib.peek().copied().filter(char::is_ascii_digit) {
                    db.push(c);
                    ib.next();
                }
                let ta = da.trim_start_matches('0');
                let tb = db.trim_start_matches('0');
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(ca), Some(cb)) => {
                if ca.is_ascii_digit() != cb.is_ascii_digit() {
                    // digits sort before letters, as in the Python version (int < str never compared there,
                    // but a digit run vs a text run compares the characters)
                    return ca.cmp(&cb);
                }
                let ord = ca.cmp(&cb);
                if ord != Ordering::Equal {
                    return ord;
                }
                ia.next();
                ib.next();
            }
        }
    }
}

/// "name (copy).ext", "name (copy 2).ext", … that doesn't exist yet.
pub fn unique_name(path: &Path) -> PathBuf {
    let dir = path.parent().unwrap_or(Path::new("/"));
    let base = base_name(path);
    let (stem, ext) = split_ext(&base, path.is_dir());
    let ext = if ext.is_empty() { String::new() } else { format!(".{ext}") };
    let mut n = 1;
    loop {
        let name = if n == 1 { format!("{stem} (copy){ext}") } else { format!("{stem} (copy {n}){ext}") };
        let cand = dir.join(name);
        if std::fs::symlink_metadata(&cand).is_err() {
            return cand;
        }
        n += 1;
    }
}

/// Total bytes and file count below path (symlinks are not followed).
pub fn tree_size(path: &Path, cancel: Option<&AtomicBool>) -> (u64, u64) {
    let Ok(md) = std::fs::symlink_metadata(path) else { return (0, 0) };
    if !md.is_dir() {
        return (md.len(), 1);
    }
    let (mut total, mut count) = (0u64, 0u64);
    let mut stack = vec![path.to_path_buf()];
    while let Some(d) = stack.pop() {
        if cancel.is_some_and(|c| c.load(AtomicOrdering::Relaxed)) {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(ft) if ft.is_dir() => stack.push(e.path()),
                Ok(_) => {
                    if let Ok(md) = e.metadata() {
                        total += md.len();
                        count += 1;
                    }
                }
                Err(_) => {}
            }
        }
    }
    (total, count)
}

/// "drwxr-xr-x" like ls / Python's stat.filemode.
pub fn filemode(mode: u32) -> String {
    let kind = match mode & libc::S_IFMT {
        libc::S_IFDIR => 'd',
        libc::S_IFLNK => 'l',
        libc::S_IFCHR => 'c',
        libc::S_IFBLK => 'b',
        libc::S_IFIFO => 'p',
        libc::S_IFSOCK => 's',
        _ => '-',
    };
    let mut s = String::with_capacity(10);
    s.push(kind);
    let bits = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    for (i, (bit, ch)) in bits.iter().enumerate() {
        let set = mode & bit != 0;
        let c = match i {
            2 if mode & 0o4000 != 0 => {
                if set {
                    's'
                } else {
                    'S'
                }
            }
            5 if mode & 0o2000 != 0 => {
                if set {
                    's'
                } else {
                    'S'
                }
            }
            8 if mode & 0o1000 != 0 => {
                if set {
                    't'
                } else {
                    'T'
                }
            }
            _ => {
                if set {
                    *ch
                } else {
                    '-'
                }
            }
        };
        s.push(c);
    }
    s
}

pub fn format_time(mtime: i64, with_seconds: bool) -> String {
    glib::DateTime::from_unix_local(mtime)
        .and_then(|d| d.format(if with_seconds { "%Y-%m-%d %H:%M:%S" } else { "%Y-%m-%d %H:%M" }))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

pub fn mtime_of(md: &std::fs::Metadata) -> i64 {
    md.mtime()
}

// ---------------------------------------------------------------- icons

thread_local! {
    static ICONS: RefCell<HashMap<String, gio::Icon>> = RefCell::new(HashMap::new());
}

pub fn icon_folder() -> gio::Icon {
    gio::ThemedIcon::new("folder").upcast()
}

pub fn icon_up() -> gio::Icon {
    gio::ThemedIcon::with_default_fallbacks("go-up").upcast()
}

pub fn icon_for_file(name: &str) -> gio::Icon {
    let (_, ext) = split_ext(name, false);
    let key = if ext.is_empty() { name.to_lowercase() } else { ext.to_lowercase() };
    ICONS.with(|cache| {
        cache
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                let (ctype, _) = gio::content_type_guess(Some(name), None::<&[u8]>);
                gio::content_type_get_icon(&ctype)
            })
            .clone()
    })
}

// ---------------------------------------------------------------- mounts

fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            let v = (b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0');
            out.push(v);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn mount_point_of(path: &Path) -> String {
    let p = disp(path);
    let mut best = "/".to_string();
    if let Ok(text) = std::fs::read_to_string("/proc/self/mounts") {
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            let (Some(_), Some(mp)) = (parts.next(), parts.next()) else { continue };
            let mp = unescape_mount(mp);
            let prefix = format!("{}/", mp.trim_end_matches('/'));
            if (p == mp || p.starts_with(&prefix)) && mp.len() > best.len() {
                best = mp;
            }
        }
    }
    best
}

/// Free and total bytes of the file system that holds path.
pub fn disk_space(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut sv: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut sv) } != 0 {
        return None;
    }
    let f = sv.f_frsize as u64;
    Some((sv.f_bavail as u64 * f, sv.f_blocks as u64 * f))
}

/// A hotlist entry's custom name, or by default the folder's own name (not the whole path).
pub fn hotlist_label(entry: &HotEntry) -> String {
    if !entry.name.is_empty() {
        return entry.name.clone();
    }
    let path = &entry.path;
    if let Some(uri) = remote::normalize_uri(path) {
        // sftp://user@host/folder -> "folder", or "host" for /
        if let Ok(u) = url::Url::parse(&uri) {
            let p = remote::unquote(u.path());
            let name = p.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
            if !name.is_empty() {
                return name;
            }
            if let Some(h) = u.host_str() {
                return h.trim_matches(|c| c == '[' || c == ']').to_string();
            }
        }
        return path.clone();
    }
    let p = Path::new(path);
    if let Some(info) = remote::remote_info(p)
        && p == info.root
    {
        return info.host;
    }
    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    if name.is_empty() { "/".into() } else { name.to_string() }
}

/// Bookmarks shared with Nemo / the GTK file chooser: (label, path).
pub fn read_gtk_bookmarks() -> Vec<(String, PathBuf)> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"));
    let mut out = vec![];
    let Ok(text) = std::fs::read_to_string(base.join("gtk-3.0").join("bookmarks")) else { return out };
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with("file://") {
            continue;
        }
        let (uri, label) = line.split_once(' ').unwrap_or((line, ""));
        if let Some(path) = gio::File::for_uri(uri).path() {
            let label = if label.is_empty() {
                let b = base_name(&path);
                if b.is_empty() { disp(&path) } else { b }
            } else {
                label.to_string()
            };
            out.push((label, path));
        }
    }
    out
}

// ---------------------------------------------------------------- programs

pub fn which(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let p = PathBuf::from(name);
        return is_executable(&p).then_some(p);
    }
    std::env::var_os("PATH")
        .and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(name)).find(|p| is_executable(p)))
}

pub fn is_executable(p: &Path) -> bool {
    std::fs::metadata(p).map(|m| m.is_file() && m.mode() & 0o111 != 0).unwrap_or(false)
}

/// Start a program detached from this one (its own session), without waiting for it.
pub fn spawn(argv: &[String], cwd: &Path) -> std::io::Result<()> {
    let (prog, args) = argv.split_first().ok_or_else(|| std::io::Error::other("empty command"))?;
    let mut cmd = Command::new(prog);
    cmd.args(args).current_dir(cwd).stdin(Stdio::null());
    for (name, original) in crate::render_env() {
        match original {
            Some(v) => cmd.env(name, v),
            None => cmd.env_remove(name),
        };
    }
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait(); // reap the child
    });
    Ok(())
}

pub fn spawn_shell(command: &str, cwd: &Path) -> std::io::Result<()> {
    spawn(&["sh".into(), "-c".into(), command.into()], cwd)
}

/// Quote one word for the shell.
pub fn shell_quote(s: &str) -> String {
    shlex::try_quote(s).map(|c| c.into_owned()).unwrap_or_else(|_| format!("'{}'", s.replace('\0', "")))
}

fn find_terminal() -> Option<String> {
    if let Some(src) = gio::SettingsSchemaSource::default() {
        for schema in
            ["org.cinnamon.desktop.default-applications.terminal", "org.gnome.desktop.default-applications.terminal"]
        {
            if src.lookup(schema, true).is_some() {
                let term = gio::Settings::new(schema).string("exec").to_string();
                if !term.is_empty() && which(&term).is_some() {
                    return Some(term);
                }
            }
        }
    }
    ["x-terminal-emulator", "gnome-terminal", "xfce4-terminal", "konsole", "xterm"]
        .into_iter()
        .find(|t| which(t).is_some())
        .map(String::from)
}

pub fn terminal_command() -> Option<String> {
    static TERM: OnceLock<Option<String>> = OnceLock::new();
    TERM.get_or_init(find_terminal).clone()
}

/// argv that opens a terminal in cwd, optionally running a shell command and waiting.
pub fn terminal_argv(cwd: &Path, command: Option<&str>) -> Option<Vec<String>> {
    let term = terminal_command()?;
    let name = Path::new(&term).file_name().and_then(OsStr::to_str).unwrap_or("").to_string();
    let mut argv = vec![term];
    let gnome_like = matches!(name.as_str(), "gnome-terminal" | "mate-terminal" | "tilix");
    if gnome_like {
        argv.push(format!("--working-directory={}", disp(cwd)));
    }
    let Some(command) = command else { return Some(argv) };
    let script = format!("{command}\necho\nread -r -p \"[Press Enter to close]\" _");
    let flag = if gnome_like {
        "--"
    } else if name == "xfce4-terminal" {
        "-x"
    } else {
        "-e"
    };
    argv.extend([flag.to_string(), "bash".into(), "-c".into(), script]);
    Some(argv)
}

// ---------------------------------------------------------------- physical key state

struct X11 {
    xlib: x11_dl::xlib::Xlib,
    dpy: *mut x11_dl::xlib::Display,
}

thread_local! {
    static XLIB: RefCell<Option<Option<X11>>> = const { RefCell::new(None) };
}

/// Is any key that produces one of these keyvals physically held down right now?
/// Asks the X server directly, so it works even when the desktop swallowed the key's press event
/// (Cinnamon grabs Alt+Shift). None when this isn't available (e.g. Wayland).
pub fn physical_keys_down(keyvals: &[gdk::Key]) -> Option<bool> {
    XLIB.with(|cell| {
        let mut cell = cell.borrow_mut();
        let x = cell.get_or_insert_with(|| {
            let xlib = x11_dl::xlib::Xlib::open().ok()?;
            let dpy = unsafe { (xlib.XOpenDisplay)(std::ptr::null()) };
            (!dpy.is_null()).then_some(X11 { xlib, dpy })
        });
        let x = x.as_ref()?;
        let display = gdk::Display::default()?;
        let mut codes = vec![];
        for kv in keyvals {
            if let Some(keys) = display.map_keyval(*kv) {
                codes.extend(keys.iter().map(|k| k.keycode()));
            }
        }
        let mut buf = [0 as std::os::raw::c_char; 32];
        unsafe { (x.xlib.XQueryKeymap)(x.dpy, buf.as_mut_ptr()) };
        Some(codes.iter().any(|&c| c > 0 && c < 256 && (buf[(c / 8) as usize] as u8) & (1 << (c % 8)) != 0))
    })
}
