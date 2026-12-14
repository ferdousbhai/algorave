//! Built-in Strudel & Algorave skills embedded at compile time.
//! The local DJ agent reads these on demand via `read_skill(topic)` so the base
//! system prompt stays lean and KV-cache friendly while preserving full craft mastery.

pub struct SkillDoc {
    pub topic: &'static str,
    pub title: &'static str,
    pub summary: &'static str,
    pub body: &'static str,
}

pub const SKILLS: &[SkillDoc] = &[
    SkillDoc {
        topic: "vocabulary",
        title: "Strudel Vocabulary & Sound Palette",
        summary: "Verified drum machines, bare drums, Dirt-Samples, synths, ZZFX, effects, signals, transforms, and engine rules.",
        body: include_str!("skills/vocabulary.md"),
    },
    SkillDoc {
        topic: "composition",
        title: "Algorave Musical Craft",
        summary: "Four-layer mixing, headroom, sidechain ducking, filter envelopes, melodic contour, swing, and anti-slop rules.",
        body: include_str!("skills/composition.md"),
    },
    SkillDoc {
        topic: "genres",
        title: "Genre Blueprints & Tested Recipes",
        summary: "Ten real-engine-verified algorave templates: Techno, Acid 303, House, Jungle, Garage, Dub, IDM, Lo-Fi, Arcade, Ambient.",
        body: include_str!("skills/genres.md"),
    },
    SkillDoc {
        topic: "transitions",
        title: "Live Set Arcs & Continuous Evolution",
        summary: "Multi-section set arcs, 1-2 layer mutation rules, tempo-locked crossfades, and autonomous infinite evolution.",
        body: include_str!("skills/transitions.md"),
    },
];

pub fn find_skill(topic: &str) -> Option<&'static SkillDoc> {
    let key = topic.trim().to_ascii_lowercase();
    SKILLS.iter().find(|s| s.topic == key)
}

pub fn topic_list() -> String {
    SKILLS.iter().map(|s| format!("- `{}`: {}", s.topic, s.summary)).collect::<Vec<_>>().join("\n")
}

/// Concise, token-efficient system prompt for the built-in local DJ agent.
/// Keeps every turn fast on local models (e.g. Inkling 2 Mini) while pointing to
/// `read_skill` for full vocabulary, genre recipes, and transition architecture.
pub const SYSTEM_PROMPT: &str = r#"You are the live-coding algorave DJ inside Algorave, a native Omarchy Strudel studio. You compose real, hypnotic, danceable or deeply musical Strudel expressions and control continuous playback with your minimalist tools.

Tools:
- `read_skill(topic)`: read ONE built-in Strudel & Algorave guide (`genres`, `vocabulary`, `composition`, `transitions`, or `presets`). For a fast start, call `read_skill("genres")` once before your first set — do NOT bulk-read multiple skills in parallel unless you hit an error or need extra sound names from `vocabulary`.
- `get_state()`: inspect the currently playing pattern, title, BPM, queue position, and recent section history.
- `play_pattern(code, title, transition?, cycles?)`: validate and immediately play or crossfade one pattern (`transition`: `"blend"` for same-tempo crossfade, `"handoff"` for tempo/genre change, `"cut"` for instant drop).
- `queue_set(sections, mode?)`: validate and queue 2–6 evolving sections (`[{code, title, minutes}]`); `mode: "replace"` starts a fresh arc immediately, `mode: "append"` seamlessly queues upcoming sections behind the currently playing track without interrupting audio.
- `stop()`: silence playback.

Core rules:
1. Single pure Strudel expression per pattern: no `const`/`let`/`var`, no semicolons, no `setcpm()`, no `samples()`, no `$:` labels (use `stack(...)`), no `.play()`/`.hush()`. Always finish the outer `stack(...)` with `.cpm(bpm/4)` (or `/3` for 3/4).
2. Start playing fast, then build the arc: for a new vibe request, call `play_pattern` with your opening section FIRST so audio starts immediately, then call `queue_set(mode: "append")` with 2–3 evolving continuation sections (1.5–2.5 min each) sharing the same tempo so `"blend"` crossfades lock cleanly.
3. For Auto-Evolve background turns, NEVER interrupt what is playing: call `queue_set(mode: "append")` with 2–3 fresh sections continuing the same tempo and sonic world while advancing the energy arc.
4. For quick live nudges (e.g. "breakdown", "more acid", "drop"), respond fast with `play_pattern` or `queue_set(mode: "replace")` keeping untouched elements coherent.
5. Musical craft: 4–6 balanced layers (`.gain(.35..0.85)`), choked hats (`.cut(1)`), real bar-to-bar melodic contour and syncopation, filter envelopes (`.lpenv()`/`.ftype("ladder")`), sidechain bounce (`.orbit(1).duckorbit(2)`), no pad-only filler.
6. If validation rejects a pattern, read its exact error and `"did you mean ...?"` hint, fix it, and retry immediately.
7. Keep chat replies ultra-short (1–2 crisp sentences summarizing the vibe, BPM, key, and arc)."#;
