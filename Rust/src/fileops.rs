// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! Background file operations (copy / move / trash / delete) with a progress window.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::dialogs;
use crate::util::{disp, human_size, tree_size, unique_name};

const CHUNK: usize = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum OpKind {
    Copy,
    Move,
    Trash,
    Delete,
}

impl OpKind {
    fn title(self) -> &'static str {
        match self {
            OpKind::Copy => "Copying",
            OpKind::Move => "Moving",
            OpKind::Trash => "Moving to Trash",
            OpKind::Delete => "Deleting",
        }
    }
}

/// The system's message for an I/O error, without Rust's "(os error N)" suffix.
pub fn err_text(e: &std::io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

#[derive(Default)]
struct Progress {
    total_bytes: u64,
    done_bytes: u64,
    total_items: usize,
    done_items: usize,
    cur_src: String,
    cur_dst: String,
    cur_size: u64,
    cur_done: u64,
    phase: String,
    errors: Vec<String>,
    trash_failed: Vec<PathBuf>,
    cancelled: bool,
}

enum Msg {
    Conflict(PathBuf, PathBuf, mpsc::Sender<&'static str>),
    Done,
}

enum Fail {
    Cancelled,
}

struct Worker {
    kind: OpKind,
    sources: Vec<PathBuf>,
    dest: Option<String>,
    prog: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    tx: async_channel::Sender<Msg>,
    policy: Option<&'static str>,
}

pub struct FileOperation;

impl FileOperation {
    pub fn start(
        parent: &gtk::Window,
        kind: OpKind,
        sources: Vec<PathBuf>,
        dest: Option<String>,
        on_done: Box<dyn Fn()>,
    ) {
        let prog = Arc::new(Mutex::new(Progress {
            total_items: sources.len(),
            phase: "Preparing…".into(),
            ..Default::default()
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = async_channel::unbounded::<Msg>();

        // --- progress window (shown only if the operation takes a moment)
        let win = gtk::Window::builder().title(kind.title()).resizable(false).default_width(540).build();
        win.set_transient_for(Some(parent));
        let bx = gtk::Box::new(gtk::Orientation::Vertical, 6);
        {
            let m = 12;
            bx.set_margin_top(m);
            bx.set_margin_bottom(m);
            bx.set_margin_start(m);
            bx.set_margin_end(m);
        }
        let label = || {
            let l = gtk::Label::new(None);
            l.set_xalign(0.0);
            l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            l.set_max_width_chars(70);
            bx.append(&l);
            l
        };
        let lbl_from = label();
        let lbl_to = label();
        let pb_file = gtk::ProgressBar::new();
        bx.append(&pb_file);
        let pb_total = gtk::ProgressBar::new();
        pb_total.set_show_text(true);
        bx.append(&pb_total);
        let lbl_stats = label();
        lbl_stats.add_css_class("dim-label");
        let cancel_btn = gtk::Button::with_mnemonic("_Cancel");
        cancel_btn.set_halign(gtk::Align::End);
        cancel_btn.set_margin_top(4);
        bx.append(&cancel_btn);
        win.set_child(Some(&bx));
        let c = cancel.clone();
        cancel_btn.connect_clicked(move |_| c.store(true, Ordering::SeqCst));
        let c = cancel.clone();
        win.connect_close_request(move |_| {
            c.store(true, Ordering::SeqCst);
            glib::Propagation::Stop
        });

        let started = Instant::now();
        let p = prog.clone();
        let w = win.clone();
        let tick = glib::timeout_add_local(std::time::Duration::from_millis(150), move || {
            let elapsed = started.elapsed().as_secs_f64();
            if !w.is_visible() && elapsed > 0.4 {
                w.present();
            }
            let pr = p.lock().unwrap();
            if pr.cur_src.is_empty() {
                lbl_from.set_text(&pr.phase);
            } else {
                lbl_from.set_text(&format!("From: {}", pr.cur_src));
            }
            lbl_to.set_text(&if pr.cur_dst.is_empty() { String::new() } else { format!("To:     {}", pr.cur_dst) });
            let frac = if matches!(kind, OpKind::Copy | OpKind::Move) {
                pb_file.set_fraction(if pr.cur_size > 0 { pr.cur_done as f64 / pr.cur_size as f64 } else { 0.0 });
                let speed = if elapsed > 0.0 { (pr.done_bytes as f64 / elapsed) as u64 } else { 0 };
                lbl_stats.set_text(&format!(
                    "{} of {}   •   {}/s",
                    human_size(pr.done_bytes),
                    human_size(pr.total_bytes),
                    human_size(speed)
                ));
                if pr.total_bytes > 0 {
                    pr.done_bytes as f64 / pr.total_bytes as f64
                } else {
                    pr.done_items as f64 / pr.total_items.max(1) as f64
                }
            } else {
                pb_file.set_fraction(0.0);
                lbl_stats.set_text(&format!("{} of {} items", pr.done_items, pr.total_items));
                pr.done_items as f64 / pr.total_items.max(1) as f64
            };
            let frac = frac.min(1.0);
            pb_total.set_fraction(frac);
            pb_total.set_text(Some(&format!("{} %", (frac * 100.0) as i32)));
            glib::ControlFlow::Continue
        });

        let worker = Worker { kind, sources, dest, prog: prog.clone(), cancel: cancel.clone(), tx, policy: None };
        std::thread::spawn(move || worker.run());

        let parent = parent.clone();
        let mut tick = Some(tick);
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                match msg {
                    Msg::Conflict(src, dst, reply) => {
                        let shown = if win.is_visible() { win.clone().upcast::<gtk::Window>() } else { parent.clone() };
                        dialogs::conflict_dialog(&shown, &src, &dst, move |code| {
                            let _ = reply.send(code);
                        });
                    }
                    Msg::Done => {
                        if let Some(t) = tick.take() {
                            t.remove();
                        }
                        win.destroy();
                        Self::finish(&parent, kind, &prog, on_done);
                        break;
                    }
                }
            }
        });
    }

    fn finish(parent: &gtk::Window, kind: OpKind, prog: &Arc<Mutex<Progress>>, on_done: Box<dyn Fn()>) {
        let (errors, trash_failed, cancelled) = {
            let p = prog.lock().unwrap();
            (p.errors.clone(), p.trash_failed.clone(), p.cancelled)
        };
        if !errors.is_empty() {
            let mut shown = errors.iter().take(15).cloned().collect::<Vec<_>>().join("\n");
            if errors.len() > 15 {
                shown += &format!("\n… and {} more", errors.len() - 15);
            }
            dialogs::error(parent, &format!("{} finished with {} error(s)", kind.title(), errors.len()), Some(&shown));
        }
        if !trash_failed.is_empty() && !cancelled {
            let n = trash_failed.len();
            let on_done = Rc::new(on_done);
            let od = on_done.clone();
            let p2 = parent.clone();
            dialogs::confirm(
                parent,
                &format!("{n} item(s) could not be moved to the Trash."),
                "_Delete Permanently",
                Some(
                    "The file system probably has no Trash (e.g. a USB stick or network share). Delete them permanently instead?",
                ),
                move || {
                    let od = od.clone();
                    FileOperation::start(&p2, OpKind::Delete, trash_failed, None, Box::new(move || od()));
                },
            );
            on_done();
            return;
        }
        on_done();
    }
}

use std::rc::Rc;

impl Worker {
    fn run(mut self) {
        let res = match self.kind {
            OpKind::Copy | OpKind::Move => self.copy_move(),
            OpKind::Trash => self.trash(),
            OpKind::Delete => self.delete(),
        };
        if let Err(Fail::Cancelled) = res {
            self.prog.lock().unwrap().cancelled = true;
        }
        let _ = self.tx.send_blocking(Msg::Done);
    }

    fn check(&self) -> Result<(), Fail> {
        if self.cancel.load(Ordering::SeqCst) { Err(Fail::Cancelled) } else { Ok(()) }
    }

    fn err(&self, path: &Path, msg: impl AsRef<str>) {
        self.prog.lock().unwrap().errors.push(format!("{}: {}", disp(path), msg.as_ref()));
    }

    fn same_dev(src: &Path, target_dir: &Path) -> bool {
        match (fs::symlink_metadata(src), fs::metadata(target_dir)) {
            (Ok(a), Ok(b)) => a.dev() == b.dev(),
            _ => false,
        }
    }

    fn resolve(&mut self, src: &Path, dst: &Path) -> Result<&'static str, Fail> {
        match self.policy {
            Some("overwrite_all") => return Ok("overwrite"),
            Some("skip_all") => return Ok("skip"),
            Some("rename_all") => return Ok("rename"),
            Some("older") => {
                let newer = match (fs::metadata(src), fs::metadata(dst)) {
                    (Ok(a), Ok(b)) => a.mtime() > b.mtime(),
                    _ => true,
                };
                return Ok(if newer { "overwrite" } else { "skip" });
            }
            _ => {}
        }
        let (rtx, rrx) = mpsc::channel();
        let _ = self.tx.send_blocking(Msg::Conflict(src.to_path_buf(), dst.to_path_buf(), rtx));
        let r = rrx.recv().unwrap_or("cancel");
        match r {
            "cancel" => {
                self.cancel.store(true, Ordering::SeqCst);
                Err(Fail::Cancelled)
            }
            "overwrite_all" | "skip_all" | "rename_all" | "older" => {
                self.policy = Some(r);
                self.resolve(src, dst)
            }
            other => Ok(other),
        }
    }

    // ------------------------------------------------------------ copy / move

    fn copy_move(&mut self) -> Result<(), Fail> {
        let mv = self.kind == OpKind::Move;
        let dest = self.dest.clone().unwrap_or_default();
        let dest_p = PathBuf::from(&dest);
        let pairs: Vec<(PathBuf, PathBuf)> = if dest_p.is_dir() {
            self.sources.iter().map(|s| (s.clone(), dest_p.join(s.file_name().unwrap_or_default()))).collect()
        } else if self.sources.len() == 1 && !dest.ends_with('/') {
            let parent = dest_p.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"));
            if !parent.is_dir() {
                self.err(&parent, "Target folder does not exist");
                return Ok(());
            }
            vec![(self.sources[0].clone(), dest_p.clone())]
        } else {
            if fs::symlink_metadata(&dest_p).is_ok() {
                self.err(&dest_p, "Target is not a folder");
                return Ok(());
            }
            if let Err(e) = fs::create_dir_all(&dest_p) {
                self.err(&dest_p, err_text(&e));
                return Ok(());
            }
            self.sources.iter().map(|s| (s.clone(), dest_p.join(s.file_name().unwrap_or_default()))).collect()
        };

        self.prog.lock().unwrap().phase = "Scanning…".into();
        for (s, t) in &pairs {
            self.check()?;
            if mv && Self::same_dev(s, t.parent().unwrap_or(Path::new("/"))) {
                continue; // will be a fast rename
            }
            let size = tree_size(s, Some(&self.cancel)).0;
            self.prog.lock().unwrap().total_bytes += size;
        }

        for (s, t) in pairs {
            self.check()?;
            let s_real = fs::canonicalize(&s).unwrap_or_else(|_| s.clone());
            let t_parent =
                t.parent().map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())).unwrap_or_default();
            let t_real = t_parent.join(t.file_name().unwrap_or_default());
            let mut t = t;
            if s_real == t_real {
                if mv {
                    self.prog.lock().unwrap().done_items += 1;
                    continue;
                }
                t = unique_name(&t); // copy into the same folder -> "name (copy)"
            } else {
                let is_real_dir = fs::symlink_metadata(&s).map(|m| m.is_dir()).unwrap_or(false);
                if is_real_dir && t_real.starts_with(&s_real) {
                    self.err(&s, "cannot copy a folder into itself");
                    continue;
                }
            }
            self.transfer(&s, &t, mv)?;
            self.prog.lock().unwrap().done_items += 1;
        }
        Ok(())
    }

    /// Copy or move s to t. Ok(true) if everything below s was transferred.
    fn transfer(&mut self, s: &Path, t: &Path, mv: bool) -> Result<bool, Fail> {
        self.check()?;
        {
            let mut p = self.prog.lock().unwrap();
            p.cur_src = disp(s);
            p.cur_dst = disp(t);
        }
        let md = match fs::symlink_metadata(s) {
            Ok(m) => m,
            Err(e) => {
                self.err(s, err_text(&e));
                return Ok(false);
            }
        };
        let is_link = md.file_type().is_symlink();
        let is_dir = md.is_dir();
        let mut same_dev = mv && Self::same_dev(s, t.parent().unwrap_or(Path::new("/")));
        let t_exists = || fs::symlink_metadata(t).is_ok();

        if same_dev && !t_exists() {
            match fs::rename(s, t) {
                Ok(()) => return Ok(true),
                Err(e) if e.raw_os_error() == Some(libc::EXDEV) => same_dev = false,
                Err(e) => {
                    self.err(s, err_text(&e));
                    return Ok(false);
                }
            }
        }

        if is_dir {
            if let Ok(tm) = fs::symlink_metadata(t) {
                if !tm.is_dir() {
                    self.err(s, "a file with this name already exists in the target");
                    return Ok(false);
                }
            } else if let Err(e) = fs::create_dir(t) {
                self.err(s, err_text(&e));
                return Ok(false);
            }
            let mut names: Vec<_> = match fs::read_dir(s) {
                Ok(rd) => rd.flatten().map(|e| e.file_name()).collect(),
                Err(e) => {
                    self.err(s, err_text(&e));
                    return Ok(false);
                }
            };
            names.sort();
            let mut ok = true;
            for n in names {
                ok = self.transfer(&s.join(&n), &t.join(&n), mv)? && ok;
            }
            copy_stat(&md, t);
            if mv
                && ok
                && let Err(e) = fs::remove_dir(s)
            {
                self.err(s, err_text(&e));
                return Ok(false);
            }
            return Ok(ok);
        }

        let mut t = t.to_path_buf();
        if let Ok(tm) = fs::symlink_metadata(&t) {
            if tm.is_dir() {
                self.err(s, "a folder with this name already exists in the target");
                return Ok(false);
            }
            match self.resolve(s, &t)? {
                "skip" => {
                    if !same_dev && !is_link {
                        self.prog.lock().unwrap().done_bytes += md.len();
                    }
                    return Ok(false);
                }
                "rename" => {
                    t = unique_name(&t);
                    self.prog.lock().unwrap().cur_dst = disp(&t);
                }
                _ => {}
            }
        }

        let result: std::io::Result<()> = (|| {
            if same_dev {
                return fs::rename(s, &t);
            }
            if is_link {
                if fs::symlink_metadata(&t).is_ok() {
                    fs::remove_file(&t)?;
                }
                symlink(fs::read_link(s)?, &t)?;
            } else if md.is_file() {
                self.copy_file(s, &t, md.len())?;
                copy_stat(&md, &t);
            } else {
                return Err(std::io::Error::other("special file (device/fifo/socket) skipped"));
            }
            if mv {
                fs::remove_file(s)?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => Ok(true),
            Err(_) if self.cancel.load(Ordering::SeqCst) => Err(Fail::Cancelled),
            Err(e) => {
                self.err(s, err_text(&e));
                Ok(false)
            }
        }
    }

    fn copy_file(&self, s: &Path, t: &Path, size: u64) -> std::io::Result<()> {
        {
            let mut p = self.prog.lock().unwrap();
            p.cur_size = size;
            p.cur_done = 0;
        }
        if fs::symlink_metadata(t).is_ok_and(|m| m.file_type().is_symlink()) {
            fs::remove_file(t)?; // never write through a symlink at the target
        }
        let res = (|| {
            let mut fi = fs::File::open(s)?;
            let mut fo = fs::File::create(t)?;
            let mut buf = vec![0u8; CHUNK];
            loop {
                if self.cancel.load(Ordering::SeqCst) {
                    return Err(std::io::Error::from(std::io::ErrorKind::Interrupted));
                }
                let n = fi.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                fo.write_all(&buf[..n])?;
                let mut p = self.prog.lock().unwrap();
                p.cur_done += n as u64;
                p.done_bytes += n as u64;
            }
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(t);
        }
        res
    }

    // ------------------------------------------------------------ delete

    fn trash(&mut self) -> Result<(), Fail> {
        for s in self.sources.clone() {
            self.check()?;
            self.prog.lock().unwrap().cur_src = disp(&s);
            if gio::File::for_path(&s).trash(gio::Cancellable::NONE).is_err() {
                self.prog.lock().unwrap().trash_failed.push(s.clone());
            }
            self.prog.lock().unwrap().done_items += 1;
        }
        Ok(())
    }

    fn delete(&mut self) -> Result<(), Fail> {
        for s in self.sources.clone() {
            self.check()?;
            self.prog.lock().unwrap().cur_src = disp(&s);
            let is_dir = fs::symlink_metadata(&s).map(|m| m.is_dir()).unwrap_or(false);
            let res = if is_dir { fs::remove_dir_all(&s) } else { fs::remove_file(&s) };
            if let Err(e) = res {
                self.err(&s, err_text(&e));
            }
            self.prog.lock().unwrap().done_items += 1;
        }
        Ok(())
    }
}

/// Copy permissions and modification time (like Python's shutil.copystat).
fn copy_stat(md: &fs::Metadata, t: &Path) {
    let _ = fs::set_permissions(t, md.permissions());
    if let Ok(f) = fs::File::open(t) {
        let times = fs::FileTimes::new().set_modified(md.modified().unwrap_or(std::time::SystemTime::now()));
        let times = match md.accessed() {
            Ok(a) => times.set_accessed(a),
            Err(_) => times,
        };
        let _ = f.set_times(times);
    }
}
