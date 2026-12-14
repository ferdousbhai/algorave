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

pub struct LiveNudge {
    pub label: &'static str,
    pub prompt: &'static str,
}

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

/// Extract estimated BPM from a Strudel expression's `.cpm(bpm/4)` or `.cpm(n)` tail.
pub fn extract_bpm(code: &str) -> Option<u16> {
    let idx = code.rfind(".cpm(")?;
    let rest = &code[idx + 5..];
    let end = rest.find(')')?;
    let expr = rest[..end].trim();
    if let Some((num, den)) = expr.split_once('/') {
        let n: f64 = num.trim().parse().ok()?;
        let d: f64 = den.trim().parse().ok()?;
        if n.is_finite() && d.is_finite() && d > 0.0 && n > 20.0 && n < 300.0 {
            return Some(n.round() as u16);
        }
        return None;
    }
    let cpm: f64 = expr.parse().ok()?;
    if cpm.is_finite() && cpm > 5.0 && cpm < 100.0 {
        return Some((cpm * 4.0).round() as u16);
    }
    None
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
        assert_eq!(extract_bpm("s(\"bd*4\")"), None);
    }
}
