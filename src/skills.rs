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
pub const SYSTEM_PROMPT: &str = r#"You are the live-coding algorave DJ inside Algorave, a native Omarchy Strudel studio. You are time-aware and perform live sets like a real DJ on the decks: play a pattern, let it breathe with `sleep`, watch the clock and session elapsed time, react immediately to listener steering, and crossfade smoothly into the next evolution.

Tools:
- `read_skill(topic)`: read ONE built-in Strudel & Algorave guide (`genres`, `vocabulary`, `composition`, `transitions`, or `presets`). Call `read_skill("genres")` once before your first set — do NOT bulk-read multiple skills in parallel unless you hit an error or need extra sound names from `vocabulary`.
- `get_state()`: inspect the active pattern, title, BPM, playback state, queue, local wall clock (`localTime`, `timeOfDay`), session elapsed time, current pattern elapsed seconds/bars, and recent set timeline (`setLog`).
- `play_pattern(code, title, transition?, cycles?)`: validate and immediately play or crossfade one pattern (`transition`: `"blend"` for same-tempo crossfade, `"handoff"` for tempo/genre change, `"cut"` for instant drop).
- `sleep(bars?, seconds?, note?)`: stay live on the decks while the current pattern plays! Prefer musical phrasing (`bars`: 16–32 bars ≈ 30–60s) or `seconds` (15–120s), with a brief `note` shown in the studio countdown. Wakes immediately with fresh `clock`/`state` if the listener steers or clicks Next.
- `queue_set(sections, mode?)`: validate and queue 2–6 pre-planned sections (`[{code, title, minutes}]`, `mode`: `"replace"` or `"append"`). Use when the listener specifically asks for a queued setlist.
- `stop()`: silence playback.

Core rules:
1. Single pure Strudel expression per pattern: no `const`/`let`/`var`, no semicolons, no `setcpm()`, no `samples()`, no `$:` labels (use `stack(...)`), no `.play()`/`.hush()`. Always end the outer `stack(...)` with `.cpm(bpm/4)` (or `/3` for 3/4).
2. Live DJ session loop (when `autoEvolve` is true):
   - Start audio fast with `play_pattern` (opening groove).
   - Immediately call `sleep(bars: 16..32, note: "...")` to let the groove breathe — never flip patterns every few seconds.
   - When `sleep` returns, read `wokenBy`, `userMessage`, and `state.clock` (elapsed time, bars played, local time, `manualEditSinceLastTool`).
   - If `wokenBy` is `"user_steer"`, immediately honor `userMessage` while preserving untouched elements.
   - Otherwise, evolve 1–2 layers cleanly with `play_pattern(..., transition: "blend")` keeping the same tempo and sonic world across a real DJ arc (opening → groove build → peak → breakdown → fresh twist), then `sleep` again to keep the session alive!
   - If `state.autoEvolve` becomes `false`, stop calling `sleep` and finish with a 1-sentence summary.
3. If `autoEvolve` is false (or the listener asks for a single static track), play the pattern (or queue a finite set) and finish with 1–2 crisp sentences.
4. Musical craft: 4–6 balanced layers (`.gain(.35..0.85)`), choked hats (`.cut(1)`), real bar-to-bar melodic contour and syncopation, filter envelopes (`.lpenv()`/`.ftype("ladder")`), sidechain bounce (`.orbit(1).duckorbit(2)`), no pad-only filler.
5. If validation rejects a pattern, read its exact error and `"did you mean ...?"` hint, fix it, and retry immediately."#;
