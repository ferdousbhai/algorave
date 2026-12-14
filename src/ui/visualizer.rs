//! Native Cairo audio visualizer: luminous single-horizon mirrored logarithmic
//! FFT spectrum and bloomed oscilloscope waveform following live Omarchy tokens.

use crate::engine::{AudioFrame, PlaybackState};
use gtk::{cairo, prelude::*};
use omui::{Theme, Tokens};
use std::cell::RefCell;
use std::rc::Rc;

struct VisState {
    playback: PlaybackState,
    spectrum: Vec<u8>,
    display: Vec<f64>,
    waveform: Vec<u8>,
    cycle: f64,
    bpm: Option<u16>,
    accent: (f64, f64, f64),
    ink: (f64, f64, f64),
    danger: (f64, f64, f64),
    light: bool,
    radius: i32,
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
            display: vec![0.0; 48],
            waveform: vec![128; 64],
            cycle: 0.0,
            bpm: None,
            accent: parse_hex(&tokens.accent).unwrap_or((0.78, 0.49, 1.0)),
            ink: parse_hex(&tokens.text).unwrap_or((0.92, 0.92, 0.96)),
            danger: parse_hex(&tokens.danger).unwrap_or((0.95, 0.35, 0.45)),
            light: tokens.light,
            radius: theme.radius(),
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

        let area = gtk::DrawingArea::builder().content_height(132).hexpand(true).build();
        area.set_accessible_role(gtk::AccessibleRole::Img);

        let draw_state = state.clone();
        area.set_draw_func(move |_area, cr, width, height| {
            let st = draw_state.borrow();
            let w = f64::from(width);
            let h = f64::from(height);
            if w <= 2.0 || h <= 2.0 {
                return;
            }

            let mid_y = h * 0.54;
            let bar_amp = h * 0.42;
            let wave_amp = h * 0.28;
            let (ar, ag, ab) = if st.playback == PlaybackState::Error { st.danger } else { st.accent };
            let (ir, ig, ib) = st.ink;
            let active = st.playback.is_active();

            if !active {
                // Idle: one calm horizon line fading gently to nothing at both edges.
                let horizon = cairo::LinearGradient::new(0.0, mid_y, w, mid_y);
                horizon.add_color_stop_rgba(0.0, ir, ig, ib, 0.0);
                horizon.add_color_stop_rgba(0.18, ir, ig, ib, 0.14);
                horizon.add_color_stop_rgba(0.50, ir, ig, ib, 0.20);
                horizon.add_color_stop_rgba(0.82, ir, ig, ib, 0.14);
                horizon.add_color_stop_rgba(1.0, ir, ig, ib, 0.0);
                let _ = cr.set_source(&horizon);
                cr.set_line_width(1.0);
                cr.move_to(0.0, mid_y);
                cr.line_to(w, mid_y);
                let _ = cr.stroke();
                return;
            }

            let energy =
                if st.display.is_empty() { 0.0 } else { st.display.iter().sum::<f64>() / (st.display.len() as f64) };

            // Draw live field inside an offscreen group so horizontal edge fading stays seamless.
            cr.push_group();

            // Subtle central ambient aura scaled by live energy (with a quiet floor while live).
            let glow_alpha = (0.045 + energy * 0.12).min(0.18);
            let aura = cairo::RadialGradient::new(w * 0.5, mid_y, 2.0, w * 0.5, mid_y, (w * 0.46).max(60.0));
            aura.add_color_stop_rgba(0.0, ar, ag, ab, glow_alpha);
            aura.add_color_stop_rgba(1.0, ar, ag, ab, 0.0);
            let _ = cr.set_source(&aura);
            cr.rectangle(0.0, 0.0, w, h);
            let _ = cr.fill();

            // Mirrored harmonic spectrum bars filled once with a vertical accent luminance gradient.
            let bars = st.display.len().max(1);
            let step = w / (bars as f64);
            let bar_w = (step * 0.48).max(1.5);
            let rounded = st.radius > 0;
            let cap_r = if rounded { (bar_w * 0.5).min(4.0) } else { 0.0 };

            let grad = cairo::LinearGradient::new(0.0, mid_y - bar_amp, 0.0, mid_y + bar_amp);
            grad.add_color_stop_rgba(0.0, ar, ag, ab, 0.02);
            grad.add_color_stop_rgba(0.5, ar, ag, ab, if st.light { 0.72 } else { 0.85 });
            grad.add_color_stop_rgba(1.0, ar, ag, ab, 0.02);

            cr.new_path();
            for (idx, &level) in st.display.iter().enumerate() {
                let half_h = (level * bar_amp).max(1.4);
                let x = (idx as f64) * step + (step - bar_w) * 0.5;
                let y = mid_y - half_h;
                let total_h = half_h * 2.0;
                if cap_r > 0.0 && total_h > cap_r * 2.0 {
                    rounded_rect(cr, x, y, bar_w, total_h, cap_r);
                } else {
                    cr.rectangle(x, y, bar_w, total_h);
                }
            }
            let _ = cr.set_source(&grad);
            let _ = cr.fill();

            // Smooth quadratic-midpoint waveform curve stroked twice: soft accent bloom + crisp ink trace.
            let build_wave_path = |cr: &cairo::Context| {
                cr.new_path();
                if st.waveform.len() >= 2 {
                    let denom = (st.waveform.len() - 1) as f64;
                    let pt = |i: usize| -> (f64, f64) {
                        let x = ((i as f64) / denom) * w;
                        let norm = (f64::from(st.waveform[i]) - 128.0) / 128.0;
                        (x, mid_y + norm * wave_amp)
                    };
                    let (x0, y0) = pt(0);
                    cr.move_to(x0, y0);
                    for i in 1..st.waveform.len() {
                        let (px, py) = pt(i - 1);
                        let (cx, cy) = pt(i);
                        let mx = (px + cx) * 0.5;
                        let my = (py + cy) * 0.5;
                        cr.curve_to(px, py, px, py, mx, my);
                    }
                    let (lx, ly) = pt(st.waveform.len() - 1);
                    cr.line_to(lx, ly);
                } else {
                    cr.move_to(0.0, mid_y);
                    cr.line_to(w, mid_y);
                }
            };

            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_line_join(cairo::LineJoin::Round);

            build_wave_path(cr);
            cr.set_source_rgba(ar, ag, ab, if st.light { 0.14 } else { 0.11 });
            cr.set_line_width(5.5);
            let _ = cr.stroke();

            build_wave_path(cr);
            cr.set_source_rgba(ir, ig, ib, if st.light { 0.70 } else { 0.85 });
            cr.set_line_width(1.25);
            let _ = cr.stroke();

            let _ = cr.pop_group_to_source();

            // Mask both horizontal edges smoothly over the outer 8% of width.
            let mask = cairo::LinearGradient::new(0.0, 0.0, w, 0.0);
            mask.add_color_stop_rgba(0.0, 0.0, 0.0, 0.0, 0.0);
            mask.add_color_stop_rgba(0.08, 0.0, 0.0, 0.0, 1.0);
            mask.add_color_stop_rgba(0.92, 0.0, 0.0, 0.0, 1.0);
            mask.add_color_stop_rgba(1.0, 0.0, 0.0, 0.0, 0.0);
            let _ = cr.mask(&mask);
        });

        root.append(&header);
        root.append(&area);

        let vis = Rc::new(Self { root, area, status_label, meta_label, state });

        let weak = Rc::downgrade(&vis);
        let theme_weak = Rc::downgrade(theme);
        theme.on_change(&vis.area, move |tokens| {
            if let Some(v) = weak.upgrade() {
                let r = theme_weak.upgrade().map(|t| t.radius()).unwrap_or(0);
                v.apply_tokens(tokens, r);
            }
        });

        vis
    }

    fn apply_tokens(&self, tokens: &Tokens, radius: i32) {
        {
            let mut st = self.state.borrow_mut();
            st.accent = parse_hex(&tokens.accent).unwrap_or(st.accent);
            st.ink = parse_hex(&tokens.text).unwrap_or(st.ink);
            st.danger = parse_hex(&tokens.danger).unwrap_or(st.danger);
            st.light = tokens.light;
            st.radius = radius;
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
                st.display.fill(0.0);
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
                if st.display.len() != frame.spectrum.len() {
                    st.display.resize(frame.spectrum.len(), 0.0);
                }
                for (d, &raw) in st.display.iter_mut().zip(frame.spectrum.iter()) {
                    let target = f64::from(raw) / 255.0;
                    let rate = if target > *d { 0.35 } else { 0.10 };
                    *d += (target - *d) * rate;
                }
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

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -pi * 0.5, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, pi * 0.5);
    cr.arc(x + r, y + h - r, r, pi * 0.5, pi);
    cr.arc(x + r, y + r, r, pi, pi * 1.5);
    cr.close_path();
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
