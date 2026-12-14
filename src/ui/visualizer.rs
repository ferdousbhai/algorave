//! Native Cairo audio visualizer grounded in Omarchy's established visual craft
//! (`omarchy/shell/plugins/voice/{Voice.qml, RibbonsEffect.qml, HaloEffect.qml}`):
//! - Tri-tone HSL-shifted luminous palette (`glow_cool`, `phase`, `glow_warm`, `glow_core`)
//!   derived live from `colors.toml` accent/danger tokens.
//! - Polarity-aware additive light blending (`Operator::Add` on dark themes, `Operator::Over`
//!   on light themes) inside an edge-feathered offscreen group.
//! - Tapered harmonic frequency ribbons (`sin²(πu)` edge pinch) with translucent veils and
//!   multi-sleeve optical glow strokes, layered with tri-tone mirrored FFT bars, gravity
//!   peak-hold glints, a bloomed oscilloscope trace, and subtle energy-reactive motes.

use crate::engine::{AudioFrame, PlaybackState};
use gtk::{cairo, prelude::*};
use omui::{Theme, Tokens};
use std::cell::RefCell;
use std::f64::consts::PI;
use std::rc::Rc;

type Rgb = (f64, f64, f64);

struct VisState {
    playback: PlaybackState,
    spectrum: Vec<u8>,
    display: Vec<f64>,
    peaks: Vec<f64>,
    waveform: Vec<f64>,
    sub_energy: f64,
    mid_energy: f64,
    high_energy: f64,
    cycle: f64,
    bpm: Option<u16>,
    accent: Rgb,
    ink: Rgb,
    danger: Rgb,
    light: bool,
    radius: i32,
}

#[derive(Clone, Copy)]
struct LuminousPalette {
    phase: Rgb,
    cool: Rgb,
    warm: Rgb,
    core: Rgb,
    ink: Rgb,
    light: bool,
}

impl LuminousPalette {
    /// Derives Omarchy's tri-tone luminous palette from the active theme accent/danger,
    /// matching `omarchy/shell/plugins/voice/Voice.qml` (`glowCool`, `glowWarm`, `glowCore`).
    fn from_state(st: &VisState) -> Self {
        let base = match st.playback {
            PlaybackState::Error => st.danger,
            PlaybackState::Transitioning => hsl_shift(st.accent, 0.05, 0.03),
            _ => st.accent,
        };
        // Analogous tri-tone harmony (±34° HSL shift) keeps every Omarchy theme cohesive
        // while giving warm sub-bass, theme-accent mids, and cool airy highs.
        let warm = hsl_shift(base, -0.095, 0.0);
        let cool = hsl_shift(base, 0.095, 0.02);
        let core = if st.light {
            scale_lightness(base, 0.68)
        } else {
            let lifted = scale_lightness(base, 1.85);
            lerp_rgb(base, lifted, 0.65)
        };
        Self { phase: base, cool, warm, core, ink: st.ink, light: st.light }
    }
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
            peaks: vec![0.0; 48],
            waveform: vec![0.0; 64],
            sub_energy: 0.0,
            mid_energy: 0.0,
            high_energy: 0.0,
            cycle: 0.0,
            bpm: None,
            accent: parse_hex(&tokens.accent).unwrap_or((1.0, 0.84, 0.04)),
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

        let area = gtk::DrawingArea::builder().content_height(144).hexpand(true).build();
        area.set_accessible_role(gtk::AccessibleRole::Img);

        let draw_state = state.clone();
        area.set_draw_func(move |_area, cr, width, height| {
            let st = draw_state.borrow();
            draw_visualizer(cr, f64::from(width), f64::from(height), &st);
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
                st.peaks.fill(0.0);
                st.waveform.fill(0.0);
                st.sub_energy = 0.0;
                st.mid_energy = 0.0;
                st.high_energy = 0.0;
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
                let n = frame.spectrum.len();
                if st.display.len() != n {
                    st.display.resize(n, 0.0);
                    st.peaks.resize(n, 0.0);
                }
                for i in 0..n {
                    let target = f64::from(frame.spectrum[i]) / 255.0;
                    // Fast transient attack, silky logarithmic release.
                    let rate = if target > st.display[i] { 0.42 } else { 0.12 };
                    st.display[i] += (target - st.display[i]) * rate;
                    // Peak-hold glints snap up immediately and drift down with gentle gravity.
                    if st.display[i] >= st.peaks[i] {
                        st.peaks[i] = st.display[i];
                    } else {
                        st.peaks[i] = (st.peaks[i] - 0.011).max(st.display[i]);
                    }
                }
                let sub_end = (n / 5).max(1);
                let mid_end = ((n * 3) / 5).max(sub_end + 1).min(n);
                let sub = mean(&st.display[..sub_end]);
                let mid = mean(&st.display[sub_end..mid_end]);
                let high = mean(&st.display[mid_end..]);
                st.sub_energy += (sub - st.sub_energy) * 0.32;
                st.mid_energy += (mid - st.mid_energy) * 0.28;
                st.high_energy += (high - st.high_energy) * 0.30;
            }
            if !frame.waveform.is_empty() {
                if st.waveform.len() != frame.waveform.len() {
                    st.waveform.resize(frame.waveform.len(), 0.0);
                }
                for (dst, &raw) in st.waveform.iter_mut().zip(frame.waveform.iter()) {
                    let norm = (f64::from(raw) - 128.0) / 128.0;
                    *dst += (norm - *dst) * 0.58;
                }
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

fn draw_visualizer(cr: &cairo::Context, w: f64, h: f64, st: &VisState) {
    if w <= 2.0 || h <= 2.0 {
        return;
    }

    let mid_y = h * 0.52;
    let pal = LuminousPalette::from_state(st);
    let active = st.playback.is_active();

    if !active {
        draw_idle_horizon(cr, w, h, mid_y, pal);
        return;
    }

    let energy = mean(&st.display);
    let pulse = (0.35 + energy * 1.15 + st.sub_energy * 0.35).clamp(0.35, 1.35);
    let turn = st.cycle * 2.0 * PI;
    let transitioning = st.playback == PlaybackState::Transitioning;

    // Composite inside an offscreen group so additive light blending and outer edge
    // feathering stay spotless on every Omarchy dark and light theme.
    cr.push_group();
    cr.set_operator(if pal.light { cairo::Operator::Over } else { cairo::Operator::Add });

    draw_ambient_air(cr, w, h, mid_y, pal, pulse);
    draw_harmonic_ribbons(cr, w, h, mid_y, pal, st, turn, pulse, transitioning);
    draw_spectrum_field(cr, w, h, mid_y, pal, st);
    draw_oscilloscope_trace(cr, w, h, mid_y, pal, st, pulse);
    draw_floating_motes(cr, w, h, mid_y, pal, energy, turn);

    let _ = cr.pop_group_to_source();
    cr.set_operator(cairo::Operator::Over);

    // Smooth horizontal edge mist over the outer 9% of width so the field floats unboxed.
    let mask = cairo::LinearGradient::new(0.0, 0.0, w, 0.0);
    mask.add_color_stop_rgba(0.0, 0.0, 0.0, 0.0, 0.0);
    mask.add_color_stop_rgba(0.09, 0.0, 0.0, 0.0, 1.0);
    mask.add_color_stop_rgba(0.91, 0.0, 0.0, 0.0, 1.0);
    mask.add_color_stop_rgba(1.0, 0.0, 0.0, 0.0, 0.0);
    let _ = cr.mask(&mask);
}

fn draw_idle_horizon(cr: &cairo::Context, w: f64, h: f64, mid_y: f64, pal: LuminousPalette) {
    // Whisper-soft center accent breath even at rest so the instrument stage feels poised.
    let _ = cr.save();
    cr.translate(w * 0.5, mid_y);
    cr.scale(1.0, (h * 0.42 / w).clamp(0.05, 0.5));
    let breath = cairo::RadialGradient::new(0.0, 0.0, 0.0, 0.0, 0.0, w * 0.36);
    let (pr, pg, pb) = pal.phase;
    breath.add_color_stop_rgba(0.0, pr, pg, pb, if pal.light { 0.055 } else { 0.065 });
    breath.add_color_stop_rgba(1.0, pr, pg, pb, 0.0);
    let _ = cr.set_source(&breath);
    cr.rectangle(-w * 0.5, -w * 0.5, w, w);
    let _ = cr.fill();
    let _ = cr.restore();

    // Calm tapered horizon line fading smoothly to zero at both edges.
    let (ir, ig, ib) = pal.ink;
    let horizon = cairo::LinearGradient::new(0.0, mid_y, w, mid_y);
    horizon.add_color_stop_rgba(0.0, ir, ig, ib, 0.0);
    horizon.add_color_stop_rgba(0.16, ir, ig, ib, 0.11);
    horizon.add_color_stop_rgba(0.50, pr, pg, pb, if pal.light { 0.32 } else { 0.36 });
    horizon.add_color_stop_rgba(0.84, ir, ig, ib, 0.11);
    horizon.add_color_stop_rgba(1.0, ir, ig, ib, 0.0);
    let _ = cr.set_source(&horizon);
    cr.set_line_width(1.0);
    cr.move_to(0.0, mid_y);
    cr.line_to(w, mid_y);
    let _ = cr.stroke();
}

/// Elliptical tri-tone air behind the ribbons and spectrum (matching `RibbonsEffect.qml`).
fn draw_ambient_air(cr: &cairo::Context, w: f64, h: f64, mid_y: f64, pal: LuminousPalette, pulse: f64) {
    let _ = cr.save();
    cr.translate(w * 0.5, mid_y);
    cr.scale(1.0, (0.68 * h / w).clamp(0.08, 0.6));
    let air = cairo::RadialGradient::new(0.0, 0.0, 0.0, 0.0, 0.0, w * 0.52);
    let scale = if pal.light { 0.55 } else { 1.0 };
    let (pr, pg, pb) = pal.phase;
    let (cr_, cg, cb) = pal.cool;
    let (wr, wg, wb) = pal.warm;
    air.add_color_stop_rgba(0.0, pr, pg, pb, (0.16 * pulse * scale).min(0.24));
    air.add_color_stop_rgba(0.36, pr, pg, pb, (0.085 * pulse * scale).min(0.13));
    air.add_color_stop_rgba(0.70, cr_, cg, cb, (0.035 * pulse * scale).min(0.06));
    air.add_color_stop_rgba(1.0, wr, wg, wb, 0.0);
    let _ = cr.set_source(&air);
    cr.rectangle(-w * 0.55, -w * 0.55, w * 1.1, w * 1.1);
    let _ = cr.fill();
    let _ = cr.restore();
}

/// Three tapered audio-reactive silk ribbons inspired by Omarchy's `RibbonsEffect.qml`:
/// sub/bass (`warm`), mids (`phase`), and highs/air (`cool`), each with a translucent veil
/// and multi-sleeve luminous stroke.
#[allow(clippy::too_many_arguments)]
fn draw_harmonic_ribbons(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    mid_y: f64,
    pal: LuminousPalette,
    st: &VisState,
    turn: f64,
    pulse: f64,
    transitioning: bool,
) {
    let amp_max = h * 0.40;
    let steps = 88usize;
    let tones = [pal.cool, pal.warm, pal.phase];
    let band_levels = [
        (0.14 + st.high_energy * 0.86).clamp(0.14, 1.0),
        (0.18 + st.sub_energy * 0.92).clamp(0.18, 1.0),
        (0.16 + st.mid_energy * 0.88).clamp(0.16, 1.0),
    ];
    let freqs = [2.6, 1.35, 1.95];
    let speeds = [1.55, -0.85, 1.15];
    let braid_boost = if transitioning { 1.32 } else { 1.0 };

    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);

    for r in 0..3 {
        let tone = tones[r];
        let band = band_levels[r];
        let freq = freqs[r];
        let speed = speeds[r];
        let phase_off = (r as f64) * 2.094; // 120° phase spacing

        let mut pts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let u = (i as f64) / (steps as f64);
            let x = u * w;
            let spec = sample_display(&st.display, u);
            let env = taper(u);
            let carrier = (u * 2.0 * PI * freq + turn * speed + phase_off).sin();
            let harmonic = 0.34 * (u * 2.0 * PI * (freq * 2.0 + 0.5) - turn * speed * 1.7 + phase_off).sin();
            let y_off = env * amp_max * braid_boost * (0.22 * band + 0.64 * spec) * (carrier + harmonic);
            pts.push((x, mid_y + y_off));
        }

        // Translucent veil from the ribbon back to the horizon.
        let (tr, tg, tb) = tone;
        let veil_alpha = (if pal.light { 0.055 } else { 0.075 }) * (0.55 + 0.45 * band);
        let veil = cairo::LinearGradient::new(0.0, 0.0, w, 0.0);
        veil.add_color_stop_rgba(0.0, tr, tg, tb, 0.0);
        veil.add_color_stop_rgba(0.20, tr, tg, tb, veil_alpha * 0.65);
        veil.add_color_stop_rgba(0.50, tr, tg, tb, veil_alpha);
        veil.add_color_stop_rgba(0.80, tr, tg, tb, veil_alpha * 0.65);
        veil.add_color_stop_rgba(1.0, tr, tg, tb, 0.0);

        cr.new_path();
        cr.move_to(0.0, mid_y);
        for &(x, y) in &pts {
            cr.line_to(x, y);
        }
        cr.line_to(w, mid_y);
        cr.close_path();
        let _ = cr.set_source(&veil);
        let _ = cr.fill();

        // Multi-sleeve optical glow along the ribbon (outer bloom -> mid aura -> fine filament).
        let sleeves: [(f64, f64); 3] = if pal.light {
            [(7.0, 0.045), (3.0, 0.11), (1.15, 0.44)]
        } else {
            [(8.5, 0.055), (3.6, 0.14), (1.2, 0.56)]
        };
        let (cr_, cg, cb) = lerp_rgb(tone, pal.core, 0.35);
        for (width_px, alpha_base) in sleeves {
            let a = (alpha_base * (0.55 + 0.45 * pulse)).min(0.95);
            let along = cairo::LinearGradient::new(0.0, 0.0, w, 0.0);
            along.add_color_stop_rgba(0.0, tr, tg, tb, 0.0);
            along.add_color_stop_rgba(0.18, tr, tg, tb, a * 0.62);
            along.add_color_stop_rgba(0.50, cr_, cg, cb, a);
            along.add_color_stop_rgba(0.82, tr, tg, tb, a * 0.62);
            along.add_color_stop_rgba(1.0, tr, tg, tb, 0.0);

            cr.new_path();
            cr.move_to(pts[0].0, pts[0].1);
            for &(x, y) in &pts[1..] {
                cr.line_to(x, y);
            }
            let _ = cr.set_source(&along);
            cr.set_line_width(width_px);
            let _ = cr.stroke();
        }
    }
}

/// Mirrored logarithmic FFT spectrum with horizontal tri-tone chroma (`warm -> phase -> cool`),
/// vertical luminance gradient, Hyprland corner-radius fidelity, and floating peak-hold glints.
fn draw_spectrum_field(cr: &cairo::Context, w: f64, h: f64, mid_y: f64, pal: LuminousPalette, st: &VisState) {
    let bars = st.display.len().max(1);
    let bar_amp = h * 0.39;
    let step = w / (bars as f64);
    let bar_w = (step * 0.34).clamp(1.5, 4.5);
    let cap_r = if st.radius > 0 { (bar_w * 0.5).min(2.5) } else { 0.0 };

    for (idx, &level) in st.display.iter().enumerate() {
        let u = (idx as f64 + 0.5) / (bars as f64);
        let edge_lift = 0.40 + 0.60 * (PI * u).sin().powf(0.55);
        let scaled = (level * edge_lift).clamp(0.0, 1.0);
        let half_h = (scaled * bar_amp).max(1.2);
        let x = (idx as f64) * step + (step - bar_w) * 0.5;
        let y = mid_y - half_h;
        let total_h = half_h * 2.0;

        let bar_rgb = spectrum_color(pal, u);
        let tip_rgb = lerp_rgb(bar_rgb, pal.core, 0.40 * scaled);
        let center_a = if pal.light { 0.22 + 0.40 * scaled } else { 0.16 + 0.44 * scaled };
        let tip_a = if pal.light { 0.04 + 0.22 * scaled } else { 0.03 + 0.26 * scaled };

        let grad = cairo::LinearGradient::new(0.0, y, 0.0, y + total_h);
        grad.add_color_stop_rgba(0.0, tip_rgb.0, tip_rgb.1, tip_rgb.2, tip_a);
        grad.add_color_stop_rgba(0.5, bar_rgb.0, bar_rgb.1, bar_rgb.2, center_a);
        grad.add_color_stop_rgba(1.0, tip_rgb.0, tip_rgb.1, tip_rgb.2, tip_a);

        cr.new_path();
        if cap_r > 0.0 && total_h > cap_r * 2.0 {
            rounded_rect(cr, x, y, bar_w, total_h, cap_r);
        } else {
            cr.rectangle(x, y, bar_w, total_h);
        }
        let _ = cr.set_source(&grad);
        let _ = cr.fill();

        // Gravity peak-hold micro-glint floating cleanly above/below active bars.
        let peak_lvl = st.peaks.get(idx).copied().unwrap_or(0.0) * edge_lift;
        if peak_lvl > 0.08 {
            let peak_off = (peak_lvl * bar_amp).max(half_h + 2.5);
            let glint_h = 1.8;
            let glint_a = ((peak_lvl - 0.05) * if pal.light { 0.72 } else { 0.85 }).clamp(0.0, 0.9);
            let (cr_, cg, cb) = pal.core;
            cr.set_source_rgba(cr_, cg, cb, glint_a);
            if cap_r > 0.0 {
                rounded_rect(cr, x, mid_y - peak_off - glint_h * 0.5, bar_w, glint_h, 0.9);
            } else {
                cr.rectangle(x, mid_y - peak_off - glint_h * 0.5, bar_w, glint_h);
            }
            let _ = cr.fill();

            // Soft mirrored lower peak echo.
            cr.set_source_rgba(cr_, cg, cb, glint_a * 0.45);
            cr.rectangle(x, mid_y + peak_off - glint_h * 0.5, bar_w, glint_h);
            let _ = cr.fill();
        }
    }
}

/// Smooth quadratic-midpoint oscilloscope trace with Omarchy 3-sleeve optical bloom.
fn draw_oscilloscope_trace(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    mid_y: f64,
    pal: LuminousPalette,
    st: &VisState,
    pulse: f64,
) {
    let wave_amp = h * 0.27;
    let build_wave_path = |cr: &cairo::Context| {
        cr.new_path();
        if st.waveform.len() >= 2 {
            let denom = (st.waveform.len() - 1) as f64;
            let pt = |i: usize| -> (f64, f64) {
                let u = (i as f64) / denom;
                let pinch = (PI * u).sin().powf(0.45);
                (u * w, mid_y + st.waveform[i] * wave_amp * pinch)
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

    let sleeves: [(f64, Rgb, f64); 3] = if pal.light {
        [(7.0, pal.phase, 0.11 * pulse.min(1.1)), (2.8, pal.core, 0.28), (1.3, pal.ink, 0.80)]
    } else {
        [
            (8.0, pal.phase, 0.10 * pulse.min(1.2)),
            (3.2, pal.core, 0.28),
            (1.35, lerp_rgb(pal.core, pal.ink, 0.55), 0.92),
        ]
    };

    for (width_px, (r, g, b), alpha) in sleeves {
        build_wave_path(cr);
        cr.set_source_rgba(r, g, b, alpha.clamp(0.0, 1.0));
        cr.set_line_width(width_px);
        let _ = cr.stroke();
    }
}

/// Delicate floating energy motes inspired by `omarchy/shell/plugins/voice/effects/HaloEffect.qml`.
fn draw_floating_motes(cr: &cairo::Context, w: f64, h: f64, mid_y: f64, pal: LuminousPalette, energy: f64, turn: f64) {
    if energy < 0.06 {
        return;
    }
    let specks = [pal.cool, pal.core, pal.warm];
    let vis_scale = ((energy - 0.06) * 2.2).clamp(0.0, 1.0);
    for m in 0..8usize {
        let mf = m as f64;
        let lap = ((turn * 0.045) * (1.0 + (m % 3) as f64 * 0.35) + mf * 0.173).rem_euclid(1.0);
        let u = (0.14 + 0.72 * ((mf * 0.618_033_988_75 + turn * 0.012).rem_euclid(1.0))).clamp(0.12, 0.88);
        let dir = if m % 2 == 0 { -1.0 } else { 1.0 };
        let mx = u * w;
        let my = mid_y + dir * (h * 0.08 + h * 0.34 * lap * taper(u));
        let lit = (PI * lap).sin() * vis_scale * if pal.light { 0.55 } else { 0.78 };
        let radius = 1.05 + ((m % 3) as f64) * 0.35;
        let (r, g, b) = specks[m % 3];

        cr.set_source_rgba(r, g, b, lit * 0.18);
        cr.arc(mx, my, radius * 2.8, 0.0, 2.0 * PI);
        let _ = cr.fill();

        cr.set_source_rgba(r, g, b, lit);
        cr.arc(mx, my, radius, 0.0, 2.0 * PI);
        let _ = cr.fill();
    }
}

fn spectrum_color(pal: LuminousPalette, u: f64) -> Rgb {
    if u < 0.5 { lerp_rgb(pal.warm, pal.phase, u * 2.0) } else { lerp_rgb(pal.phase, pal.cool, (u - 0.5) * 2.0) }
}

fn sample_display(display: &[f64], u: f64) -> f64 {
    if display.is_empty() {
        return 0.0;
    }
    let pos = u.clamp(0.0, 1.0) * ((display.len() - 1) as f64);
    let idx = pos.floor() as usize;
    let frac = pos - (idx as f64);
    let a = display[idx];
    let b = display[(idx + 1).min(display.len() - 1)];
    a + (b - a) * frac
}

fn taper(u: f64) -> f64 {
    let s = (PI * u.clamp(0.0, 1.0)).sin();
    s * s
}

fn mean(slice: &[f64]) -> f64 {
    if slice.is_empty() { 0.0 } else { slice.iter().sum::<f64>() / (slice.len() as f64) }
}

fn lerp_rgb(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
}

fn rgb_to_hsl((r, g, b): Rgb) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d < 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if (max - r).abs() < 1e-6 {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) / 6.0
    } else if (max - g).abs() < 1e-6 {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h.rem_euclid(1.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

fn hsl_to_rgb((h, s, l): (f64, f64, f64)) -> Rgb {
    if s < 1e-6 {
        return (l, l, l);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let hue = |mut t: f64| -> f64 {
        t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (hue(h + 1.0 / 3.0), hue(h), hue(h - 1.0 / 3.0))
}

/// Omarchy `Voice.qml::shifted`: shifts hue by `turn` (in 0..1 turns), boosts saturation
/// gently when chromatic, and adjusts lightness by `lift`.
fn hsl_shift(base: Rgb, turn: f64, lift: f64) -> Rgb {
    let (h, s, l) = rgb_to_hsl(base);
    let next_l = (l + lift).clamp(0.0, 1.0);
    let next_s = if s < 0.06 { s } else { (s * 1.2 + 0.1).min(1.0) };
    hsl_to_rgb(((h + turn).rem_euclid(1.0), next_s, next_l))
}

fn scale_lightness(base: Rgb, factor: f64) -> Rgb {
    let (h, s, l) = rgb_to_hsl(base);
    hsl_to_rgb((h, s, (l * factor).clamp(0.0, 1.0)))
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI * 0.5, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI * 0.5);
    cr.arc(x + r, y + h - r, r, PI * 0.5, PI);
    cr.arc(x + r, y + r, r, PI, PI * 1.5);
    cr.close_path();
}

fn parse_hex(hex: &str) -> Option<Rgb> {
    let h = hex.trim().strip_prefix('#')?;
    if h.len() < 6 {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    Some((f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsl_roundtrip_and_shift_preserve_valid_rgb_bounds() {
        let accent = (1.0, 0.84, 0.04); // Omarchy fallback yellow
        let (h, s, l) = rgb_to_hsl(accent);
        let back = hsl_to_rgb((h, s, l));
        assert!((back.0 - accent.0).abs() < 1e-3);
        assert!((back.1 - accent.1).abs() < 1e-3);
        assert!((back.2 - accent.2).abs() < 1e-3);

        let cool = hsl_shift(accent, -0.13, 0.02);
        let warm = hsl_shift(accent, 0.14, 0.0);
        for (r, g, b) in [cool, warm] {
            assert!((0.0..=1.0).contains(&r));
            assert!((0.0..=1.0).contains(&g));
            assert!((0.0..=1.0).contains(&b));
        }
        assert_ne!(cool, warm);
    }
}
