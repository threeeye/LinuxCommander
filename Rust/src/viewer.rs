// Linux Commander - a dual-pane file manager inspired by Total Commander
// Copyright (C) 2026 threeeye
// SPDX-License-Identifier: GPL-3.0-or-later

//! F3 built-in viewer: syntax-highlighted text, hex and images.

use std::io::Read;
use std::path::Path;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use regex::bytes::Regex;
use sourceview5::prelude::*;

use crate::dialogs;
use crate::util::{base_name, disp, human_size};

const HEAD: usize = 64 * 1024;
const MAX_TEXT: usize = 4 * 1024 * 1024;
const MAX_HEX: usize = 512 * 1024;

/// Interpreter named in a "#!" line -> GtkSourceView language id
fn shebang_lang(interp: &str) -> Option<&'static str> {
    Some(match interp {
        "python" | "python3" | "pypy" | "pypy3" => "python3",
        "python2" => "python",
        "sh" | "bash" | "dash" | "zsh" | "ksh" | "mksh" | "ash" | "sed" => "sh",
        "fish" => "fish",
        "perl" => "perl",
        "ruby" => "ruby",
        "node" | "nodejs" | "deno" | "bun" => "js",
        "ts-node" => "typescript",
        "php" => "php",
        "lua" | "luajit" => "lua",
        "tclsh" | "wish" | "expect" => "tcl",
        "awk" | "gawk" | "mawk" | "nawk" => "awk",
        "make" => "makefile",
        "rscript" => "r",
        "julia" => "julia",
        "pwsh" => "powershell",
        "groovy" => "groovy",
        "scala" => "scala",
        "guile" | "racket" => "scheme",
        "sbcl" => "commonlisp",
        "octave" => "octave",
        "gnuplot" => "gnuplot",
        "runhaskell" => "haskell",
        "elixir" => "elixir",
        "swift" => "swift",
        "kotlin" => "kotlin",
        "dart" => "dart",
        "osascript" => "applescript",
        _ => return None,
    })
}

/// Modeline names that differ from GtkSourceView ids
fn modeline_alias(name: &str) -> Option<String> {
    Some(
        match name {
            "python" | "py" => "python3",
            "shell-script" | "bash" | "zsh" | "shell" => "sh",
            "javascript" | "js2" => "js",
            "c++" | "cxx" => "cpp",
            "make" => "makefile",
            "yml" => "yaml",
            "md" => "markdown",
            "conf" | "dosini" => "ini",
            "text" => return None,
            other => other,
        }
        .to_string(),
    )
}

const CONTENT_HINTS: &[(&str, &str)] = &[
    (r"^\s*<\?xml", "xml"),
    (r"^\s*<!DOCTYPE\s+html|^\s*<html", "html"),
    (r"^\s*<\?php", "php"),
    (r"^\s*<svg", "xml"),
    (r#"^\s*[\[{]\s*""#, "json"),
    (r"^---\s*\n[\w-]+:", "yaml"),
    (r"^\s*diff --git |^--- .*\n\+\+\+ ", "diff"),
    (r#"^\s*#include\s*[<"]"#, "c"),
    (r"^\s*(?:package\s+[\w.]+;|import\s+java\.)", "java"),
    (r"^\s*package\s+\w+\s*\n", "go"),
    (r"^\s*\[[\w .-]+\]\s*\n\s*[\w.-]+\s*=", "ini"),
    (r"(?i)^\s*(?:SELECT|CREATE|INSERT|UPDATE|DROP|ALTER)\s", "sql"),
    (r"(?m)^\s*(?:def|class|import|from)\s+[\w.]+.*:?\s*$", "python3"),
];

pub fn hexdump(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() * 4 + 16);
    for (i, chunk) in data.chunks(16).enumerate() {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        let asc: String = chunk.iter().map(|&b| if (32..127).contains(&b) { b as char } else { '.' }).collect();
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("{:08x}  {:<47}  {asc}", i * 16, hex.join(" ")));
    }
    out
}

fn get_lang(lm: &sourceview5::LanguageManager, id: &str) -> Option<sourceview5::Language> {
    lm.language(id).or_else(|| if id == "python3" { lm.language("python") } else { None })
}

/// Work out the programming language: file name/type, then #! line, then modeline, then content.
fn detect_language(path: &Path, head: &[u8], content_type: &str) -> Option<sourceview5::Language> {
    let lm = sourceview5::LanguageManager::default();
    let name = base_name(path);
    let mut lang = lm.guess_language(Some(&name), None::<&str>);
    if lang.is_none() && !content_type.is_empty() && !gio::content_type_equals(content_type, "text/plain") {
        lang = lm.guess_language(None::<&str>, Some(content_type));
    }
    if let Some(l) = lang {
        if l.id() == "python" {
            return Some(lm.language("python3").unwrap_or(l)); // prefer the Python 3 grammar
        }
        return Some(l);
    }

    let first = head.split(|&b| b == b'\n').next().unwrap_or(&[]);
    if let Some(rest) = first.strip_prefix(b"#!") {
        let line = String::from_utf8_lossy(rest);
        let parts: Vec<&str> = line.split_whitespace().collect();
        if let Some(p0) = parts.first() {
            let mut interp = p0.rsplit('/').next().unwrap_or("").to_string();
            if interp == "env" {
                // "#!/usr/bin/env -S python3 -u"
                interp = parts[1..]
                    .iter()
                    .find(|p| !p.starts_with('-') && !p.contains('='))
                    .map(|p| p.rsplit('/').next().unwrap_or("").to_string())
                    .unwrap_or_default();
            }
            let interp = interp.to_lowercase();
            let trimmed = interp.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
            if let Some(l) = shebang_lang(&interp).or_else(|| shebang_lang(trimmed)).and_then(|id| get_lang(&lm, id)) {
                return Some(l);
            }
        }
    }

    let mut sample = head[..head.len().min(1024)].to_vec();
    sample.extend_from_slice(&head[head.len().saturating_sub(1024)..]);
    let modeline =
        Regex::new(r"(?:vim?|ex):.*?\b(?:ft|filetype|syntax)=([\w+#-]+)|-\*-.*?(?:mode:\s*)?([\w+#-]+)\s*(?:;.*)?-\*-")
            .unwrap();
    if let Some(c) = modeline.captures(&sample) {
        let mid = c.get(1).or(c.get(2)).map(|m| String::from_utf8_lossy(m.as_bytes()).to_lowercase());
        if let Some(l) = mid.and_then(|m| modeline_alias(&m)).and_then(|id| get_lang(&lm, &id)) {
            return Some(l);
        }
    }

    let start = &head[..head.len().min(4096)];
    for (pattern, id) in CONTENT_HINTS {
        if Regex::new(pattern).map(|r| r.is_match(start)).unwrap_or(false)
            && let Some(l) = get_lang(&lm, id)
        {
            return Some(l);
        }
    }
    None
}

/// Use the same color scheme as Xed if it is set, otherwise one that suits the theme.
fn style_scheme() -> Option<sourceview5::StyleScheme> {
    let sm = sourceview5::StyleSchemeManager::default();
    if let Some(src) = gio::SettingsSchemaSource::default() {
        for schema in ["org.x.editor.preferences.editor", "org.gnome.gedit.preferences.editor"] {
            if src.lookup(schema, true).is_some()
                && let Some(s) = sm.scheme(&gio::Settings::new(schema).string("scheme"))
            {
                return Some(s);
            }
        }
    }
    let dark = gtk::Settings::default().is_some_and(|s| {
        s.is_gtk_application_prefer_dark_theme()
            || s.gtk_theme_name().is_some_and(|n| n.to_lowercase().contains("dark"))
    });
    sm.scheme(if dark { "Adwaita-dark" } else { "classic" }).or_else(|| sm.scheme("classic"))
}

struct TextView {
    data: Vec<u8>,
    truncated: bool,
    lang: Option<sourceview5::Language>,
    ctype: String,
    info_base: String,
    info: gtk::Label,
    buf: sourceview5::Buffer,
    view: sourceview5::View,
    wrap: gtk::CheckButton,
    hex: gtk::CheckButton,
    lines: gtk::CheckButton,
}

impl TextView {
    fn render(&self) {
        let hex_mode = self.hex.is_active();
        let text = if hex_mode {
            let mut t = hexdump(&self.data[..self.data.len().min(MAX_HEX)]);
            if self.data.len() > MAX_HEX || self.truncated {
                t += &format!("\n\n[… showing first {} only …]", human_size(MAX_HEX as u64));
            }
            t
        } else {
            let mut t = match std::str::from_utf8(&self.data) {
                Ok(s) => s.to_string(),
                Err(_) => self.data.iter().map(|&b| b as char).collect(), // latin-1
            };
            t = t.replace('\0', "·");
            if self.truncated {
                t += &format!("\n\n[… showing first {} only …]", human_size(MAX_TEXT as u64));
            }
            t
        };
        let lang = if hex_mode { None } else { self.lang.clone() };
        self.buf.set_language(lang.as_ref());
        self.buf.set_highlight_syntax(lang.is_some());
        self.view.set_show_line_numbers(self.lines.is_active() && !hex_mode);
        self.buf.set_text(&text);
        self.buf.place_cursor(&self.buf.start_iter());
        self.view.set_wrap_mode(if self.wrap.is_active() { gtk::WrapMode::WordChar } else { gtk::WrapMode::None });
        let kind = if hex_mode {
            "hex".to_string()
        } else if let Some(l) = &lang {
            format!("{} (highlighted)", l.name())
        } else {
            gio::content_type_get_description(&self.ctype).to_string()
        };
        self.info.set_text(&format!("{}   •   {kind}", self.info_base));
    }
}

pub fn open(parent: &gtk::Window, path: &Path) {
    let opened = std::fs::metadata(path).and_then(|md| {
        let mut f = std::fs::File::open(path)?;
        let mut head = vec![0u8; HEAD];
        let n = read_up_to(&mut f, &mut head)?;
        head.truncate(n);
        Ok((md, head))
    });
    let (md, head) = match opened {
        Ok(v) => v,
        Err(e) => {
            dialogs::error(
                parent,
                "Cannot view file",
                Some(&format!("{}\n{}", disp(path), crate::fileops::err_text(&e))),
            );
            return;
        }
    };

    let win = gtk::Window::builder()
        .title(format!("{} — Viewer", base_name(path)))
        .default_width(980)
        .default_height(720)
        .build();
    let (ctype, _) = gio::content_type_guess(Some(path), Some(head.as_slice()));
    let ctype = ctype.to_string();
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 0);
    win.set_child(Some(&vbox));
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    {
        let m = 4;
        bar.set_margin_top(m);
        bar.set_margin_bottom(m);
        bar.set_margin_start(m);
        bar.set_margin_end(m);
    }
    vbox.append(&bar);
    let info = gtk::Label::new(None);
    info.set_xalign(0.0);
    info.set_hexpand(true);
    info.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    bar.append(&info);
    let info_base = format!("{}   •   {}", disp(path), human_size(md.len()));
    bar.set_tooltip_text(Some("Esc / F3 / Q: close"));
    let sw = gtk::ScrolledWindow::builder().vexpand(true).build();
    vbox.append(&sw);

    let mut text_view: Option<Rc<TextView>> = None;
    let mut image_shown = false;
    if ctype.starts_with("image/")
        && let Ok(tex) = gdk::Texture::from_filename(path)
    {
        let pic = gtk::Picture::for_paintable(&tex);
        pic.set_can_shrink(true);
        pic.set_content_fit(gtk::ContentFit::ScaleDown);
        sw.set_child(Some(&pic));
        let (w, h) = (tex.width(), tex.height());
        let (max_w, max_h) = gdk::Display::default()
            .and_then(|d| d.monitors().item(0))
            .and_downcast::<gdk::Monitor>()
            .map(|m| (m.geometry().width() - 80, m.geometry().height() - 120))
            .unwrap_or((1600, 1000));
        let scale = (max_w as f64 / w as f64).min(max_h as f64 / h as f64).min(1.0);
        win.set_default_size(
            ((w as f64 * scale) as i32 + 20).clamp(400, max_w),
            ((h as f64 * scale) as i32 + 60).clamp(300, max_h),
        );
        info.set_text(&format!("{info_base}   •   {}", gio::content_type_get_description(&ctype)));
        image_shown = true;
    }
    if !image_shown {
        let mut data = vec![0u8; MAX_TEXT];
        let n = std::fs::File::open(path).and_then(|mut f| read_up_to(&mut f, &mut data)).unwrap_or(0);
        data.truncate(n);
        let truncated = md.len() > data.len() as u64;
        let binary = head[..head.len().min(8192)].contains(&0);
        let lang = if binary { None } else { detect_language(path, &head, &ctype) };

        let buf = sourceview5::Buffer::new(None);
        buf.set_max_undo_levels(0);
        buf.set_highlight_matching_brackets(false);
        if let Some(s) = style_scheme() {
            buf.set_style_scheme(Some(&s));
        }
        let view = sourceview5::View::with_buffer(&buf);
        view.set_tab_width(4);
        view.set_editable(false);
        view.set_cursor_visible(false);
        view.set_monospace(true);
        view.set_left_margin(6);
        view.set_right_margin(6);
        sw.set_child(Some(&view));

        let lines = gtk::CheckButton::with_mnemonic("_Line numbers (L)");
        let hex = gtk::CheckButton::with_mnemonic("_Hex (H)");
        let wrap = gtk::CheckButton::with_mnemonic("_Wrap (W)");
        lines.set_active(lang.is_some());
        hex.set_active(binary);
        for b in [&lines, &hex, &wrap] {
            b.set_focusable(false);
            bar.append(b);
        }
        let tv = Rc::new(TextView {
            data,
            truncated,
            lang,
            ctype,
            info_base,
            info,
            buf,
            view: view.clone(),
            wrap,
            hex,
            lines,
        });
        for b in [&tv.lines, &tv.hex, &tv.wrap] {
            let t = Rc::downgrade(&tv);
            b.connect_toggled(move |_| {
                if let Some(t) = t.upgrade() {
                    t.render();
                }
            });
        }
        tv.render();
        text_view = Some(tv);
    }

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let w = win.downgrade();
    let tv = text_view.clone();
    keys.connect_key_pressed(move |_, key, _, state| {
        if !(state & gtk::accelerator_get_default_mod_mask()).is_empty() {
            return glib::Propagation::Proceed;
        }
        let k = key.to_lower();
        if k == gdk::Key::Escape || k == gdk::Key::F3 || k == gdk::Key::q {
            if let Some(w) = w.upgrade() {
                w.close();
            }
            return glib::Propagation::Stop;
        }
        if let Some(tv) = &tv {
            let btn = match k {
                gdk::Key::w => Some(&tv.wrap),
                gdk::Key::h => Some(&tv.hex),
                gdk::Key::l => Some(&tv.lines),
                _ => None,
            };
            if let Some(b) = btn {
                b.set_active(!b.is_active());
                return glib::Propagation::Stop;
            }
        }
        glib::Propagation::Proceed
    });
    win.add_controller(keys);
    // keep the text state alive as long as the window
    let keep = text_view.clone();
    win.connect_destroy(move |_| {
        let _ = &keep;
    });
    win.present();
    if let Some(tv) = text_view {
        tv.view.grab_focus();
    }
}

fn read_up_to(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}
