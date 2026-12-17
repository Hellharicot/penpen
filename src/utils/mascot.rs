//! PenPen's penguin. It walks while a model works, at the pace of an old game, and its eye
//! shows how things go: happy when work is done, surprised when you are asked something,
//! knocked out on an error. Only in a terminal, and `tui.mascot: false` turns it off.
use super::IS_STDOUT_TERMINAL;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Lines of each drawing.
pub const HEIGHT: u16 = 4;
/// One step of the walk.
pub const STEP: Duration = Duration::from_millis(450);
/// Where the text next to the penguin starts.
const SIDE: usize = 9;

const WALK: [[&str; 4]; 2] = [
    [" ,,,", "( o >", "/u  )", "\\ n/_"],
    [" ,,,", "( o >", "/u  )", "\\ _/n"],
];

static IS_ON: AtomicBool = AtomicBool::new(true);

/// What its eye shows in the status line, until the next message of the user.
static MOOD: std::sync::Mutex<Eye> = std::sync::Mutex::new(Eye::Open);

pub fn set_mood(eye: Eye) {
    *MOOD.lock().unwrap_or_else(|v| v.into_inner()) = eye;
}

/// Current mood of the penguin's eye, for the permanent TUI mascot.
pub fn mood() -> Eye {
    *MOOD.lock().unwrap_or_else(|v| v.into_inner())
}

/// Its head, for the status line: empty when it is off.
pub fn head() -> String {
    if !IS_ON.load(Ordering::Relaxed) {
        return String::new();
    }
    let eye = *MOOD.lock().unwrap_or_else(|v| v.into_inner());
    format!("( {} >", eye.char())
}

pub fn set_mascot(is_on: bool) {
    IS_ON.store(is_on, Ordering::Relaxed);
}

pub fn is_shown() -> bool {
    IS_ON.load(Ordering::Relaxed) && *IS_STDOUT_TERMINAL
}

/// What its eye says. The penguin is drawn in profile: one eye does all the acting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eye {
    Open,
    Closed,
    Happy,
    Surprised,
    KnockedOut,
}

impl Eye {
    fn char(self) -> char {
        match self {
            Eye::Open => 'o',
            Eye::Closed => '-',
            Eye::Happy => '^',
            Eye::Surprised => '@',
            Eye::KnockedOut => 'x',
        }
    }
}

/// How often it blinks, and for how long its eye stays closed.
const BLINK_EVERY: Duration = Duration::from_millis(3000);
const BLINK_FOR: Duration = Duration::from_millis(250);

/// Eye state for a periodic blink cycle (closes briefly every `BLINK_EVERY`).
pub fn blink_eye(elapsed: Duration, base: Eye) -> Eye {
    if base != Eye::Open {
        return base;
    }
    let in_cycle = elapsed.as_millis() % BLINK_EVERY.as_millis();
    if in_cycle >= (BLINK_EVERY - BLINK_FOR).as_millis() {
        Eye::Closed
    } else {
        Eye::Open
    }
}

/// Its face while a model works, `elapsed` after it started: it blinks now and then.
pub fn face(elapsed: Duration) -> String {
    let eye = blink_eye(elapsed, Eye::Open);
    format!("( {} >", eye.char())
}

/// Step cadence for the TUI pacing animation.
pub const PACE_STEP: Duration = Duration::from_millis(340);
/// Dot cadence for the `. .. ...` thought bubble next to the penguin's head.
pub const BUBBLE_STEP: Duration = Duration::from_millis(420);
/// Total duration of the happy victory jump when a turn finishes.
pub const CELEBRATE_DURATION: Duration = Duration::from_millis(820);
/// Total duration of the startled hop when PenPen wakes up from idle/sleep.
pub const WAKEUP_DURATION: Duration = Duration::from_millis(450);

const WALK_RIGHT: [[&str; 4]; 2] = [
    [" ,,, ", "( o >", "/u  )", r"\ n/_"],
    [" ,,, ", "( o >", "/u  )", r"\ _/n"],
];

const WALK_LEFT: [[&str; 4]; 2] = [
    [" ,,, ", "< o )", r"(  u\", r"_\n /"],
    [" ,,, ", "< o )", r"(  u\", r"n\_ /"],
];

/// Styled role for each fragment in a TUI mascot scene row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MascotPart {
    Space,
    Body,
    BubbleEdge,
    BubbleDots,
}

/// One row of the 4-line TUI mascot scene.
pub type SceneRow = Vec<(String, MascotPart)>;

/// Irregular, natural blink rhythm: alternates between quick double-blinks, brisk pauses,
/// and longer calm stares so the penguin feels alive instead of metronomic.
#[derive(Debug, Clone)]
pub struct BlinkSchedule {
    rng: u64,
    closed: bool,
    next_change: Instant,
    can_double_blink: bool,
}

impl BlinkSchedule {
    pub fn new(now: Instant) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x5A17_C0DE);
        let pid = u64::from(std::process::id());
        let seed = nanos ^ pid.rotate_left(29) ^ 0x9E37_79B9_7F4A_7C15;
        Self::from_seed(seed, now)
    }

    pub fn from_seed(seed: u64, now: Instant) -> Self {
        let mut sched = Self {
            rng: if seed == 0 { 0xD1B5_4A32_D192_ED03 } else { seed },
            closed: false,
            next_change: now,
            can_double_blink: true,
        };
        let initial = sched.range_ms(1100, 3200);
        sched.next_change = now + Duration::from_millis(initial);
        sched
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    fn range_ms(&mut self, min_ms: u64, max_ms: u64) -> u64 {
        min_ms + (self.next_u64() % (max_ms - min_ms + 1))
    }

    /// Advances the blink state to `now` and returns the eye to draw.
    pub fn eye_at(&mut self, now: Instant, base: Eye) -> Eye {
        if base != Eye::Open {
            return base;
        }
        if now >= self.next_change {
            if !self.closed {
                self.closed = true;
                let close_ms = self.range_ms(110, 200);
                self.next_change = now + Duration::from_millis(close_ms);
            } else {
                self.closed = false;
                let roll = self.next_u64() % 100;
                let open_ms = if self.can_double_blink && roll < 28 {
                    self.can_double_blink = false;
                    self.range_ms(130, 230)
                } else {
                    self.can_double_blink = true;
                    let pace = self.next_u64() % 100;
                    if pace < 28 {
                        self.range_ms(650, 1750)
                    } else if pace < 68 {
                        self.range_ms(2000, 4100)
                    } else {
                        self.range_ms(4400, 7400)
                    }
                };
                self.next_change = now + Duration::from_millis(open_ms);
            }
        }
        if self.closed { Eye::Closed } else { Eye::Open }
    }
}

/// Full 4-line still penguin (with its mug) for the TUI left gutter.
pub fn still_art(eye: Eye) -> [String; 4] {
    [
        " ,,,".to_string(),
        format!("( {} >", eye.char()),
        "/u  ){}".to_string(),
        r"\ _/_".to_string(),
    ]
}

/// Idle 4-line TUI scene: the penguin centered inside `canvas_w` with its mug.
pub fn still_scene(canvas_w: usize, eye: Eye) -> [SceneRow; 4] {
    let pad = canvas_w.saturating_sub(7) / 2;
    let art = still_art(eye);
    std::array::from_fn(|i| {
        let mut row = Vec::with_capacity(2);
        if pad > 0 {
            row.push((" ".repeat(pad), MascotPart::Space));
        }
        row.push((art[i].clone(), MascotPart::Body));
        row
    })
}

/// 4-line TUI scene when the user has been idle for a while:
/// - `IDLE_FIRST_DELAY..IDLE_SLEEP_DELAY`: alternates sipping steaming coffee and looking around.
/// - `>= IDLE_SLEEP_DELAY`: dozes off with an animated `(z)` / `(zz)` / `(zZz)` thought bubble.
pub fn idle_scene(canvas_w: usize, idle_elapsed: Duration) -> [SceneRow; 4] {
    if idle_elapsed >= IDLE_SLEEP_DELAY {
        let step = ((idle_elapsed.saturating_sub(IDLE_SLEEP_DELAY).as_millis() / 750) % 3) as usize;
        let zzz = match step {
            0 => "z",
            1 => "zz",
            _ => "zZz",
        };
        let pad = canvas_w.saturating_sub(10) / 2;
        let mut r0 = Vec::with_capacity(5);
        if pad > 0 {
            r0.push((" ".repeat(pad), MascotPart::Space));
        }
        r0.push((" ,,, ".to_string(), MascotPart::Body));
        r0.push(("(".to_string(), MascotPart::BubbleEdge));
        r0.push((zzz.to_string(), MascotPart::BubbleDots));
        r0.push((")".to_string(), MascotPart::BubbleEdge));

        let mut r1 = Vec::with_capacity(3);
        if pad > 0 {
            r1.push((" ".repeat(pad), MascotPart::Space));
        }
        r1.push(("( - >".to_string(), MascotPart::Body));
        r1.push(("°".to_string(), MascotPart::BubbleEdge));

        let mut r2 = Vec::with_capacity(2);
        if pad > 0 {
            r2.push((" ".repeat(pad), MascotPart::Space));
        }
        r2.push(("/u  ){}".to_string(), MascotPart::Body));

        let mut r3 = Vec::with_capacity(2);
        if pad > 0 {
            r3.push((" ".repeat(pad), MascotPart::Space));
        }
        r3.push((r"\ _/_".to_string(), MascotPart::Body));

        return [r0, r1, r2, r3];
    }

    // Before sleep: cycle every 8 seconds between steaming coffee sip and looking around.
    let phase_ms = idle_elapsed
        .saturating_sub(IDLE_FIRST_DELAY)
        .as_millis()
        % 8000;
    let pad = canvas_w.saturating_sub(7) / 2;
    if phase_ms < 4000 {
        // Steaming coffee sip: steam drifts above `{}` and eye smiles gently.
        let puff = (phase_ms / 600) % 2 == 0;
        let eye = if phase_ms % 4000 < 1800 {
            Eye::Happy
        } else {
            Eye::Closed
        };
        let mut r0 = Vec::with_capacity(3);
        if pad > 0 {
            r0.push((" ".repeat(pad), MascotPart::Space));
        }
        r0.push((" ,,, ".to_string(), MascotPart::Body));
        r0.push((if puff { " ~" } else { "~ " }.to_string(), MascotPart::BubbleDots));

        let mut r1 = Vec::with_capacity(3);
        if pad > 0 {
            r1.push((" ".repeat(pad), MascotPart::Space));
        }
        r1.push((format!("( {} >", eye.char()), MascotPart::Body));
        r1.push((if puff { "~ " } else { " ~" }.to_string(), MascotPart::BubbleEdge));

        let mut r2 = Vec::with_capacity(2);
        if pad > 0 {
            r2.push((" ".repeat(pad), MascotPart::Space));
        }
        r2.push(("/u  ){}".to_string(), MascotPart::Body));

        let mut r3 = Vec::with_capacity(2);
        if pad > 0 {
            r3.push((" ".repeat(pad), MascotPart::Space));
        }
        r3.push((r"\ _/_".to_string(), MascotPart::Body));

        [r0, r1, r2, r3]
    } else {
        // Looking around: turns left then right, keeping the body anchored on the same columns.
        let look_left = phase_ms < 6000;
        if look_left {
            let body_pad = pad.max(2);
            let cup_pad = body_pad - 2;
            let rows: [(usize, &str); 4] = [
                (body_pad, " ,,, "),
                (body_pad, "< o )"),
                (cup_pad, r"{}(  u\"),
                (body_pad, r"_\_ /"),
            ];
            std::array::from_fn(|i| {
                let (p, text) = rows[i];
                let mut row = Vec::with_capacity(2);
                if p > 0 {
                    row.push((" ".repeat(p), MascotPart::Space));
                }
                row.push((text.to_string(), MascotPart::Body));
                row
            })
        } else {
            let art = [" ,,, ", "( o >", "/u  ){}", r"\ _/_"];
            std::array::from_fn(|i| {
                let mut row = Vec::with_capacity(2);
                if pad > 0 {
                    row.push((" ".repeat(pad), MascotPart::Space));
                }
                row.push((art[i].to_string(), MascotPart::Body));
                row
            })
        }
    }
}

/// Reaction categories that can occasionally trigger a comic-book speech bubble above PenPen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechTrigger {
    Startup,
    Thinking,
    Asking,
    Celebrate,
    Error,
    ModeChange,
    Idle,
}

/// How long without activity before PenPen starts an idle animation (sipping/looking around).
pub const IDLE_FIRST_DELAY: Duration = Duration::from_secs(45);
/// How long without activity before PenPen dozes off with `(zZz)`.
pub const IDLE_SLEEP_DELAY: Duration = Duration::from_secs(120);
/// Minimum interval between idle quip rolls.
pub const IDLE_QUIP_INTERVAL: Duration = Duration::from_secs(60);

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

const ERROR_QUIPS: &[&str] = &[
    "This is fine.",
    "Blame DNS.",
    "Task failed successfully.",
    "Have you tried turning it off?",
    "Well, that escalated.",
    "Panic! At the terminal.",
    "Must be cosmic rays.",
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
pub fn speech_pool(trigger: SpeechTrigger) -> &'static [&'static str] {
    match trigger {
        SpeechTrigger::Startup => STARTUP_QUIPS,
        SpeechTrigger::Thinking => THINKING_QUIPS,
        SpeechTrigger::Asking => ASKING_QUIPS,
        SpeechTrigger::Celebrate => CELEBRATE_QUIPS,
        SpeechTrigger::Error => ERROR_QUIPS,
        SpeechTrigger::ModeChange => MODE_CHANGE_QUIPS,
        SpeechTrigger::Idle => IDLE_QUIPS,
    }
}

/// Deterministically rolls whether PenPen speaks for `trigger` given `chance_pct` (0..=100).
pub fn maybe_pick_speech_seed(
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

/// Rolls whether PenPen speaks a comic quip for `trigger` at `chance_pct`% probability.
pub fn maybe_pick_speech(trigger: SpeechTrigger, chance_pct: u8) -> Option<&'static str> {
    if chance_pct == 0 {
        return None;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x4B45_4E4F_4249);
    let pid = u64::from(std::process::id());
    let nonce = SPEECH_NONCE.fetch_add(1, Ordering::Relaxed);
    let mut x = nanos
        ^ pid.rotate_left(17)
        ^ nonce.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    maybe_pick_speech_seed(trigger, chance_pct, x)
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
        if cur_len == 0 {
            if wlen <= max_width {
                current.push_str(word);
                cur_len = wlen;
            } else {
                for ch in word.chars() {
                    if cur_len >= max_width {
                        lines.push(std::mem::take(&mut current));
                        cur_len = 0;
                    }
                    current.push(ch);
                    cur_len += 1;
                }
            }
        } else if cur_len + 1 + wlen <= max_width {
            current.push(' ');
            current.push_str(word);
            cur_len += 1 + wlen;
        } else {
            lines.push(std::mem::take(&mut current));
            if wlen <= max_width {
                current.push_str(word);
                cur_len = wlen;
            } else {
                cur_len = 0;
                for ch in word.chars() {
                    if cur_len >= max_width {
                        lines.push(std::mem::take(&mut current));
                        cur_len = 0;
                    }
                    current.push(ch);
                    cur_len += 1;
                }
            }
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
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

/// 4-line TUI scene: the penguin with its mug and a `(text)` thought bubble beside its head.
/// Falls back to a shorter form if `canvas_w` is too narrow to fit `text`.
pub fn thought_scene(canvas_w: usize, text: &str, eye: Eye) -> [SceneRow; 4] {
    let head_prefix = " ,,, ";
    let prefix_w = head_prefix.chars().count(); // 5
    let max_text_w = canvas_w.saturating_sub(prefix_w + 2);
    let shown: String = if max_text_w == 0 {
        String::new()
    } else if text.chars().count() <= max_text_w {
        text.to_string()
    } else if "Hello!".chars().count() <= max_text_w {
        "Hello!".to_string()
    } else if "Hi!".chars().count() <= max_text_w {
        "Hi!".to_string()
    } else {
        text.chars().take(max_text_w).collect()
    };

    if shown.is_empty() {
        return still_scene(canvas_w, eye);
    }

    let row0_w = prefix_w + 2 + shown.chars().count();
    let pad = canvas_w.saturating_sub(row0_w.max(7)) / 2;
    let head = format!("( {} >", eye.char());

    let mut r0 = Vec::with_capacity(5);
    if pad > 0 {
        r0.push((" ".repeat(pad), MascotPart::Space));
    }
    r0.push((head_prefix.to_string(), MascotPart::Body));
    r0.push(("(".to_string(), MascotPart::BubbleEdge));
    r0.push((shown, MascotPart::BubbleDots));
    r0.push((")".to_string(), MascotPart::BubbleEdge));

    let mut r1 = Vec::with_capacity(3);
    if pad > 0 {
        r1.push((" ".repeat(pad), MascotPart::Space));
    }
    r1.push((head, MascotPart::Body));
    r1.push(("°".to_string(), MascotPart::BubbleEdge));

    let mut r2 = Vec::with_capacity(2);
    if pad > 0 {
        r2.push((" ".repeat(pad), MascotPart::Space));
    }
    r2.push(("/u  ){}".to_string(), MascotPart::Body));

    let mut r3 = Vec::with_capacity(2);
    if pad > 0 {
        r3.push((" ".repeat(pad), MascotPart::Space));
    }
    r3.push((r"\ _/_".to_string(), MascotPart::Body));

    [r0, r1, r2, r3]
}

/// Question 4-line TUI scene: the penguin with its mug and a `(?)` thought bubble beside its head.
pub fn asking_scene(canvas_w: usize, eye: Eye) -> [SceneRow; 4] {
    thought_scene(canvas_w, "?", eye)
}

/// Wake-up jump scene when PenPen is roused from idle/sleep: a quick startled hop
/// (`airborne = true`) followed by a calm landing back to its normal mug pose.
pub fn wakeup_scene(canvas_w: usize, elapsed: Duration) -> ([SceneRow; 4], bool) {
    let ms = elapsed.as_millis();
    let airborne = ms < 220;
    if airborne {
        let head_prefix = " ,,, ";
        let show_bang = canvas_w >= head_prefix.chars().count() + 3;
        let row0_w = if show_bang {
            head_prefix.chars().count() + 3
        } else {
            7
        };
        let pad = canvas_w.saturating_sub(row0_w.max(7)) / 2;
        let mut r0 = Vec::with_capacity(5);
        if pad > 0 {
            r0.push((" ".repeat(pad), MascotPart::Space));
        }
        r0.push((head_prefix.to_string(), MascotPart::Body));
        if show_bang {
            r0.push(("(".to_string(), MascotPart::BubbleEdge));
            r0.push(("!".to_string(), MascotPart::BubbleDots));
            r0.push((")".to_string(), MascotPart::BubbleEdge));
        }

        let mut r1 = Vec::with_capacity(3);
        if pad > 0 {
            r1.push((" ".repeat(pad), MascotPart::Space));
        }
        r1.push(("( @ >".to_string(), MascotPart::Body));
        if show_bang {
            r1.push(("°".to_string(), MascotPart::BubbleEdge));
        }

        let mut r2 = Vec::with_capacity(2);
        if pad > 0 {
            r2.push((" ".repeat(pad), MascotPart::Space));
        }
        r2.push(("/u  )".to_string(), MascotPart::Body));

        let mut r3 = Vec::with_capacity(2);
        if pad > 0 {
            r3.push((" ".repeat(pad), MascotPart::Space));
        }
        r3.push((r"\ _/_".to_string(), MascotPart::Body));

        ([r0, r1, r2, r3], true)
    } else {
        (still_scene(canvas_w, Eye::Open), false)
    }
}

/// Victory jump scene when PenPen finishes a turn: happy `( ^ >` face and steady wing `/u  )`.
/// Returns the 4-line scene and whether the penguin is currently airborne (to lift it 1 row).
pub fn celebrate_scene(canvas_w: usize, elapsed: Duration) -> ([SceneRow; 4], bool) {
    let ms = elapsed.as_millis();
    // Two quick joyful hops followed by a brief happy landing before resting.
    let airborne = ms < 180 || (320..520).contains(&ms);
    let pad = canvas_w.saturating_sub(7) / 2;
    let art = [
        " ,,,",
        "( ^ >",
        "/u  )",
        r"\ _/_",
    ];
    let rows = std::array::from_fn(|i| {
        let mut row = Vec::with_capacity(2);
        if pad > 0 {
            row.push((" ".repeat(pad), MascotPart::Space));
        }
        row.push((art[i].to_string(), MascotPart::Body));
        row
    });
    (rows, airborne)
}

/// Loading 4-line TUI scene: the penguin paces back and forth (turning around at each end)
/// with a `. .. ...` thought bubble beside its head.
pub fn walking_scene(canvas_w: usize, elapsed: Duration, eye: Eye) -> [SceneRow; 4] {
    let step = (elapsed.as_millis() / PACE_STEP.as_millis()) as usize;
    let foot = step % 2;
    let dots = ((elapsed.as_millis() / BUBBLE_STEP.as_millis()) % 3 + 1) as usize;
    let dot_str = ".".repeat(dots);

    let (x, facing_right) = if canvas_w >= 16 {
        let min_x = 5usize;
        let max_x = (canvas_w.saturating_sub(10)).min(8).max(min_x);
        let span = max_x - min_x;
        let leg = span + 1;
        let pos = step % (2 * leg);
        if pos < leg {
            (min_x + pos, true)
        } else {
            (max_x - (pos - leg), false)
        }
    } else {
        let min_x = usize::from(canvas_w >= 11);
        let max_x = canvas_w.saturating_sub(10).min(2).max(min_x);
        let span = max_x - min_x;
        let x = if span == 0 {
            min_x
        } else {
            let period = 2 * span;
            let p = step % period;
            if p <= span { min_x + p } else { max_x - (p - span) }
        };
        (x, true)
    };

    if facing_right {
        let frame = WALK_RIGHT[foot];
        let head = format!("( {} >", eye.char());
        let mut r0 = Vec::with_capacity(5);
        if x > 0 {
            r0.push((" ".repeat(x), MascotPart::Space));
        }
        r0.push((frame[0].to_string(), MascotPart::Body));
        r0.push(("(".to_string(), MascotPart::BubbleEdge));
        r0.push((dot_str, MascotPart::BubbleDots));
        r0.push((")".to_string(), MascotPart::BubbleEdge));

        let mut r1 = Vec::with_capacity(3);
        if x > 0 {
            r1.push((" ".repeat(x), MascotPart::Space));
        }
        r1.push((head, MascotPart::Body));
        r1.push(("°".to_string(), MascotPart::BubbleEdge));

        let mut r2 = Vec::with_capacity(2);
        if x > 0 {
            r2.push((" ".repeat(x), MascotPart::Space));
        }
        r2.push((frame[2].to_string(), MascotPart::Body));

        let mut r3 = Vec::with_capacity(2);
        if x > 0 {
            r3.push((" ".repeat(x), MascotPart::Space));
        }
        r3.push((frame[3].to_string(), MascotPart::Body));

        [r0, r1, r2, r3]
    } else {
        let frame = WALK_LEFT[foot];
        let head = format!("< {} )", eye.char());
        let bubble_w = dots + 2;
        let bubble_pad = x.saturating_sub(bubble_w);

        let mut r0 = Vec::with_capacity(5);
        if bubble_pad > 0 {
            r0.push((" ".repeat(bubble_pad), MascotPart::Space));
        }
        r0.push(("(".to_string(), MascotPart::BubbleEdge));
        r0.push((dot_str, MascotPart::BubbleDots));
        r0.push((")".to_string(), MascotPart::BubbleEdge));
        r0.push((frame[0].to_string(), MascotPart::Body));

        let mut r1 = Vec::with_capacity(3);
        let tail_pad = x.saturating_sub(1);
        if tail_pad > 0 {
            r1.push((" ".repeat(tail_pad), MascotPart::Space));
        }
        r1.push(("°".to_string(), MascotPart::BubbleEdge));
        r1.push((head, MascotPart::Body));

        let mut r2 = Vec::with_capacity(2);
        if x > 0 {
            r2.push((" ".repeat(x), MascotPart::Space));
        }
        r2.push((frame[2].to_string(), MascotPart::Body));

        let mut r3 = Vec::with_capacity(2);
        if x > 0 {
            r3.push((" ".repeat(x), MascotPart::Space));
        }
        r3.push((frame[3].to_string(), MascotPart::Body));

        [r0, r1, r2, r3]
    }
}

/// While a model works, before it answers: its face and what it does.
pub fn waiting(elapsed: Duration, text: &str) -> String {
    format!("{} {text}", face(elapsed))
}

/// A step of the walk, with `text` next to its body. For the terminal UI, where the penguin
/// has a place of its own.
#[allow(dead_code)]
pub fn walking(step: usize, text: &str) -> Vec<String> {
    let frame = WALK[step % 2];
    let side = ["", "", text, ""];
    frame
        .iter()
        .zip(side)
        .map(|(art, text)| beside(art, text))
        .collect()
}

/// Standing with its beer. `side` goes next to its lines, from the top.
pub fn still(eye: Eye, side: &[&str]) -> Vec<String> {
    let head = format!("( {} >", eye.char());
    let art = [" ,,,", head.as_str(), "/u  ){}", "\\ _/_"];
    let side = |i: usize| side.get(i).copied().unwrap_or_default();
    (0..art.len()).map(|i| beside(art[i], side(i))).collect()
}

fn beside(art: &str, text: &str) -> String {
    match text.is_empty() {
        true => art.to_string(),
        false => format!("{art:<SIDE$}{text}"),
    }
}

/// Says `text` with the penguin, its eye showing `eye`. Without it, `fallback` comes first.
pub fn say(eye: Eye, fallback: char, text: &str) {
    set_mood(eye);
    let text = text.to_string();
    super::ui::show_message(super::ui::Message::Mood {
        eye,
        fallback,
        text,
    });
}

/// Before an error: knocked out, as the error follows.
pub fn knocked_out() {
    set_mood(Eye::KnockedOut);
    let mood = super::ui::Message::Mood {
        eye: Eye::KnockedOut,
        fallback: ' ',
        text: String::new(),
    };
    super::ui::show_message(mood);
}

/// When PenPen starts: it says hello, and blinks once.
pub fn hello(side: &[&str]) {
    let lines = side.iter().map(|v| v.to_string()).collect();
    super::ui::show_message(super::ui::Message::Hello(lines));
}

/// How the terminal draws a mood: the penguin with its eye, and the text beside it.
pub(super) fn draw_mood(eye: Eye, fallback: char, text: &str) {
    if text.is_empty() && eye == Eye::KnockedOut {
        return draw_knocked_out();
    }
    if !is_shown() {
        println!("{fallback} {text}");
        return;
    }
    let mut lines = text.lines();
    let first = lines.next().unwrap_or_default();
    for line in still(eye, &["", first]) {
        println!("{line}");
    }
    for line in lines {
        println!("{line}");
    }
}

fn draw_knocked_out() {
    if is_shown() {
        for line in still(Eye::KnockedOut, &[]) {
            eprintln!("{line}");
        }
    }
}

/// How the terminal says hello: the penguin, which blinks once.
pub(super) fn draw_hello(side: &[String]) {
    let side: Vec<&str> = side.iter().map(String::as_str).collect();
    let side = side.as_slice();
    if !is_shown() {
        for line in side {
            println!("{line}");
        }
        return;
    }
    let draw = |eye| {
        for line in still(eye, side) {
            println!("{line}\x1b[K");
        }
    };
    draw(Eye::Open);
    for (eye, wait) in [(Eye::Closed, 600), (Eye::Open, 150)] {
        std::thread::sleep(Duration::from_millis(wait));
        print!("\x1b[{HEIGHT}A");
        draw(eye);
    }
}

#[cfg(test)]
mod tests {
    use super::{Eye, still, walking};
    use std::time::Duration;

    #[test]
    fn it_walks_on_two_frames_and_its_eye_says_how_things_go() {
        let (a, b) = (walking(0, "Generating"), walking(1, "Generating"));
        assert_eq!(a[3], "\\ n/_");
        assert_eq!(b[3], "\\ _/n");
        assert_eq!(walking(2, ""), walking(0, ""));
        let at = Duration::from_millis;
        assert_eq!(super::waiting(at(0), "Generating"), "( o > Generating");
        assert_eq!(super::waiting(at(2900), "Generating"), "( - > Generating");
        assert_eq!(super::face(at(3100)), "( o >");
        assert!(a[2].starts_with("/u  )") && a[2].ends_with("Generating"));
        assert_eq!(a[2].find('G'), b[2].find('G'));
        let error = still(Eye::KnockedOut, &["", "Refused"]);
        assert_eq!(error[1], "( x >    Refused");
        assert_eq!(error[2], "/u  ){}");
        for eye in [Eye::Open, Eye::Closed, Eye::Happy, Eye::Surprised] {
            assert_eq!(still(eye, &[])[1].chars().count(), 5);
        }
    }

    #[test]
    fn blink_schedule_varies_intervals_and_respects_mood() {
        let start = std::time::Instant::now();
        let mut sched = super::BlinkSchedule::from_seed(42, start);
        assert_eq!(sched.eye_at(start, Eye::Happy), Eye::Happy);

        let mut blink_times = Vec::new();
        let mut was_closed = false;
        for step in 0..800 {
            let now = start + Duration::from_millis(step * 50);
            let eye = sched.eye_at(now, Eye::Open);
            if eye == Eye::Closed && !was_closed {
                blink_times.push(step * 50);
            }
            was_closed = eye == Eye::Closed;
        }
        assert!(blink_times.len() >= 6, "expected several blinks, got {blink_times:?}");
        let gaps: Vec<u64> = blink_times.windows(2).map(|w| w[1] - w[0]).collect();
        let min_gap = *gaps.iter().min().unwrap();
        let max_gap = *gaps.iter().max().unwrap();
        assert!(
            max_gap > min_gap + 1000,
            "expected irregular blink spacing, got gaps {gaps:?}"
        );
    }

    #[test]
    fn walking_scene_paces_both_directions_with_bubble_inside_canvas() {
        let mut saw_right = false;
        let mut saw_left = false;
        let mut saw_bubbles = [false; 3];
        for canvas_w in [12usize, 18usize] {
            for step in 0..16 {
                let elapsed = Duration::from_millis(step * 340);
                let rows = super::walking_scene(canvas_w, elapsed, Eye::Open);
                let rendered: Vec<String> = rows
                    .iter()
                    .map(|row| row.iter().map(|(s, _)| s.as_str()).collect::<String>())
                    .collect();
                for line in &rendered {
                    assert!(
                        line.chars().count() <= canvas_w,
                        "row {line:?} exceeded canvas {canvas_w}"
                    );
                }
                if rendered[1].contains("( o >") {
                    saw_right = true;
                }
                if rendered[1].contains("< o )") {
                    saw_left = true;
                }
                if rendered[0].contains("(.)") {
                    saw_bubbles[0] = true;
                }
                if rendered[0].contains("(..)") {
                    saw_bubbles[1] = true;
                }
                if rendered[0].contains("(...)") {
                    saw_bubbles[2] = true;
                }
            }
        }
        assert!(saw_right && saw_left);
        assert!(saw_bubbles.iter().all(|&b| b));
    }

    #[test]
    fn celebrate_scene_jumps_with_happy_face_and_keeps_wing() {
        let (hop, airborne_hop) = super::celebrate_scene(18, Duration::from_millis(80));
        let (land, airborne_land) = super::celebrate_scene(18, Duration::from_millis(600));
        assert!(airborne_hop);
        assert!(!airborne_land);
        let text: Vec<String> = hop
            .iter()
            .map(|r| r.iter().map(|(s, _)| s.as_str()).collect())
            .collect();
        assert!(text[1].contains("( ^ >"), "{text:?}");
        assert!(text[2].contains("/u  )"), "{text:?}");
        assert_eq!(land.len(), 4);
    }

    #[test]
    fn speech_probability_and_comic_bubble_stream_across_all_triggers() {
        use super::{SpeechBubble, SpeechTrigger, comic_bubble_lines, maybe_pick_speech_seed, speech_pool};
        use std::time::Instant;

        for trigger in [
            SpeechTrigger::Startup,
            SpeechTrigger::Thinking,
            SpeechTrigger::Asking,
            SpeechTrigger::Celebrate,
            SpeechTrigger::Error,
            SpeechTrigger::ModeChange,
            SpeechTrigger::Idle,
        ] {
            assert!(!speech_pool(trigger).is_empty(), "{trigger:?}");
            // 0% never speaks, 100% always speaks.
            assert!(maybe_pick_speech_seed(trigger, 0, 0).is_none());
            assert!(maybe_pick_speech_seed(trigger, 100, 99).is_some());
            // 5% speaks for seeds with seed % 100 < 5 and stays silent otherwise.
            let mut hits = 0usize;
            for seed in 0..100u64 {
                if maybe_pick_speech_seed(trigger, 5, seed).is_some() {
                    hits += 1;
                }
            }
            assert_eq!(hits, 5, "expected exact 5% hit rate for {trigger:?}");
        }

        // Multiline comic frame wraps cleanly and streams characters without changing box width.
        let text = "First try! (don't check git log)";
        let t0 = Instant::now();
        let bubble = SpeechBubble::new(text, t0);
        assert_eq!(bubble.visible_chars(t0), 1);
        assert!(!bubble.is_expired(t0));
        let mid = t0 + Duration::from_millis(320);
        let vis_mid = bubble.visible_chars(mid);
        assert!(vis_mid > 1 && vis_mid < bubble.total_chars());
        let (rows_start, w_start) = comic_bubble_lines(text, 3, 22, 8);
        let (rows_full, w_full) = comic_bubble_lines(text, bubble.total_chars(), 22, 8);
        assert_eq!(w_start, w_full, "box width must stay steady while streaming");
        assert_eq!(rows_start.len(), rows_full.len());
        assert!(rows_full[0].starts_with('┌') && rows_full[0].ends_with('┐'));
        assert!(rows_full.len() >= 5, "expected multiline wrapped box: {rows_full:?}");
        assert!(rows_full[1].starts_with("│ ") && rows_full[1].ends_with(" │"));
        let bottom = &rows_full[rows_full.len() - 2];
        assert!(bottom.starts_with('└') && bottom.ends_with('┘') && !bottom.contains('┬'));
        assert!(rows_full.last().unwrap().contains("\\/"));
        assert!(bubble.is_expired(t0 + Duration::from_secs(10)));
    }

    #[test]
    fn asking_scene_shows_question_thought_bubble_inside_canvas() {
        for canvas_w in [12usize, 18usize] {
            let rows = super::asking_scene(canvas_w, Eye::Open);
            let rendered: Vec<String> = rows
                .iter()
                .map(|r| r.iter().map(|(s, _)| s.as_str()).collect())
                .collect();
            for line in &rendered {
                assert!(
                    line.chars().count() <= canvas_w,
                    "row {line:?} exceeded canvas {canvas_w}"
                );
            }
            assert!(rendered[0].contains("(?)"), "{rendered:?}");
            assert!(rendered[1].contains("( o >°"), "{rendered:?}");
            assert!(rendered[2].contains("/u  ){}"), "{rendered:?}");
        }
    }

    #[test]
    fn idle_scene_sips_coffee_looks_around_and_sleeps() {
        let sip = super::idle_scene(18, super::IDLE_FIRST_DELAY + Duration::from_millis(500));
        let sip_text: Vec<String> = sip
            .iter()
            .map(|r| r.iter().map(|(s, _)| s.as_str()).collect())
            .collect();
        assert!(sip_text[0].contains('~'), "expected coffee steam: {sip_text:?}");
        assert!(sip_text[2].contains("/u  ){}"), "{sip_text:?}");

        let look = super::idle_scene(18, super::IDLE_FIRST_DELAY + Duration::from_millis(4500));
        let look_text: Vec<String> = look
            .iter()
            .map(|r| r.iter().map(|(s, _)| s.as_str()).collect())
            .collect();
        assert!(look_text[1].contains("< o )"), "expected look-left: {look_text:?}");
        assert!(look_text[2].contains(r"{}(  u\"), "expected mirrored torso: {look_text:?}");
        assert!(look_text[3].contains(r"_\_ /"), "expected mirrored feet: {look_text:?}");
        let head_col = look_text[1].find('<').unwrap();
        let body_col = look_text[2].find('(').unwrap();
        let feet_col = look_text[3].find('_').unwrap();
        assert_eq!((head_col, body_col, feet_col), (head_col, head_col, head_col));

        let sleep = super::idle_scene(18, super::IDLE_SLEEP_DELAY + Duration::from_millis(1600));
        let sleep_text: Vec<String> = sleep
            .iter()
            .map(|r| r.iter().map(|(s, _)| s.as_str()).collect())
            .collect();
        assert!(sleep_text[0].contains("(zZz)"), "expected sleep bubble: {sleep_text:?}");
        assert!(sleep_text[1].contains("( - >"), "{sleep_text:?}");
    }

    #[test]
    fn wakeup_scene_hops_surprised_then_lands_normal() {
        let (hop, airborne_hop) = super::wakeup_scene(18, Duration::from_millis(80));
        let (land, airborne_land) = super::wakeup_scene(18, Duration::from_millis(320));
        assert!(airborne_hop);
        assert!(!airborne_land);
        let hop_text: Vec<String> = hop
            .iter()
            .map(|r| r.iter().map(|(s, _)| s.as_str()).collect())
            .collect();
        let land_text: Vec<String> = land
            .iter()
            .map(|r| r.iter().map(|(s, _)| s.as_str()).collect())
            .collect();
        assert!(hop_text[0].contains("(!)"), "{hop_text:?}");
        assert!(hop_text[1].contains("( @ >"), "{hop_text:?}");
        assert!(land_text[1].contains("( o >"), "{land_text:?}");
        assert!(land_text[2].contains("/u  ){}"), "{land_text:?}");
    }
}
