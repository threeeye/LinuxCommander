// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! Help → Check for Updates.
//!
//! Built from a git clone (the normal install): compare with GitHub, and "Update Now" pulls the changes,
//! rebuilds with cargo and restarts. Other copies are compared with the latest GitHub release.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use crate::dialogs::Dialog;
use crate::window::Win;
use crate::{APP_NAME, REPO, VERSION};

/// The source folder this program was built from (the Cargo project).
pub fn src_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn git(args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new("git")
        .arg("-C")
        .arg(src_dir())
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
}

fn git_out(args: &[&str]) -> String {
    git(args).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

pub fn is_git_checkout() -> bool {
    let src = src_dir();
    // the checkout root is the Cargo project or its parent (the repo keeps it in Rust/)
    let has_git = [src.as_path(), src.parent().unwrap_or(Path::new("/"))].iter().any(|d| d.join(".git").exists());
    has_git && src.join("Cargo.toml").exists() && git_out(&["rev-parse", "--is-inside-work-tree"]) == "true"
}

/// "0.3.0" or, from a git checkout, "0.3.0 (a6cec27)".
pub fn version_string() -> String {
    if is_git_checkout() {
        let h = git_out(&["rev-parse", "--short", "HEAD"]);
        if !h.is_empty() {
            return format!("{VERSION} ({h})");
        }
    }
    VERSION.to_string()
}

fn vtuple(v: &str) -> Vec<u64> {
    let nums: Vec<u64> = v
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .take(3)
        .filter_map(|s| s.parse().ok())
        .collect();
    if nums.is_empty() { vec![0] } else { nums }
}

enum CheckResult {
    Git { behind: usize, commits: Vec<String>, dirty: bool, diverged: bool },
    Release { latest: Option<String>, newer: bool, url: String, notes: String },
    Error(String),
}

fn releases_page() -> String {
    format!("https://github.com/{REPO}/releases")
}

/// Blocking.
fn check() -> CheckResult {
    if is_git_checkout() {
        let branch = git_out(&["rev-parse", "--abbrev-ref", "HEAD"]);
        let upstream = git_out(&["rev-parse", "--abbrev-ref", "@{upstream}"]);
        if upstream.is_empty() {
            return CheckResult::Error(format!(
                "The branch “{branch}” isn't connected to GitHub (no upstream branch)."
            ));
        }
        let remote = upstream.split('/').next().unwrap_or("origin").to_string();
        match git(&["fetch", "--quiet", &remote]) {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                return CheckResult::Error(format!(
                    "Could not reach GitHub:\n{}",
                    if err.is_empty() { "git fetch failed".into() } else { err }
                ));
            }
            Err(e) => return CheckResult::Error(format!("git failed: {e}")),
        }
        let range = format!("HEAD..{upstream}");
        let log = git_out(&["log", "--format=%h  %s", &range]);
        let commits: Vec<String> = log.lines().filter(|l| !l.is_empty()).map(String::from).collect();
        let ahead = git_out(&["rev-list", "--count", &format!("{upstream}..HEAD")]);
        let dirty = !git_out(&["status", "--porcelain", "--untracked-files=no"]).is_empty();
        return CheckResult::Git {
            behind: commits.len(),
            diverged: !commits.is_empty() && !ahead.is_empty() && ahead != "0",
            commits,
            dirty,
        };
    }
    let api = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let resp = ureq::get(&api)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", &format!("LinuxCommander/{VERSION}"))
        .call();
    match resp {
        Ok(mut r) => {
            let data: serde_json::Value = match r.body_mut().read_json() {
                Ok(d) => d,
                Err(e) => return CheckResult::Error(format!("Could not read GitHub's answer: {e}")),
            };
            let latest = data["tag_name"].as_str().unwrap_or("").trim_start_matches(['v', 'V']).to_string();
            CheckResult::Release {
                newer: vtuple(&latest) > vtuple(VERSION),
                latest: Some(latest),
                url: data["html_url"].as_str().map(String::from).unwrap_or_else(releases_page),
                notes: data["body"].as_str().unwrap_or("").to_string(),
            }
        }
        Err(ureq::Error::StatusCode(404)) => {
            CheckResult::Release { latest: None, newer: false, url: releases_page(), notes: String::new() }
        }
        Err(ureq::Error::StatusCode(code)) => CheckResult::Error(format!("GitHub answered: {code}")),
        Err(e) => CheckResult::Error(format!("Could not reach GitHub: {e}")),
    }
}

fn cargo_path() -> PathBuf {
    if let Some(c) = std::env::var_os("CARGO") {
        return PathBuf::from(c);
    }
    crate::util::which("cargo").unwrap_or_else(|| crate::util::home().join(".cargo/bin/cargo"))
}

/// Fast-forward to the upstream branch, then rebuild. Returns an error message on failure.
fn pull_and_build() -> Result<(), String> {
    let o = git(&["pull", "--ff-only", "--quiet"]).map_err(|e| e.to_string())?;
    if !o.status.success() {
        let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
        return Err(if err.is_empty() { "git pull failed".into() } else { err });
    }
    let o = Command::new(cargo_path())
        .args(["build", "--release"])
        .current_dir(src_dir())
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Could not run cargo: {e}"))?;
    if !o.status.success() {
        let err = String::from_utf8_lossy(&o.stderr);
        let tail: Vec<&str> = err.lines().rev().take(15).collect();
        return Err(format!("The build failed:\n{}", tail.into_iter().rev().collect::<Vec<_>>().join("\n")));
    }
    Ok(())
}

/// Run f on a worker thread and hand its result to then on the main thread.
fn run_bg<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(T) + 'static) {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(f());
    });
    glib::spawn_future_local(async move {
        if let Ok(v) = rx.recv().await {
            then(v);
        }
    });
}

struct UpdateDialog {
    win: Rc<Win>,
    d: Dialog,
    spinner: gtk::Spinner,
    title: gtk::Label,
    detail: gtk::Label,
    listing: gtk::TextView,
    list_sw: gtk::ScrolledWindow,
    close_btn: gtk::Button,
    extra: std::cell::RefCell<Vec<gtk::Button>>,
}

pub fn show(win: &Rc<Win>) {
    let d = Dialog::new(Some(win.parent()), "Check for Updates");
    d.window.set_default_size(520, -1);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let spinner = gtk::Spinner::new();
    spinner.start();
    top.append(&spinner);
    let title = gtk::Label::new(None);
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_markup("<b>Checking GitHub for updates…</b>");
    top.append(&title);
    d.content.append(&top);
    let detail = gtk::Label::new(None);
    detail.set_xalign(0.0);
    detail.set_wrap(true);
    detail.set_max_width_chars(70);
    detail.set_selectable(true);
    d.content.append(&detail);
    let listing = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .left_margin(6)
        .top_margin(4)
        .build();
    let list_sw = gtk::ScrolledWindow::builder()
        .child(&listing)
        .has_frame(true)
        .min_content_height(140)
        .max_content_height(280)
        .propagate_natural_height(true)
        .visible(false)
        .build();
    d.content.append(&list_sw);
    let close_btn = d.add_button("_Close", false);
    let w = d.window.clone();
    close_btn.connect_clicked(move |_| w.close());
    let ud = Rc::new(UpdateDialog {
        win: win.clone(),
        d,
        spinner,
        title,
        detail,
        listing,
        list_sw,
        close_btn,
        extra: Default::default(),
    });
    ud.d.present();
    let u = ud.clone();
    run_bg(check, move |res| u.show_result(res));
}

impl UpdateDialog {
    fn set(&self, title: &str, detail: &str, lines: Option<&[String]>) {
        self.spinner.stop();
        self.spinner.set_visible(false);
        self.title.set_markup(&format!("<b>{}</b>", glib::markup_escape_text(title)));
        self.detail.set_text(detail);
        self.detail.set_visible(!detail.is_empty());
        match lines.filter(|l| !l.is_empty()) {
            Some(lines) => {
                self.listing.buffer().set_text(&lines.join("\n"));
                self.list_sw.set_visible(true);
            }
            None => self.list_sw.set_visible(false),
        }
    }

    fn add_action(self: &Rc<Self>, label: &str, f: impl Fn(&Rc<UpdateDialog>) + 'static) {
        let b = self.d.add_button(label, true);
        let u = Rc::downgrade(self);
        b.connect_clicked(move |_| {
            if let Some(u) = u.upgrade() {
                f(&u);
            }
        });
        self.extra.borrow_mut().push(b);
    }

    fn show_result(self: &Rc<Self>, res: CheckResult) {
        if !self.d.window.is_visible() {
            return; // closed while checking
        }
        let here = format!("You have version {}.", version_string());
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let src = src_dir().to_string_lossy().into_owned();
        match res {
            CheckResult::Error(e) => self.set("Couldn't check for updates", &e, None),
            CheckResult::Git { behind: 0, .. } => self.set(&format!("{APP_NAME} is up to date."), &here, None),
            CheckResult::Git { behind: n, commits, diverged: true, .. } => self.set(
                &format!("{n} new change{} on GitHub", plural(n)),
                &format!(
                    "{here} This copy also has local commits that aren't on GitHub, so it can't be updated \
                     automatically. Run “git pull” in the program folder:\n{src}"
                ),
                Some(&commits),
            ),
            CheckResult::Git { behind: n, commits, dirty: true, .. } => self.set(
                &format!("{n} new change{} on GitHub", plural(n)),
                &format!(
                    "{here} Files in the program folder were changed locally, so it can't be updated \
                     automatically. Commit or undo those changes first:\n{src}"
                ),
                Some(&commits),
            ),
            CheckResult::Git { behind: n, commits, .. } => {
                self.set(&format!("An update is available: {n} new change{}", plural(n)), &here, Some(&commits));
                self.add_action("_Update Now", |u| u.update_now());
            }
            CheckResult::Release { latest: None, .. } => {
                self.set("No releases published yet.", &format!("{here} See {}", releases_page()), None)
            }
            CheckResult::Release { latest: Some(latest), newer: true, url, notes } => {
                let lines: Vec<String> = notes.lines().take(40).map(String::from).collect();
                self.set(&format!("Version {latest} is available."), &here, Some(&lines));
                self.add_action("_Open Download Page", move |u| {
                    gtk::UriLauncher::new(&url).launch(Some(&u.d.window), gtk::gio::Cancellable::NONE, |_| {});
                });
            }
            CheckResult::Release { latest: Some(latest), .. } => self.set(
                &format!("{APP_NAME} is up to date."),
                &format!("{here} The latest release is {latest}."),
                None,
            ),
        }
    }

    fn update_now(self: &Rc<Self>) {
        for b in self.extra.borrow().iter() {
            b.set_sensitive(false);
        }
        self.close_btn.set_sensitive(false);
        self.spinner.set_visible(true);
        self.spinner.start();
        self.title.set_markup("<b>Updating and rebuilding… (this can take a few minutes)</b>");
        let u = self.clone();
        run_bg(pull_and_build, move |res| {
            for b in u.extra.borrow_mut().drain(..) {
                u.d.buttons.remove(&b);
            }
            u.close_btn.set_sensitive(true);
            if !u.d.window.is_visible() {
                return;
            }
            match res {
                Err(e) => u.set("The update failed", &e, None),
                Ok(()) => {
                    u.set(
                        "Updated.",
                        &format!("Now at {}. Restart {APP_NAME} to use the new version.", version_string()),
                        None,
                    );
                    u.add_action("_Restart Now", |u| {
                        u.d.window.close();
                        u.win.restart();
                    });
                }
            }
        });
    }
}
