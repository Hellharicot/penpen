use super::core::Rng;

use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

/// Reaction categories that can occasionally trigger a comic-book speech bubble above PenPen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechTrigger {
    Startup,
    Thinking,
    Asking,
    Celebrate,
    Warning,
    Error,
    Interrupted,
    ModeChange,
    Idle,
}

/// Streaming cadence for comic speech bubbles (one character per interval).
pub const SPEECH_CHAR_INTERVAL: Duration = Duration::from_millis(32);
/// How long a completed comic speech bubble stays visible before fading away.
pub const SPEECH_HOLD_DURATION: Duration = Duration::from_millis(4500);

const STARTUP_QUIPS: &[&str] = &[
    "Hello there!",
    "Noot noot!",
    "Coffee first, code second.",
    "Let him cook.",
    "It's alive!",
    "sudo hi!",
    "Sup, dev?",
    "git gud?",
    "Ready, boss!",
    "Fresh terminal, who dis?",
];

const THINKING_QUIPS: &[&str] = &[
    "Hold my coffee...",
    "Compiling thoughts...",
    "Wait, I got this.",
    "Let's see what breaks.",
    "Brain.exe running...",
    "One sec, cooking...",
    "Reading the fine print...",
];

const ASKING_QUIPS: &[&str] = &[
    "Your call, boss!",
    "Do we trust this?",
    "Need an adult here.",
    "Sign here, please.",
    "Red pill or blue pill?",
    "I suggest, you decide.",
];

const CELEBRATE_QUIPS: &[&str] = &[
    "Ship it!",
    "LGTM!",
    "Works on my machine!",
    "Nailed it. Probably.",
    "First try! (don't check git log)",
    "Noot noot! Done!",
    "Zero warnings, pure vibes.",
];

const WARNING_QUIPS: &[&str] = &[
    "Well, that wasn't in the script.",
    "Nothing to see here.",
    "This is fine.",
    "Slightly concerning.",
    "Plot twist.",
    "Uh... noted.",
    "Cool cool cool.",
    "Should I be worried?",
];

const ERROR_QUIPS: &[&str] = &[
    "This is fine.",
    "Blame DNS.",
    "Task failed successfully.",
    "Have you tried turning it off?",
    "Well, that escalated.",
    "Panic! At the terminal.",
    "Must be cosmic rays.",
];

const INTERRUPTED_QUIPS: &[&str] = &[
    "Hey, I was thinking!",
    "Rude.",
    "Okay, stopping.",
    "Alright, alright.",
    "*puts coffee down*",
];

const MODE_CHANGE_QUIPS: &[&str] = &[
    "Living on the edge!",
    "Bold strategy, Cotton.",
    "Trust the process.",
    "Hold on to your hat!",
    "New rules, same penguin.",
];

const IDLE_QUIPS: &[&str] = &[
    "Still there?",
    "*sips coffee*",
    "Anyone home?",
    "Is this thing on?",
    "*taps beak*",
    "Just me and the cursor...",
    "My coffee's getting cold...",
    "Counting penguins...",
];

/// Quip pool matching a given PenPen reaction.
pub(super) fn speech_pool(trigger: SpeechTrigger) -> &'static [&'static str] {
    match trigger {
        SpeechTrigger::Startup => STARTUP_QUIPS,
        SpeechTrigger::Thinking => THINKING_QUIPS,
        SpeechTrigger::Asking => ASKING_QUIPS,
        SpeechTrigger::Celebrate => CELEBRATE_QUIPS,
        SpeechTrigger::Warning => WARNING_QUIPS,
        SpeechTrigger::Error => ERROR_QUIPS,
        SpeechTrigger::Interrupted => INTERRUPTED_QUIPS,
        SpeechTrigger::ModeChange => MODE_CHANGE_QUIPS,
        SpeechTrigger::Idle => IDLE_QUIPS,
    }
}

/// Deterministically rolls whether PenPen speaks for `trigger` given `chance_pct` (0..=100).
pub(super) fn maybe_pick_speech_seed(
    trigger: SpeechTrigger,
    chance_pct: u8,
    seed: u64,
) -> Option<&'static str> {
    if chance_pct == 0 {
        return None;
    }
    let pool = speech_pool(trigger);
    if pool.is_empty() {
        return None;
    }
    if chance_pct < 100 && (seed % 100) as u8 >= chance_pct {
        return None;
    }
    let idx = ((seed / 100) as usize) % pool.len();
    Some(pool[idx])
}

static SPEECH_NONCE: AtomicU64 = AtomicU64::new(1);
static LAST_SPEECH: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);
static IDLE_QUIP_NONCE: AtomicU64 = AtomicU64::new(1);

/// Returns a randomized delay between idle quip rolls (so idle remarks aren't metronomic).
pub fn random_idle_quip_delay() -> Duration {
    let mut rng = Rng::from_entropy(&IDLE_QUIP_NONCE, 0x1D1E_B0B1);
    Duration::from_millis(rng.range_u64(45_000, 105_000))
}

/// Rolls whether PenPen speaks a comic quip for `trigger` at `chance_pct`% probability.
pub fn maybe_pick_speech(trigger: SpeechTrigger, chance_pct: u8) -> Option<&'static str> {
    if chance_pct == 0 {
        return None;
    }
    let mut rng = Rng::from_entropy(&SPEECH_NONCE, 0x4B45_4E4F_4249);
    let seed = rng.next_u64();
    let picked = maybe_pick_speech_seed(trigger, chance_pct, seed)?;
    let pool = speech_pool(trigger);
    let mut last = LAST_SPEECH.lock().unwrap_or_else(|v| v.into_inner());
    let chosen = if pool.len() > 1 && *last == Some(picked) {
        let idx = pool.iter().position(|&s| s == picked).unwrap_or(0);
        let alt = (idx + 1 + (rng.next_u64() as usize % (pool.len() - 1))) % pool.len();
        pool[alt]
    } else {
        picked
    };
    *last = Some(chosen);
    Some(chosen)
}

/// Active comic-book speech bubble streaming above PenPen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechBubble {
    pub text: &'static str,
    pub started_at: Instant,
}

impl SpeechBubble {
    pub fn new(text: &'static str, now: Instant) -> Self {
        Self {
            text,
            started_at: now,
        }
    }

    pub fn total_chars(&self) -> usize {
        self.text.chars().count()
    }

    /// Number of characters revealed so far at `now` (typewriter stream).
    pub fn visible_chars(&self, now: Instant) -> usize {
        let total = self.total_chars();
        if total == 0 {
            return 0;
        }
        let elapsed = now.saturating_duration_since(self.started_at);
        let step = SPEECH_CHAR_INTERVAL.as_millis().max(1);
        ((elapsed.as_millis() / step) as usize + 1).min(total)
    }

    /// Returns `true` once the full quip has streamed and stayed visible for `SPEECH_HOLD_DURATION`.
    pub fn is_expired(&self, now: Instant) -> bool {
        let total = self.total_chars() as u32;
        let reveal = SPEECH_CHAR_INTERVAL.saturating_mul(total);
        now.saturating_duration_since(self.started_at) >= reveal + SPEECH_HOLD_DURATION
    }
}

/// Word-wraps `text` into lines of at most `max_width` characters.
fn wrap_speech_words(text: &str, max_width: usize) -> Vec<String> {
    let max_width = max_width.max(4);
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut cur_len = 0usize;

    for word in text.split_whitespace() {
        let wlen = word.chars().count();
        if cur_len > 0 && cur_len + 1 + wlen <= max_width {
            current.push(' ');
            current.push_str(word);
            cur_len += 1 + wlen;
            continue;
        }
        if cur_len > 0 {
            lines.push(std::mem::take(&mut current));
            cur_len = 0;
        }
        push_speech_word(
            word,
            wlen,
            max_width,
            &mut lines,
            &mut current,
            &mut cur_len,
        );
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

fn push_speech_word(
    word: &str,
    wlen: usize,
    max_width: usize,
    lines: &mut Vec<String>,
    current: &mut String,
    cur_len: &mut usize,
) {
    if wlen <= max_width {
        current.push_str(word);
        *cur_len = wlen;
        return;
    }
    for ch in word.chars() {
        if *cur_len >= max_width {
            lines.push(std::mem::take(current));
            *cur_len = 0;
        }
        current.push(ch);
        *cur_len += 1;
    }
}

/// Renders a comic-book framed speech bubble (`┌─┐` / `│ text │` / `└─┘` + `\/` tail)
/// with streaming reveal of the first `visible_chars` characters.
/// Returns `(rows, box_width)` where `rows` includes the comic box and the 1-line `\/` tail.
pub fn comic_bubble_lines(
    text: &str,
    visible_chars: usize,
    max_box_w: usize,
    tail_col: usize,
) -> (Vec<String>, usize) {
    let inner_max = max_box_w.saturating_sub(4).max(6);
    let wrapped = wrap_speech_words(text, inner_max);
    let content_w = wrapped
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(1)
        .max(4);
    let box_w = content_w + 4; // "│ " + content + " │"
    let bar_w = box_w - 2;

    let mut out = Vec::with_capacity(wrapped.len() + 3);
    out.push(format!("┌{}┐", "─".repeat(bar_w)));

    let mut remaining = visible_chars;
    for line in &wrapped {
        let shown: String = line.chars().take(remaining).collect();
        let shown_len = shown.chars().count();
        // Account for the space between wrapped lines in the original text stream.
        remaining = remaining.saturating_sub(line.chars().count() + 1);
        let pad = content_w.saturating_sub(shown_len);
        out.push(format!("│ {shown}{} │", " ".repeat(pad)));
    }

    out.push(format!("└{}┘", "─".repeat(bar_w)));
    let pointer_col = tail_col.clamp(1, box_w.saturating_sub(3));
    out.push(format!("{}\\/", " ".repeat(pointer_col)));

    (out, box_w)
}
