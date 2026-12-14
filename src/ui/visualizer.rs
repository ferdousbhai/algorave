//! Native Cairo audio visualizer: real-time mirrored logarithmic FFT spectrum
//! and oscilloscope waveform following the live Omarchy theme tokens.

use crate::engine::{AudioFrame, PlaybackState};
use gtk::prelude::*;
use omui::{Theme, Tokens};
use std::cell::RefCell;
use std::rc::Rc;

struct VisState {
    playback: PlaybackState,
    spectrum: Vec<u8>,
    waveform: Vec<u8>,
    cycle: f64,
    bpm: Option<u16>,
    accent: (f64, f64, f64),
    ink: (f64, f64, f64),
    border: (f64, f64, f64),
    danger: (f64, f64, f64),
}

pub struct Visualizer {
    pub root: gtk::Box,
    area: gtk::DrawingArea,
    status_label: gtk::Label,
    meta_label: gtk::Label,
    state: Rc<RefCell<VisState>>,
}

impl Visualizer {
    pub fn new(theme: &Rc<Theme>) -> Rc<Self> {
        let tokens = theme.tokens();
        let state = Rc::new(RefCell::new(VisState {
            playback: PlaybackState::Stopped,
            spectrum: vec![0; 48],
            waveform: vec![128; 64],
            cycle: 0.0,
            bpm: None,
            accent: parse_hex(&tokens.accent).unwrap_or((0.78, 0.49, 1.0)),
            ink: parse_hex(&tokens.text).unwrap_or((0.92, 0.92, 0.96)),
            border: parse_hex(&tokens.border).unwrap_or((0.25, 0.25, 0.3)),
            danger: parse_hex(&tokens.danger).unwrap_or((0.95, 0.35, 0.45)),
        }));

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .css_classes(["visualizer-card"])
            .build();

        let header = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .css_classes(["visualizer-bar"])
            .build();
        let status_label =
            gtk::Label::builder().xalign(0.0).hexpand(true).css_classes(["caption", "monospace", "vis-status"]).build();
        omui::i18n::bind_label(&status_label, "STOPPED");
        let meta_label =
            gtk::Label::builder().xalign(1.0).css_classes(["caption", "monospace", "dim-label", "numeric"]).build();
        omui::i18n::bind_label(&meta_label, "Press Play or pick a vibe");
        header.append(&status_label);
        header.append(&meta_label);

        let area = gtk::DrawingArea::builder().content_height(78).hexpand(true).build();
        area.set_accessible_role(gtk::AccessibleRole::Img);

        let draw_state = state.clone();
        area.set_draw_func(move |_area, cr, width, height| {
            let st = draw_state.borrow();
            let w = f64::from(width);
            let h = f64::from(height);
            if w <= 2.0 || h <= 2.0 {
                return;
            }
            let inset = 12.0;
            let plot_w = (w - inset * 2.0).max(1.0);
            let wave_y = h * 0.27;
            let spec_y = h * 0.72;
            let wave_amp = h * 0.19;
            let bar_amp = h * 0.24;

            let (ar, ag, ab) = if st.playback == PlaybackState::Error { st.danger } else { st.accent };
            let (ir, ig, ib) = st.ink;
            let (br, bg, bb) = st.border;

            // Subtle guide baselines for oscilloscope and mirrored spectrum.
            cr.set_source_rgba(br, bg, bb, 0.45);
            cr.set_line_width(1.0);
            for y in [wave_y, spec_y] {
                cr.move_to(inset, y);
                cr.line_to(w - inset, y);
                let _ = cr.stroke();
            }

            // Mirrored logarithmic FFT spectrum bars.
            let active = st.playback.is_active();
            let bars = st.spectrum.len().max(1);
            let step = plot_w / (bars as f64);
            let bar_w = (step - 2.5).max(1.5);
            for (idx, &raw) in st.spectrum.iter().enumerate() {
                let level = if active { f64::from(raw) / 255.0 } else { 0.0 };
                let half_h = (level * bar_amp).max(1.5);
                let alpha = if active { 0.30 + level * 0.68 } else { 0.16 };
                cr.set_source_rgba(ar, ag, ab, alpha);
                let x = inset + (idx as f64) * step;
                cr.rectangle(x, spec_y - half_h, bar_w, half_h * 2.0);
                let _ = cr.fill();
            }

            // Time-domain waveform trace.
            cr.set_source_rgba(ir, ig, ib, if active { 0.88 } else { 0.24 });
            cr.set_line_width(1.5);
            if active && st.waveform.len() >= 2 {
                let denom = (st.waveform.len() - 1) as f64;
                for (idx, &sample) in st.waveform.iter().enumerate() {
                    let x = inset + ((idx as f64) / denom) * plot_w;
                    let norm = (f64::from(sample) - 128.0) / 128.0;
                    let y = wave_y + norm * wave_amp;
                    if idx == 0 {
                        cr.move_to(x, y);
                    } else {
                        cr.line_to(x, y);
                    }
                }
            } else {
                cr.move_to(inset, wave_y);
                cr.line_to(w - inset, wave_y);
            }
            let _ = cr.stroke();
        });

        root.append(&header);
        root.append(&area);

        let vis = Rc::new(Self { root, area, status_label, meta_label, state });

        let weak = Rc::downgrade(&vis);
        theme.on_change(&vis.area, move |tokens| {
            if let Some(v) = weak.upgrade() {
                v.apply_tokens(tokens);
            }
        });

        vis
    }

    fn apply_tokens(&self, tokens: &Tokens) {
        {
            let mut st = self.state.borrow_mut();
            st.accent = parse_hex(&tokens.accent).unwrap_or(st.accent);
            st.ink = parse_hex(&tokens.text).unwrap_or(st.ink);
            st.border = parse_hex(&tokens.border).unwrap_or(st.border);
            st.danger = parse_hex(&tokens.danger).unwrap_or(st.danger);
        }
        self.area.queue_draw();
    }

    pub fn set_state(&self, playback: PlaybackState, bpm: Option<u16>, cycle: f64) {
        {
            let mut st = self.state.borrow_mut();
            st.playback = playback.clone();
            st.bpm = bpm;
            st.cycle = cycle;
            if !playback.is_active() {
                st.spectrum.fill(0);
                st.waveform.fill(128);
            }
        }
        self.refresh_labels();
        self.area.queue_draw();
    }

    pub fn refresh_labels(&self) {
        let playback = self.state.borrow().playback.clone();
        let status_text = match playback {
            PlaybackState::Playing => omui::tr("LIVE"),
            PlaybackState::Transitioning => omui::tr("CROSSFADING"),
            PlaybackState::Loading => omui::tr("LOADING"),
            PlaybackState::Error => omui::tr("ERROR"),
            PlaybackState::Stopped => omui::tr("STOPPED"),
        };
        self.status_label.set_label(&status_text);
        omui::set_class(&self.status_label, "accent", playback == PlaybackState::Playing);
        omui::set_class(&self.status_label, "warning", playback == PlaybackState::Transitioning);
        omui::set_class(&self.status_label, "error", playback == PlaybackState::Error);
        self.update_meta();
    }

    pub fn push_frame(&self, frame: &AudioFrame) {
        {
            let mut st = self.state.borrow_mut();
            if !frame.spectrum.is_empty() {
                st.spectrum.clone_from(&frame.spectrum);
            }
            if !frame.waveform.is_empty() {
                st.waveform.clone_from(&frame.waveform);
            }
            st.cycle = frame.cycle;
        }
        self.update_meta();
        self.area.queue_draw();
    }

    fn update_meta(&self) {
        let st = self.state.borrow();
        if !st.playback.is_active() {
            self.meta_label.set_label(&omui::tr("Press Play or pick a vibe"));
            return;
        }
        let bpm_str = st.bpm.map(|b| omui::trf("{} BPM", &[&b])).unwrap_or_else(|| omui::tr("120 BPM"));
        let cyc = format!("{:.1}", st.cycle);
        let cyc_str = omui::trf("Cycle {}", &[&cyc]);
        self.meta_label.set_label(&format!("{bpm_str}  ·  {cyc_str}"));
    }
}

fn parse_hex(hex: &str) -> Option<(f64, f64, f64)> {
    let h = hex.trim().strip_prefix('#')?;
    if h.len() < 6 {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    Some((f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0))
}
