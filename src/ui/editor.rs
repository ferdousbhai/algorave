//! Native GTK 4 Strudel pattern editor with lightweight syntax tinting and
//! real-time beat-synchronized active mini-notation token highlighting.

use gtk::prelude::*;
use omui::{Theme, Tokens};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const KEYWORDS: &[&str] = &[
    "stack",
    "cat",
    "seq",
    "arrange",
    "xfade",
    "signal",
    "note",
    "chord",
    "sound",
    "sine",
    "cosine",
    "saw",
    "tri",
    "square",
    "rand",
    "perlin",
    "irand",
    "brand",
    "brandBy",
    "choose",
    "chooseCycles",
    "wchoose",
    "run",
    "silence",
    "rev",
    "fast",
    "slow",
    "ply",
    "add",
    "sub",
    "mul",
    "div",
    "gain",
];

pub struct PatternEditor {
    pub root: gtk::ScrolledWindow,
    pub view: gtk::TextView,
    buffer: gtk::TextBuffer,
    tag_string: gtk::TextTag,
    tag_comment: gtk::TextTag,
    tag_keyword: gtk::TextTag,
    tag_number: gtk::TextTag,
    tag_active: gtk::TextTag,
    programmatic: Cell<bool>,
    last_ranges: RefCell<Vec<(usize, usize)>>,
}

impl PatternEditor {
    pub fn new(theme: &Rc<Theme>, on_user_edit: impl Fn() + 'static) -> Rc<Self> {
        let buffer = gtk::TextBuffer::new(None);
        let tag_table = buffer.tag_table();

        let tag_string = gtk::TextTag::new(Some("strudel-string"));
        let tag_comment = gtk::TextTag::new(Some("strudel-comment"));
        let tag_keyword = gtk::TextTag::new(Some("strudel-keyword"));
        let tag_number = gtk::TextTag::new(Some("strudel-number"));
        let tag_active = gtk::TextTag::new(Some("strudel-active"));

        tag_table.add(&tag_comment);
        tag_table.add(&tag_number);
        tag_table.add(&tag_keyword);
        tag_table.add(&tag_string);
        tag_table.add(&tag_active);

        let view = gtk::TextView::builder()
            .buffer(&buffer)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .left_margin(14)
            .right_margin(14)
            .top_margin(12)
            .bottom_margin(12)
            .pixels_above_lines(2)
            .pixels_below_lines(2)
            .css_classes(["pattern-editor", "monospace"])
            .build();
        view.update_property(&[gtk::accessible::Property::Label("Strudel pattern editor")]);

        let root = gtk::ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .child(&view)
            .css_classes(["editor-frame"])
            .build();

        let editor = Rc::new(Self {
            root,
            view,
            buffer,
            tag_string,
            tag_comment,
            tag_keyword,
            tag_number,
            tag_active,
            programmatic: Cell::new(false),
            last_ranges: RefCell::new(Vec::new()),
        });

        editor.apply_tokens(&theme.tokens());
        let weak = Rc::downgrade(&editor);
        theme.on_change(&editor.view, move |tokens| {
            if let Some(ed) = weak.upgrade() {
                ed.apply_tokens(tokens);
            }
        });

        let weak = Rc::downgrade(&editor);
        editor.buffer.connect_changed(move |_| {
            if let Some(ed) = weak.upgrade() {
                ed.rehighlight_syntax();
                if !ed.programmatic.get() {
                    ed.clear_playback_highlights();
                    on_user_edit();
                }
            }
        });

        editor
    }

    fn apply_tokens(&self, tokens: &Tokens) {
        self.tag_string.set_foreground(Some(&tokens.accent));
        self.tag_comment.set_foreground(Some(&tokens.dim_text));
        self.tag_keyword.set_foreground(Some(&tokens.success));
        self.tag_keyword.set_weight(600);
        self.tag_number.set_foreground(Some(&tokens.warning));
        self.tag_active.set_background(Some(&tokens.accent));
        self.tag_active.set_foreground(Some(contrast_on(&tokens.accent)));
        self.tag_active.set_weight(700);
    }

    pub fn text(&self) -> String {
        let (start, end) = self.buffer.bounds();
        self.buffer.text(&start, &end, false).to_string()
    }

    pub fn set_text(&self, code: &str) {
        if self.text() == code {
            return;
        }
        self.programmatic.set(true);
        self.buffer.set_text(code);
        self.programmatic.set(false);
        self.last_ranges.borrow_mut().clear();
        self.rehighlight_syntax();
    }

    pub fn clear_playback_highlights(&self) {
        if self.last_ranges.borrow().is_empty() {
            return;
        }
        self.last_ranges.borrow_mut().clear();
        let (start, end) = self.buffer.bounds();
        self.buffer.remove_tag(&self.tag_active, &start, &end);
    }

    /// Highlight active mini-notation character spans reported by Strudel's `hap.context.locations`.
    /// Offsets arrive as UTF-16 code units from JS; convert cleanly to GTK Unicode char offsets.
    pub fn set_playback_highlights(&self, ranges: &[(usize, usize)]) {
        if *self.last_ranges.borrow() == ranges {
            return;
        }
        *self.last_ranges.borrow_mut() = ranges.to_vec();

        let (start, end) = self.buffer.bounds();
        self.buffer.remove_tag(&self.tag_active, &start, &end);
        if ranges.is_empty() {
            return;
        }

        let text = self.text();
        let char_count = text.chars().count();
        let utf16_to_char = build_utf16_map(&text);

        for &(raw_from, raw_to) in ranges {
            if raw_to <= raw_from {
                continue;
            }
            let from = map_utf16(&utf16_to_char, raw_from).min(char_count);
            let to = map_utf16(&utf16_to_char, raw_to).min(char_count);
            if to <= from {
                continue;
            }
            let s_iter = self.buffer.iter_at_offset(from as i32);
            let e_iter = self.buffer.iter_at_offset(to as i32);
            self.buffer.apply_tag(&self.tag_active, &s_iter, &e_iter);
        }
    }

    fn rehighlight_syntax(&self) {
        let (start, end) = self.buffer.bounds();
        self.buffer.remove_tag(&self.tag_string, &start, &end);
        self.buffer.remove_tag(&self.tag_comment, &start, &end);
        self.buffer.remove_tag(&self.tag_keyword, &start, &end);
        self.buffer.remove_tag(&self.tag_number, &start, &end);

        let text = self.text();
        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        let mut i = 0usize;

        while i < len {
            let ch = chars[i];
            // Line comment `// ...`
            if ch == '/' && i + 1 < len && chars[i + 1] == '/' {
                let s = i;
                i += 2;
                while i < len && chars[i] != '\n' {
                    i += 1;
                }
                self.apply_char_tag(&self.tag_comment, s, i);
                continue;
            }
            // Quoted string (`"..."`, `'...'`, `` `...` ``)
            if matches!(ch, '"' | '\'' | '`') {
                let quote = ch;
                let s = i;
                i += 1;
                while i < len {
                    if chars[i] == '\\' && i + 1 < len {
                        i += 2;
                        continue;
                    }
                    if chars[i] == quote {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                self.apply_char_tag(&self.tag_string, s, i);
                continue;
            }
            // Identifier / keyword
            if ch.is_ascii_alphabetic() || ch == '_' {
                let s = i;
                i += 1;
                while i < len && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let word: String = chars[s..i].iter().collect();
                let is_short_fn = matches!(word.as_str(), "s" | "n") && i < len && chars[i] == '(';
                if is_short_fn || KEYWORDS.contains(&word.as_str()) {
                    self.apply_char_tag(&self.tag_keyword, s, i);
                }
                continue;
            }
            // Numeric literal
            if ch.is_ascii_digit() || (ch == '.' && i + 1 < len && chars[i + 1].is_ascii_digit()) {
                let prev_ident = i > 0 && (chars[i - 1].is_ascii_alphanumeric() || chars[i - 1] == '_');
                if !prev_ident {
                    let s = i;
                    i += 1;
                    while i < len && (chars[i].is_ascii_digit() || chars[i] == '.') {
                        i += 1;
                    }
                    self.apply_char_tag(&self.tag_number, s, i);
                    continue;
                }
            }
            i += 1;
        }
    }

    fn apply_char_tag(&self, tag: &gtk::TextTag, from: usize, to: usize) {
        let s = self.buffer.iter_at_offset(from as i32);
        let e = self.buffer.iter_at_offset(to as i32);
        self.buffer.apply_tag(tag, &s, &e);
    }
}

fn contrast_on(hex: &str) -> &'static str {
    let h = hex.trim().strip_prefix('#').unwrap_or("");
    if h.len() < 6 {
        return "#0b0b0e";
    }
    let r = u8::from_str_radix(&h[0..2], 16).unwrap_or(200) as f64;
    let g = u8::from_str_radix(&h[2..4], 16).unwrap_or(200) as f64;
    let b = u8::from_str_radix(&h[4..6], 16).unwrap_or(200) as f64;
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if luma > 140.0 { "#0b0b0e" } else { "#ffffff" }
}

fn build_utf16_map(text: &str) -> Vec<usize> {
    let mut map = Vec::with_capacity(text.len() + 1);
    for (char_idx, ch) in text.chars().enumerate() {
        for _ in 0..ch.len_utf16() {
            map.push(char_idx);
        }
    }
    map.push(text.chars().count());
    map
}

fn map_utf16(map: &[usize], offset: usize) -> usize {
    map.get(offset).copied().unwrap_or_else(|| *map.last().unwrap_or(&0))
}
