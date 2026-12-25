//! Curated AI DJ vibe suggestions, verified instant-play Strudel presets,
//! and one-click live steering nudges.

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct VibeSuggestion {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub bpm: u16,
    pub tag: String,
    pub prompt: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PresetPattern {
    pub id: String,
    pub title: String,
    pub mood: String,
    pub bpm: u16,
    pub code: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PresetCatalog {
    pub vibes: Vec<VibeSuggestion>,
    pub patterns: Vec<PresetPattern>,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct LiveNudge {
    pub label: &'static str,
    pub prompt: &'static str,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const LIVE_NUDGES: &[LiveNudge] = &[
    LiveNudge {
        label: "Evolve",
        prompt: "Smoothly evolve the current pattern into a fresh next variation keeping the same tempo and groove.",
    },
    LiveNudge {
        label: "Build Up",
        prompt: "Raise the energy: open the filters, add tension or a riser, and push toward a peak drop while keeping the same tempo.",
    },
    LiveNudge {
        label: "Drop",
        prompt: "Hit a high-energy peak drop right now with full punchy drums, driving bass, and a standout hook (use transition: \"cut\" or short 2-cycle blend).",
    },
    LiveNudge {
        label: "Breakdown",
        prompt: "Drop into an atmospheric breakdown: pull back the kick, widen the reverb and delay trails, and let the chords or motif breathe.",
    },
    LiveNudge {
        label: "More Acid",
        prompt: "Weave a squelching high-resonance TB-303 ladder-filter acid bassline into the current groove.",
    },
    LiveNudge {
        label: "Half-Time",
        prompt: "Shift the groove into a heavy half-time pocket with deep sub bass and sparse swung percussion.",
    },
    LiveNudge {
        label: "Ambient Out",
        prompt: "Melt the drums away and transition smoothly into a lush, expressive ambient piano and pluck drift.",
    },
];

static CATALOG: OnceLock<PresetCatalog> = OnceLock::new();

pub fn catalog() -> &'static PresetCatalog {
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../data/presets.json")).expect("bundled presets.json must be valid JSON")
    })
}

pub fn format_presets_for_agent() -> String {
    let mut out = String::from("# Built-In Verified Preset Examples\n\n");
    for p in &catalog().patterns {
        out.push_str(&format!("## {} ({}, {} BPM)\n```js\n{}\n```\n\n", p.title, p.mood, p.bpm, p.code));
    }
    out
}

/// Extract estimated BPM from a Strudel expression's `.cpm(bpm/beats)` or `.cpm(n)` tail.
pub fn extract_bpm(code: &str) -> Option<u16> {
    let idx = code.rfind(".cpm(")?;
    let rest = &code[idx + 5..];
    let end = rest.find(')')?;
    let expr = rest[..end].trim();
    if let Some((num, den)) = expr.split_once('/') {
        let n: f64 = num.trim().parse().ok()?;
        let d: f64 = den.trim().parse().ok()?;
        if n.is_finite() && d.is_finite() && n > 0.0 && d > 0.0 {
            let rounded = n.round();
            if rounded >= 1.0 && rounded <= f64::from(u16::MAX) {
                return Some(rounded as u16);
            }
        }
        return None;
    }
    let cpm: f64 = expr.parse().ok()?;
    if cpm.is_finite() && cpm > 0.0 {
        let rounded = (cpm * 4.0).round();
        if rounded >= 1.0 && rounded <= f64::from(u16::MAX) {
            return Some(rounded as u16);
        }
    }
    None
}

/// Extract beats per bar from `.cpm(bpm/beats)` (e.g. `3` for 3/4, `9` for 9/8, `12` for 12/8; `4` otherwise).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn extract_beats_per_bar(code: &str) -> u8 {
    let Some(idx) = code.rfind(".cpm(") else { return 4 };
    let rest = &code[idx + 5..];
    let Some(end) = rest.find(')') else { return 4 };
    let expr = rest[..end].trim();
    if let Some((_, den)) = expr.split_once('/')
        && let Ok(d) = den.trim().parse::<f64>()
        && d.is_finite()
        && d >= 1.0
    {
        let rounded = d.round();
        if rounded <= f64::from(u8::MAX) {
            return rounded as u8;
        }
    }
    4
}

/// Lastbook-style deterministic offline preset matcher: when no local model server is running,
/// selects the best matching built-in verified preset for any prompt, vibe, or steering nudge
/// without hitting any cloud API.
pub fn match_offline_preset<'a>(query: &str, exclude_title: Option<&str>) -> &'a PresetPattern {
    let patterns = &catalog().patterns;
    let q = query.to_ascii_lowercase();
    let tokens: Vec<&str> = q.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| w.len() >= 2).collect();

    // Extract any explicit BPM number in the prompt (e.g. "132 bpm" or "165").
    let target_bpm: Option<u16> = tokens.iter().filter_map(|t| t.parse::<u16>().ok()).find(|b| (60..=190).contains(b));

    let wants_chill = q.contains("ambient")
        || q.contains("calm")
        || q.contains("chill")
        || q.contains("breakdown")
        || q.contains("drift")
        || q.contains("piano");
    let wants_hard = q.contains("drop")
        || q.contains("acid")
        || q.contains("rave")
        || q.contains("peak")
        || q.contains("warehouse")
        || q.contains("techno")
        || q.contains("build");
    let wants_half = q.contains("half-time")
        || q.contains("halftime")
        || q.contains("slow")
        || q.contains("dub")
        || q.contains("lofi")
        || q.contains("lo-fi");

    let mut best_idx = 0usize;
    let mut best_score = i32::MIN;

    for (idx, p) in patterns.iter().enumerate() {
        let mut score: i32 = 0;
        let hay = format!("{} {} {}", p.id, p.title, p.mood).to_ascii_lowercase();

        // Direct token overlap with id / title / mood
        for tok in &tokens {
            if hay.contains(tok) {
                score += 18;
            }
        }

        // Rich musical synonym boosts
        let boost_pairs: &[(&str, &[&str])] = &[
            ("warehouse-4am", &["berlin", "warehouse", "techno", "909", "dark", "hypnotic", "4am", "club"]),
            ("acid-basement", &["acid", "303", "squelch", "ladder", "rave", "tb", "peak", "drop"]),
            ("amen-sunrise", &["jungle", "dnb", "drum", "bass", "amen", "break", "breaks", "liquid", "168", "165"]),
            ("garage-skip", &["garage", "2step", "step", "ukg", "swing", "swung", "midnight", "organ"]),
            ("moon-pool", &["house", "deep", "focus", "minimal", "coding", "flow", "steady"]),
            ("dub-signal-garden", &["dub", "echo", "delay", "tape", "reggae", "chord", "707"]),
            ("euclid-circuit", &["euclid", "euclidean", "idm", "polyrhythm", "polyrhythmic", "glitch", "808"]),
            ("lagos-rooftop", &["afro", "afrobeat", "lagos", "perc", "rooftop", "tribal", "warm"]),
            ("tokyo-arcade", &["arcade", "chiptune", "chip", "8bit", "tokyo", "fm", "game", "retro", "joyful"]),
            ("neon-boulevard", &["synthwave", "synth", "neon", "80s", "linndrum", "retro", "drive"]),
            ("boom-bap-dust", &["lofi", "lo", "fi", "boom", "bap", "hiphop", "hip", "sp12", "dust", "rain", "vinyl"]),
            ("left-hand-waltz", &["waltz", "classical", "3/4", "solo"]),
            ("ambient-drift-keys", &["ambient", "drumless", "sleep", "serene", "meditation", "calm", "soft"]),
        ];
        for (pid, words) in boost_pairs {
            if p.id == *pid {
                for w in *words {
                    if q.contains(w) {
                        score += 14;
                    }
                }
            }
        }

        if let Some(tb) = target_bpm {
            let diff = p.bpm.abs_diff(tb) as i32;
            score += (30 - diff / 2).max(0);
        }
        if wants_chill && p.bpm <= 115 {
            score += 8;
        }
        if wants_hard && p.bpm >= 128 {
            score += 8;
        }
        if wants_half && p.bpm <= 110 {
            score += 8;
        }

        if exclude_title.is_some_and(|ex| ex.eq_ignore_ascii_case(&p.title)) {
            score -= 40;
        }

        if score > best_score {
            best_score = score;
            best_idx = idx;
        }
    }

    &patterns[best_idx]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_catalog_parses_with_vibes_and_patterns() {
        let c = catalog();
        assert!(c.vibes.len() >= 8);
        assert!(c.patterns.len() >= 12);
        for p in &c.patterns {
            assert!(!p.title.is_empty());
            assert!(!p.code.trim().is_empty());
            assert_eq!(extract_bpm(&p.code), Some(p.bpm), "preset {} BPM mismatch", p.title);
        }
    }

    #[test]
    fn extract_bpm_handles_fraction_and_plain_cpm() {
        assert_eq!(extract_bpm("stack(s(\"bd\")).cpm(132/4)"), Some(132));
        assert_eq!(extract_bpm("stack(s(\"piano\")).cpm(108/3)"), Some(108));
        assert_eq!(extract_bpm("stack(s(\"bd\")).cpm(30)"), Some(120));
        assert_eq!(extract_bpm("stack(s(\"pad\")).cpm(24/4)"), Some(24));
        assert_eq!(extract_bpm("stack(s(\"breaks165\")).cpm(320/4)"), Some(320));
        assert_eq!(extract_bpm("stack(s(\"bd\")).cpm(80)"), Some(320));
        assert_eq!(extract_bpm("stack(s(\"bd\")).cpm(0/4)"), None);
        assert_eq!(extract_bpm("stack(s(\"bd\")).cpm(-12/4)"), None);
        assert_eq!(extract_bpm("s(\"bd*4\")"), None);
        assert_eq!(extract_beats_per_bar("stack(s(\"piano\")).cpm(108/3)"), 3);
        assert_eq!(extract_beats_per_bar("stack(s(\"bd\")).cpm(132/4)"), 4);
        assert_eq!(extract_beats_per_bar("stack(s(\"bd\")).cpm(120/9)"), 9);
        assert_eq!(extract_beats_per_bar("stack(s(\"bd\")).cpm(120/12)"), 12);
        assert_eq!(extract_beats_per_bar("stack(s(\"bd\")).cpm(120/0)"), 4);
    }

    #[test]
    fn offline_matcher_picks_relevant_preset_and_avoids_repeating_current() {
        assert_eq!(match_offline_preset("squelching 303 acid rave", None).id, "acid-basement");
        assert_eq!(match_offline_preset("168 bpm liquid jungle amen breaks", None).id, "amen-sunrise");
        assert_eq!(match_offline_preset("calm drumless ambient piano", None).id, "ambient-drift-keys");
        let next = match_offline_preset("evolve the groove", Some("Warehouse 4AM"));
        assert_ne!(next.title, "Warehouse 4AM");
    }
}
