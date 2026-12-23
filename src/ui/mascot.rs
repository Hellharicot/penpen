//! PenPen's penguin. It walks while a model works, at the pace of an old game, and its eye
//! shows how things go: happy when work is done, surprised when you are asked something,
//! knocked out on an error. Only in a terminal, and `tui.mascot: false` turns it off.
use crate::base::IS_STDOUT_TERMINAL;
pub use crate::domain::ui_port::{Eye, mascot_still as still};

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Lines of each drawing.
pub const HEIGHT: u16 = 4;
/// Width of the still right-facing penguin (head/torso/feet).
pub const STILL_WIDTH: usize = 5;
/// One step of the walk.
pub const STEP: Duration = Duration::from_millis(450);
/// Where the text next to the penguin starts.
const SIDE: usize = 9;

const WALK: [[&str; 4]; 2] = [
    ["*;;,", "( o >", "/u  )", r"\ n/_"],
    ["*;;,", "( o >", "/u  )", r"\ _/n"],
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

/// Which direction PenPen (or its head) is facing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Right,
    Left,
}

/// Formats PenPen's head facing `dir` with `eye`.
pub fn head_facing(eye: Eye, dir: Direction) -> String {
    match dir {
        Direction::Right => format!("( {} >", eye.char()),
        Direction::Left => format!("< {} )", eye.char()),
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
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "kept as part of the mascot animation/drawing palette"
    )
)]
pub const PACE_STEP: Duration = Duration::from_millis(340);
/// Wing flap cadence when PenPen flaps its wings.
#[expect(
    dead_code,
    reason = "kept as part of the mascot animation/drawing palette"
)]
pub const FLAP_STEP: Duration = Duration::from_millis(140);
/// Head-shake cadence when PenPen shakes off water droplets.
#[expect(
    dead_code,
    reason = "kept as part of the mascot animation/drawing palette"
)]
pub const SHAKE_STEP: Duration = Duration::from_millis(95);
/// Foot-tapping (trépignement) cadence when PenPen taps its feet in place.
#[expect(
    dead_code,
    reason = "kept as part of the mascot animation/drawing palette"
)]
pub const TAP_STEP: Duration = Duration::from_millis(140);
/// Dot cadence for the `. .. ...` thought bubble next to the penguin's head.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "kept as part of the mascot animation/drawing palette"
    )
)]
pub const BUBBLE_STEP: Duration = Duration::from_millis(420);
/// Total duration of the happy victory jump when a turn finishes.
pub const CELEBRATE_DURATION: Duration = Duration::from_millis(820);
/// Total duration of the startled hop when PenPen wakes up from idle/sleep.
pub const WAKEUP_DURATION: Duration = Duration::from_millis(450);

const WALK_RIGHT: [[&str; 4]; 2] = [
    ["*;;, ", "( o >", "/u  )", r"\ n/_"],
    ["*;;, ", "( o >", "/u  )", r"\ _/n"],
];

const WALK_LEFT: [[&str; 4]; 2] = [
    [" ,;;*", "< o )", r"(  u\", r"_\n /"],
    [" ,;;*", "< o )", r"(  u\", r"n\_ /"],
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

#[derive(Debug, Clone)]
struct Rng {
    state: u64,
}

impl Rng {
    fn from_entropy(nonce: &AtomicU64, salt: u64) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x5A17_C0DE);
        let pid = u64::from(std::process::id());
        let n = nonce.fetch_add(1, Ordering::Relaxed);
        let seed = nanos ^ pid.rotate_left(23) ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ salt;
        Self::from_seed(seed)
    }

    fn from_seed(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        Self {
            state: if z == 0 { 0xD1B5_4A32_D192_ED03 } else { z },
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    fn range_u64(&mut self, min: u64, max: u64) -> u64 {
        if max <= min {
            return min;
        }
        min + (self.next_u64() % (max - min + 1))
    }

    fn range_usize(&mut self, min: usize, max: usize) -> usize {
        if max <= min {
            return min;
        }
        min + (self.next_u64() as usize % (max - min + 1))
    }

    fn chance(&mut self, pct: u8) -> bool {
        pct >= 100 || (pct > 0 && (self.next_u64() % 100) < u64::from(pct))
    }
}

static BLINK_NONCE: AtomicU64 = AtomicU64::new(1);

/// Irregular, natural blink rhythm: alternates between quick double-blinks, brisk pauses,
/// and longer calm stares so the penguin feels alive instead of metronomic.
#[derive(Debug, Clone)]
pub struct BlinkSchedule {
    rng: Rng,
    closed: bool,
    next_change: Instant,
    can_double_blink: bool,
}

impl BlinkSchedule {
    pub fn new(now: Instant) -> Self {
        let rng = Rng::from_entropy(&BLINK_NONCE, 0xB11A_C5EED);
        Self::from_rng(rng, now)
    }

    #[cfg(test)]
    pub fn from_seed(seed: u64, now: Instant) -> Self {
        Self::from_rng(Rng::from_seed(seed), now)
    }

    fn from_rng(mut rng: Rng, now: Instant) -> Self {
        let initial = rng.range_u64(1100, 3200);
        Self {
            rng,
            closed: false,
            next_change: now + Duration::from_millis(initial),
            can_double_blink: true,
        }
    }

    /// Advances the blink state to `now` and returns the eye to draw.
    pub fn eye_at(&mut self, now: Instant, base: Eye) -> Eye {
        if base != Eye::Open {
            return base;
        }
        if now >= self.next_change {
            if !self.closed {
                self.closed = true;
                let close_ms = self.rng.range_u64(105, 200);
                self.next_change = now + Duration::from_millis(close_ms);
            } else {
                self.closed = false;
                let open_ms = if self.can_double_blink && self.rng.chance(28) {
                    self.can_double_blink = false;
                    self.rng.range_u64(130, 230)
                } else {
                    self.can_double_blink = true;
                    let pace = self.rng.next_u64() % 100;
                    if pace < 28 {
                        self.rng.range_u64(650, 1750)
                    } else if pace < 68 {
                        self.rng.range_u64(2000, 4100)
                    } else {
                        self.rng.range_u64(4400, 7400)
                    }
                };
                self.next_change = now + Duration::from_millis(open_ms);
            }
        }
        if self.closed { Eye::Closed } else { Eye::Open }
    }
}

/// Full 4-line still penguin (with its mug in its left wing) for the TUI left gutter.
pub fn still_art(eye: Eye) -> [String; 4] {
    still_facing_art(eye, Direction::Right)
}

/// 4-line penguin holding its mug `[]` in its left wing, facing `dir`.
pub fn still_facing_art(eye: Eye, dir: Direction) -> [String; 4] {
    match dir {
        Direction::Right => [
            "*;;,".to_string(),
            head_facing(eye, Direction::Right),
            "/u  )]".to_string(),
            r"\ _/_".to_string(),
        ],
        Direction::Left => [
            "  ,;;*".to_string(),
            format!(" {}", head_facing(eye, Direction::Left)),
            r"[]c  \".to_string(),
            r" _\_ /".to_string(),
        ],
    }
}

/// 4-line penguin turning only its head (`< o )` or `( o >`) without moving its body.
pub fn head_turn_art(head_dir: Direction, eye: Eye, with_mug: bool) -> [String; 4] {
    let crest = match head_dir {
        Direction::Right => "*;;,",
        Direction::Left => " ,;;*",
    };
    let body = if with_mug { "/u  )]" } else { "/u  )" };
    [
        crest.to_string(),
        head_facing(eye, head_dir),
        body.to_string(),
        r"\ _/_".to_string(),
    ]
}

/// 4-line penguin rapidly shaking its head left and right (`< - )` <-> `( - >`) while its
/// torso and feet remain anchored facing `body_dir`.
pub fn shake_head_art(step: usize, body_dir: Direction, eye: Eye, with_mug: bool) -> [String; 4] {
    let head_dir = if step.is_multiple_of(2) {
        Direction::Left
    } else {
        Direction::Right
    };
    match body_dir {
        Direction::Right => [
            match head_dir {
                Direction::Left => " ,;;*".to_string(),
                Direction::Right => "*;;, ".to_string(),
            },
            head_facing(eye, head_dir),
            if with_mug { "/u  )]" } else { "/u  )" }.to_string(),
            r"\ _/_".to_string(),
        ],
        Direction::Left if with_mug => [
            match head_dir {
                Direction::Left => "  ,;;*".to_string(),
                Direction::Right => " *;;,".to_string(),
            },
            format!(" {}", head_facing(eye, head_dir)),
            r"[]c  \".to_string(),
            r" _\_ /".to_string(),
        ],
        Direction::Left => [
            match head_dir {
                Direction::Left => " ,;;*".to_string(),
                Direction::Right => "*;;, ".to_string(),
            },
            head_facing(eye, head_dir),
            r"(  u\".to_string(),
            r"_\_ /".to_string(),
        ],
    }
}

fn shake_droplets(step: usize) -> (&'static str, &'static str) {
    match step % 4 {
        0 => (" ·'", " ·"),
        1 => (" '", "  ·"),
        2 => (" ·", " '"),
        _ => ("  ·", " '"),
    }
}

/// 4-line penguin with its wing down (`u`) or raised (`^`) for wing-flapping animations.
pub fn flap_art(wing_up: bool, eye: Eye) -> [String; 4] {
    [
        "*;;,".to_string(),
        head_facing(eye, Direction::Right),
        if wing_up { "/^  )" } else { "/u  )" }.to_string(),
        r"\ _/_".to_string(),
    ]
}

/// 4-line penguin tapping its feet in place (`trépigner`: alternating `\ n/_` and `\ _/n`).
pub fn tap_feet_art(step: usize, eye: Eye, with_mug: bool) -> [String; 4] {
    [
        "*;;,".to_string(),
        head_facing(eye, Direction::Right),
        if with_mug { "/u  )]" } else { "/u  )" }.to_string(),
        if step.is_multiple_of(2) {
            r"\ n/_"
        } else {
            r"\ _/n"
        }
        .to_string(),
    ]
}

/// Horizontal starting column for a mascot row of `width` chars at `pos_offset` from center.
pub fn scene_x(canvas_w: usize, width: usize, pos_offset: i8) -> usize {
    let center = canvas_w.saturating_sub(STILL_WIDTH) / 2;
    (center as isize + isize::from(pos_offset)).clamp(0, canvas_w.saturating_sub(width) as isize)
        as usize
}

fn art_scene_at(canvas_w: usize, art: [String; 4], width: usize, pos_offset: i8) -> [SceneRow; 4] {
    let max_w = art
        .iter()
        .map(|s| s.chars().count())
        .max()
        .unwrap_or(width)
        .max(width);
    let pad = scene_x(canvas_w, max_w, pos_offset);
    std::array::from_fn(|i| {
        let mut row = Vec::with_capacity(2);
        if pad > 0 {
            row.push((" ".repeat(pad), MascotPart::Space));
        }
        row.push((art[i].clone(), MascotPart::Body));
        row
    })
}

fn center_art_scene(canvas_w: usize, art: [String; 4], width: usize) -> [SceneRow; 4] {
    art_scene_at(canvas_w, art, width, 0)
}

/// Idle 4-line TUI scene: the penguin centered inside `canvas_w` with its mug.
#[expect(
    dead_code,
    reason = "kept as part of the mascot animation/drawing palette"
)]
pub fn still_scene(canvas_w: usize, eye: Eye) -> [SceneRow; 4] {
    still_scene_at(canvas_w, eye, 0)
}

/// Idle 4-line TUI scene at `pos_offset` columns from center.
pub fn still_scene_at(canvas_w: usize, eye: Eye, pos_offset: i8) -> [SceneRow; 4] {
    art_scene_at(canvas_w, still_art(eye), STILL_WIDTH, pos_offset)
}

/// Wing-flapping 4-line TUI scene (`u` <-> `^`).
#[expect(
    dead_code,
    reason = "kept as part of the mascot animation/drawing palette"
)]
pub fn flap_scene(canvas_w: usize, elapsed: Duration, eye: Eye) -> [SceneRow; 4] {
    let wing_up = (elapsed.as_millis() / FLAP_STEP.as_millis()).is_multiple_of(2);
    center_art_scene(canvas_w, flap_art(wing_up, eye), STILL_WIDTH)
}

/// Foot-tapping (`trépigner`) 4-line TUI scene in place.
#[expect(
    dead_code,
    reason = "kept as part of the mascot animation/drawing palette"
)]
pub fn tapping_scene(
    canvas_w: usize,
    elapsed: Duration,
    eye: Eye,
    with_mug: bool,
) -> [SceneRow; 4] {
    let step = (elapsed.as_millis() / TAP_STEP.as_millis()) as usize;
    center_art_scene(canvas_w, tap_feet_art(step, eye, with_mug), STILL_WIDTH)
}

/// What PenPen is doing while idle (between `IDLE_FIRST_DELAY` and `IDLE_SLEEP_DELAY`,
/// or `Sleep` once `IDLE_SLEEP_DELAY` is reached).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleAction {
    /// Standing calmly with its mug, blinking naturally.
    Rest,
    /// Sipping steaming coffee (`~` rising above the mug).
    SipCoffee {
        happy_ms: u64,
        steam_ms: u64,
        start_closed: bool,
    },
    /// Turning only its head left without moving its body.
    HeadTurnLeft,
    /// Turning its whole body left, holding the mug in its left wing.
    BodyTurnLeft { glance_right_at_ms: Option<u64> },
    /// Stretching and flapping its wings (`u` <-> `^`) in natural bursts.
    FlapWings {
        eye: Eye,
        step_ms: u64,
        burst_ms: u64,
        pause_ms: u64,
    },
    /// Rapidly shaking its head left and right to flick off excess water.
    ShakeHead { step_ms: u64, with_mug: bool },
    /// Tapping its feet in place (`trépigner`) looking annoyed (`( = >`).
    TapFeet {
        eye: Eye,
        with_mug: bool,
        step_ms: u64,
        burst_ms: u64,
        pause_ms: u64,
    },
    /// Taking a couple casual steps during idle and staying where it stops.
    Pace {
        dir: Direction,
        step_ms: u64,
        start_offset: i8,
        steps: u8,
    },
    /// Dozing off with `,;;* zZz` after `IDLE_SLEEP_DELAY`.
    Sleep,
}

/// Snapshot of PenPen's current idle state for rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleFrame {
    pub action: IdleAction,
    pub action_elapsed: Duration,
    pub blink_eye: Eye,
    pub pos_offset: i8,
}

static IDLE_NONCE: AtomicU64 = AtomicU64::new(1);

fn idle_pace_offset(
    start_offset: i8,
    dir: Direction,
    steps: u8,
    step_ms: u64,
    elapsed: Duration,
) -> i8 {
    let done = (elapsed.as_millis() / u128::from(step_ms.max(1)))
        .min(u128::from(steps.saturating_sub(1))) as i8;
    let delta = match dir {
        Direction::Right => done,
        Direction::Left => -done,
    };
    (start_offset + delta).clamp(-2, 2)
}

/// Weighted-random idle director so PenPen's idle motions (sipping coffee, glancing around,
/// turning around, flapping wings, tapping feet annoyed, strolling, and resting) vary in
/// order, pacing, and duration instead of repeating a predictable fixed loop.
#[derive(Debug, Clone)]
pub struct IdleSchedule {
    rng: Rng,
    pos_offset: i8,
    current: Option<(IdleAction, Instant, Instant)>,
}

impl IdleSchedule {
    pub fn new(now: Instant) -> Self {
        let _ = now;
        Self {
            rng: Rng::from_entropy(&IDLE_NONCE, 0x71DE_5EED),
            pos_offset: 0,
            current: None,
        }
    }

    #[cfg(test)]
    pub fn from_seed(seed: u64) -> Self {
        Self {
            rng: Rng::from_seed(seed),
            pos_offset: 0,
            current: None,
        }
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "kept as part of the mascot animation/drawing palette"
        )
    )]
    pub fn reset(&mut self) {
        self.current = None;
    }

    pub fn reset_at(&mut self, pos_offset: i8) {
        self.pos_offset = pos_offset.clamp(-2, 2);
        self.current = None;
    }

    pub fn sync_offset(&mut self, pos_offset: i8) {
        if self.current.is_none() {
            self.pos_offset = pos_offset.clamp(-2, 2);
        }
    }

    fn pick_next(
        &mut self,
        prev: Option<IdleAction>,
        idle_elapsed: Duration,
    ) -> (IdleAction, Duration) {
        // As idle drags on toward sleep, PenPen gets a bit more restless (taps feet) or drowsy (longer rests).
        let late_idle = idle_elapsed >= IDLE_FIRST_DELAY + Duration::from_secs(35);

        // Weighted action table:
        // 0 = SipCoffee, 1 = HeadTurnLeft, 2 = BodyTurnLeft, 3 = FlapWings,
        // 4 = TapFeet, 5 = Rest, 6 = Pace, 7 = ShakeHead
        let weights: [u32; 8] = match prev {
            None => [24, 20, 8, 10, 8, 14, 8, 8],
            Some(IdleAction::Rest) => {
                if late_idle {
                    [16, 14, 10, 10, 20, 10, 10, 10]
                } else {
                    [24, 18, 12, 12, 10, 6, 10, 8]
                }
            }
            Some(IdleAction::HeadTurnLeft) => [15, 0, 26, 10, 10, 20, 10, 9],
            Some(IdleAction::BodyTurnLeft { .. }) => [18, 12, 0, 12, 10, 30, 10, 8],
            Some(IdleAction::SipCoffee { .. }) => {
                if late_idle {
                    [6, 16, 10, 12, 18, 20, 10, 8]
                } else {
                    [6, 20, 10, 12, 10, 24, 10, 8]
                }
            }
            Some(IdleAction::FlapWings { .. }) => [20, 16, 10, 0, 10, 24, 10, 10],
            Some(IdleAction::ShakeHead { .. }) => [20, 14, 10, 14, 10, 22, 10, 0],
            Some(IdleAction::TapFeet { .. }) => [16, 16, 10, 12, 0, 24, 12, 10],
            Some(IdleAction::Pace { .. }) => [20, 16, 10, 12, 12, 20, 0, 10],
            Some(IdleAction::Sleep) => [0, 0, 0, 0, 0, 100, 0, 0],
        };

        let total: u32 = weights.iter().sum();
        let mut roll = (self.rng.next_u64() % u64::from(total)) as u32;
        let mut kind = 5usize;
        for (idx, &w) in weights.iter().enumerate() {
            if roll < w {
                kind = idx;
                break;
            }
            roll -= w;
        }

        match kind {
            0 => {
                let dur = self.rng.range_u64(2100, 4900);
                let happy_ms = self.rng.range_u64(900, dur.saturating_sub(650).max(1000));
                let steam_ms = self.rng.range_u64(480, 760);
                let start_closed = self.rng.chance(35);
                (
                    IdleAction::SipCoffee {
                        happy_ms,
                        steam_ms,
                        start_closed,
                    },
                    Duration::from_millis(dur),
                )
            }
            1 => (
                IdleAction::HeadTurnLeft,
                Duration::from_millis(self.rng.range_u64(750, 2400)),
            ),
            2 => {
                let dur = self.rng.range_u64(1300, 3500);
                let glance_right_at_ms = if dur >= 1800 && self.rng.chance(45) {
                    Some(self.rng.range_u64(900, dur - 700))
                } else {
                    None
                };
                (
                    IdleAction::BodyTurnLeft { glance_right_at_ms },
                    Duration::from_millis(dur),
                )
            }
            3 => {
                let eye = if self.rng.chance(65) {
                    Eye::Happy
                } else {
                    Eye::Open
                };
                let step_ms = self.rng.range_u64(110, 185);
                let burst_ms = self.rng.range_u64(450, 1050);
                let pause_ms = self.rng.range_u64(260, 680);
                (
                    IdleAction::FlapWings {
                        eye,
                        step_ms,
                        burst_ms,
                        pause_ms,
                    },
                    Duration::from_millis(self.rng.range_u64(1000, 2600)),
                )
            }
            4 => {
                let with_mug = self.rng.chance(60);
                let step_ms = self.rng.range_u64(115, 200);
                let burst_ms = self.rng.range_u64(520, 1200);
                let pause_ms = self.rng.range_u64(240, 620);
                (
                    IdleAction::TapFeet {
                        eye: Eye::Annoyed,
                        with_mug,
                        step_ms,
                        burst_ms,
                        pause_ms,
                    },
                    Duration::from_millis(self.rng.range_u64(1200, 3100)),
                )
            }
            6 => {
                let dir = if self.pos_offset <= -2 {
                    Direction::Right
                } else if self.pos_offset >= 2 {
                    Direction::Left
                } else if self.rng.chance(50) {
                    Direction::Right
                } else {
                    Direction::Left
                };
                let max_steps = match dir {
                    Direction::Right => (2 - self.pos_offset).max(1) as u8,
                    Direction::Left => (self.pos_offset + 2).max(1) as u8,
                };
                let steps = self.rng.range_usize(1, usize::from(max_steps.min(3))) as u8;
                let step_ms = self.rng.range_u64(300, 440);
                let start_offset = self.pos_offset;
                (
                    IdleAction::Pace {
                        dir,
                        step_ms,
                        start_offset,
                        steps,
                    },
                    Duration::from_millis(u64::from(steps) * step_ms),
                )
            }
            7 => {
                let step_ms = self.rng.range_u64(80, 115);
                let with_mug = self.rng.chance(65);
                let dur = self.rng.range_u64(700, 1250);
                (
                    IdleAction::ShakeHead { step_ms, with_mug },
                    Duration::from_millis(dur),
                )
            }
            _ => (
                IdleAction::Rest,
                Duration::from_millis(self.rng.range_u64(1400, 5800)),
            ),
        }
    }

    /// Advances the randomized idle state to `now` and returns the frame to render.
    pub fn frame_at(&mut self, now: Instant, idle_elapsed: Duration, blink_eye: Eye) -> IdleFrame {
        if idle_elapsed >= IDLE_SLEEP_DELAY {
            if let Some((
                IdleAction::Pace {
                    dir,
                    step_ms,
                    start_offset,
                    steps,
                },
                started_at,
                _,
            )) = self.current
            {
                self.pos_offset = idle_pace_offset(
                    start_offset,
                    dir,
                    steps,
                    step_ms,
                    now.saturating_duration_since(started_at),
                );
            }
            self.current = None;
            return IdleFrame {
                action: IdleAction::Sleep,
                action_elapsed: idle_elapsed.saturating_sub(IDLE_SLEEP_DELAY),
                blink_eye,
                pos_offset: self.pos_offset,
            };
        }

        let need_next = match self.current {
            None => true,
            Some((_, _, ends_at)) => now >= ends_at,
        };
        if need_next {
            let prev = self.current.map(|(a, _, _)| a);
            if let Some(IdleAction::Pace {
                dir,
                start_offset,
                steps,
                ..
            }) = prev
            {
                let delta = match dir {
                    Direction::Right => steps as i8,
                    Direction::Left => -(steps as i8),
                };
                self.pos_offset = (start_offset + delta).clamp(-2, 2);
            }
            let (action, dur) = self.pick_next(prev, idle_elapsed);
            self.current = Some((action, now, now + dur));
        }

        let (action, started_at, _) = self.current.expect("idle action initialized");
        let action_elapsed = now.saturating_duration_since(started_at);
        let pos_offset = match action {
            IdleAction::Pace {
                dir,
                step_ms,
                start_offset,
                steps,
            } => idle_pace_offset(start_offset, dir, steps, step_ms, action_elapsed),
            _ => self.pos_offset,
        };
        IdleFrame {
            action,
            action_elapsed,
            blink_eye,
            pos_offset,
        }
    }
}

/// 4-line TUI scene for the current `IdleFrame` (sipping coffee, looking around, flapping wings,
/// tapping feet annoyed, strolling, resting calmly, or sleeping with `,;;* zZz`).
pub fn idle_scene(canvas_w: usize, frame: IdleFrame) -> [SceneRow; 4] {
    match frame.action {
        IdleAction::Sleep => {
            let step = ((frame.action_elapsed.as_millis() / 750) % 3) as usize;
            let zzz = match step {
                0 => "z",
                1 => "zz",
                _ => "zZz",
            };
            let pad = scene_x(canvas_w, 9, frame.pos_offset);
            let mut r0 = Vec::with_capacity(3);
            if pad > 0 {
                r0.push((" ".repeat(pad), MascotPart::Space));
            }
            r0.push((" ,;;* ".to_string(), MascotPart::Body));
            r0.push((zzz.to_string(), MascotPart::BubbleDots));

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
            r2.push(("/u  )".to_string(), MascotPart::Body));

            let mut r3 = Vec::with_capacity(2);
            if pad > 0 {
                r3.push((" ".repeat(pad), MascotPart::Space));
            }
            r3.push((r"\ _/_".to_string(), MascotPart::Body));

            [r0, r1, r2, r3]
        }
        IdleAction::Rest => still_scene_at(canvas_w, frame.blink_eye, frame.pos_offset),
        IdleAction::SipCoffee {
            happy_ms,
            steam_ms,
            start_closed,
        } => {
            let elapsed_ms = frame.action_elapsed.as_millis();
            let puff = (elapsed_ms / u128::from(steam_ms.max(200))).is_multiple_of(2);
            let eye = if elapsed_ms < u128::from(happy_ms) {
                if start_closed {
                    Eye::Closed
                } else {
                    Eye::Happy
                }
            } else if start_closed {
                Eye::Happy
            } else {
                Eye::Closed
            };
            let pad = scene_x(canvas_w, 7, frame.pos_offset);
            let mut r0 = Vec::with_capacity(3);
            if pad > 0 {
                r0.push((" ".repeat(pad), MascotPart::Space));
            }
            r0.push(("*;;, ".to_string(), MascotPart::Body));
            r0.push((
                if puff { " ~" } else { "~ " }.to_string(),
                MascotPart::BubbleDots,
            ));

            let mut r1 = Vec::with_capacity(3);
            if pad > 0 {
                r1.push((" ".repeat(pad), MascotPart::Space));
            }
            r1.push((head_facing(eye, Direction::Right), MascotPart::Body));
            r1.push((
                if puff { "~ " } else { " ~" }.to_string(),
                MascotPart::BubbleEdge,
            ));

            let mut r2 = Vec::with_capacity(2);
            if pad > 0 {
                r2.push((" ".repeat(pad), MascotPart::Space));
            }
            r2.push(("/u  )]".to_string(), MascotPart::Body));

            let mut r3 = Vec::with_capacity(2);
            if pad > 0 {
                r3.push((" ".repeat(pad), MascotPart::Space));
            }
            r3.push((r"\ _/_".to_string(), MascotPart::Body));

            [r0, r1, r2, r3]
        }
        IdleAction::HeadTurnLeft => art_scene_at(
            canvas_w,
            head_turn_art(Direction::Left, frame.blink_eye, true),
            STILL_WIDTH,
            frame.pos_offset,
        ),
        IdleAction::BodyTurnLeft { glance_right_at_ms } => {
            let pad = scene_x(canvas_w, 6, frame.pos_offset);
            let left_pad = pad.saturating_sub(1);
            let glancing_right = glance_right_at_ms.is_some_and(|t| {
                let ms = frame.action_elapsed.as_millis();
                ms >= u128::from(t) && ms < u128::from(t + 620)
            });
            let art = if glancing_right {
                [
                    " *;;,".to_string(),
                    format!(" {}", head_facing(frame.blink_eye, Direction::Right)),
                    r"[]c  \".to_string(),
                    r" _\_ /".to_string(),
                ]
            } else {
                still_facing_art(frame.blink_eye, Direction::Left)
            };
            std::array::from_fn(|i| {
                let mut row = Vec::with_capacity(2);
                if left_pad > 0 {
                    row.push((" ".repeat(left_pad), MascotPart::Space));
                }
                row.push((art[i].clone(), MascotPart::Body));
                row
            })
        }
        IdleAction::FlapWings {
            eye,
            step_ms,
            burst_ms,
            pause_ms,
        } => {
            let cycle = u128::from((burst_ms + pause_ms).max(1));
            let in_cycle = frame.action_elapsed.as_millis() % cycle;
            let wing_up = if in_cycle < u128::from(burst_ms) {
                (in_cycle / u128::from(step_ms.max(60))).is_multiple_of(2)
            } else {
                false
            };
            let shown_eye = if eye == Eye::Open {
                frame.blink_eye
            } else {
                eye
            };
            art_scene_at(
                canvas_w,
                flap_art(wing_up, shown_eye),
                STILL_WIDTH,
                frame.pos_offset,
            )
        }
        IdleAction::ShakeHead { step_ms, with_mug } => {
            let step = (frame.action_elapsed.as_millis() / u128::from(step_ms.max(60))) as usize;
            let art = shake_head_art(step, Direction::Right, Eye::Closed, with_mug);
            let (drop_top, drop_head) = shake_droplets(step);
            let pad = scene_x(canvas_w, 8, frame.pos_offset);
            let can_spray =
                pad + 5 + drop_top.chars().count().max(drop_head.chars().count()) <= canvas_w;

            let mut r0 = Vec::with_capacity(3);
            if pad > 0 {
                r0.push((" ".repeat(pad), MascotPart::Space));
            }
            r0.push((art[0].clone(), MascotPart::Body));
            if can_spray {
                r0.push((drop_top.to_string(), MascotPart::BubbleDots));
            }

            let mut r1 = Vec::with_capacity(3);
            if pad > 0 {
                r1.push((" ".repeat(pad), MascotPart::Space));
            }
            r1.push((art[1].clone(), MascotPart::Body));
            if can_spray {
                r1.push((drop_head.to_string(), MascotPart::BubbleEdge));
            }

            let mut r2 = Vec::with_capacity(2);
            if pad > 0 {
                r2.push((" ".repeat(pad), MascotPart::Space));
            }
            r2.push((art[2].clone(), MascotPart::Body));

            let mut r3 = Vec::with_capacity(2);
            if pad > 0 {
                r3.push((" ".repeat(pad), MascotPart::Space));
            }
            r3.push((art[3].clone(), MascotPart::Body));

            [r0, r1, r2, r3]
        }
        IdleAction::TapFeet {
            eye,
            with_mug,
            step_ms,
            burst_ms,
            pause_ms,
        } => {
            let cycle = u128::from((burst_ms + pause_ms).max(1));
            let in_cycle = frame.action_elapsed.as_millis() % cycle;
            let art = if in_cycle < u128::from(burst_ms) {
                let step = (in_cycle / u128::from(step_ms.max(60))) as usize;
                tap_feet_art(step, eye, with_mug)
            } else {
                [
                    "*;;,".to_string(),
                    head_facing(eye, Direction::Right),
                    if with_mug { "/u  )]" } else { "/u  )" }.to_string(),
                    r"\ _/_".to_string(),
                ]
            };
            art_scene_at(canvas_w, art, STILL_WIDTH, frame.pos_offset)
        }
        IdleAction::Pace { dir, step_ms, .. } => {
            let step = (frame.action_elapsed.as_millis() / u128::from(step_ms.max(120))) as usize;
            let foot = step % 2;
            let x = scene_x(canvas_w, STILL_WIDTH, frame.pos_offset);
            let base = match dir {
                Direction::Right => WALK_RIGHT[foot],
                Direction::Left => WALK_LEFT[foot],
            };
            let head = head_facing(frame.blink_eye, dir);
            let lines = [
                base[0].to_string(),
                head,
                base[2].to_string(),
                base[3].to_string(),
            ];
            std::array::from_fn(|i| {
                let mut row = Vec::with_capacity(2);
                if x > 0 {
                    row.push((" ".repeat(x), MascotPart::Space));
                }
                row.push((lines[i].clone(), MascotPart::Body));
                row
            })
        }
    }
}

/// Randomized variation for PenPen's victory celebration jump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CelebrateStyle {
    pub hops: u8,
    pub flap_ms: u64,
}

impl Default for CelebrateStyle {
    fn default() -> Self {
        Self {
            hops: 2,
            flap_ms: 110,
        }
    }
}

static CELEBRATE_NONCE: AtomicU64 = AtomicU64::new(1);

impl CelebrateStyle {
    pub fn random() -> Self {
        let mut rng = Rng::from_entropy(&CELEBRATE_NONCE, 0xCE1E_B2A7);
        Self {
            hops: if rng.chance(35) { 1 } else { 2 },
            flap_ms: rng.range_u64(95, 145),
        }
    }
}

/// Actions PenPen can perform while pacing/waiting for a model (`WalkSchedule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkAction {
    /// Walking step-by-step with a `. .. ...` thought bubble.
    Pace {
        dir: Direction,
        steps: u8,
        step_ms: u64,
        start_col: u8,
    },
    /// Stopping mid-walk to ponder (and optionally glance the other way).
    Pause { dir: Direction, look: Direction },
    /// Stopping for a quick sip of coffee while thinking.
    SipCoffee { happy_ms: u64, steam_ms: u64 },
    /// Tapping feet impatiently (`( = >`) during longer model waits.
    TapFeet { step_ms: u64 },
    /// Quick wing stretch while thinking.
    FlapStretch { step_ms: u64 },
    /// Rapid head shake to clear its head while thinking.
    ShakeHead { dir: Direction, step_ms: u64 },
}

/// Snapshot of PenPen's randomized thinking/walking state for rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkFrame {
    pub action: WalkAction,
    pub action_elapsed: Duration,
    pub col_offset: u8,
    pub dots: u8,
    pub eye: Eye,
}

impl WalkFrame {
    /// Horizontal offset relative to the centered still position (`-2..=+2`).
    pub fn pos_offset(self) -> i8 {
        (self.col_offset as i8).clamp(0, 4) - 2
    }
}

static WALK_NONCE: AtomicU64 = AtomicU64::new(1);

fn step_walk_pos(mut col: u8, mut dir: Direction, steps: u8) -> (u8, Direction) {
    for _ in 0..steps {
        match dir {
            Direction::Right => {
                if col < 4 {
                    col += 1;
                } else {
                    dir = Direction::Left;
                    col = 3;
                }
            }
            Direction::Left => {
                if col > 0 {
                    col -= 1;
                } else {
                    dir = Direction::Right;
                    col = 1;
                }
            }
        }
    }
    (col, dir)
}

/// Non-deterministic pacing director while a model is working, replacing the rigid
/// back-and-forth metronome with organic steps, thinking pauses, glances, coffee sips,
/// and occasional impatient foot-taps on long waits.
#[derive(Debug, Clone)]
pub struct WalkSchedule {
    rng: Rng,
    dir: Direction,
    col_offset: u8,
    dots_step_ms: u64,
    dots_started: Option<Instant>,
    current: Option<(WalkAction, Instant, Instant)>,
}

impl WalkSchedule {
    pub fn new(now: Instant) -> Self {
        let mut sched = Self {
            rng: Rng::from_entropy(&WALK_NONCE, 0xCA1C_5EED),
            dir: Direction::Right,
            col_offset: 2,
            dots_step_ms: 420,
            dots_started: Some(now),
            current: None,
        };
        sched.reset(now);
        sched
    }

    #[cfg(test)]
    pub fn from_seed(seed: u64, now: Instant) -> Self {
        let mut sched = Self {
            rng: Rng::from_seed(seed),
            dir: Direction::Right,
            col_offset: 2,
            dots_step_ms: 420,
            dots_started: Some(now),
            current: None,
        };
        sched.reset(now);
        sched
    }

    pub fn reset(&mut self, now: Instant) {
        self.reset_at(now, 0);
    }

    pub fn reset_at(&mut self, now: Instant, pos_offset: i8) {
        self.current = None;
        self.col_offset = (pos_offset.clamp(-2, 2) + 2) as u8;
        self.dir = if self.col_offset == 0 {
            Direction::Right
        } else if self.col_offset >= 4 {
            Direction::Left
        } else if self.rng.chance(60) {
            Direction::Right
        } else {
            Direction::Left
        };
        self.dots_step_ms = self.rng.range_u64(340, 520);
        self.dots_started = Some(now);
    }

    fn pick_pace(&mut self, can_flip: bool) -> (WalkAction, Duration) {
        if self.col_offset == 0 {
            self.dir = Direction::Right;
        } else if self.col_offset >= 4 {
            self.dir = Direction::Left;
        } else if can_flip && self.rng.chance(30) {
            self.dir = match self.dir {
                Direction::Right => Direction::Left,
                Direction::Left => Direction::Right,
            };
        }
        let max_steps = match self.dir {
            Direction::Right => 4 - self.col_offset,
            Direction::Left => self.col_offset,
        }
        .max(1);
        let steps = self.rng.range_usize(1, usize::from(max_steps.min(3))) as u8;
        let step_ms = self.rng.range_u64(280, 410);
        let action = WalkAction::Pace {
            dir: self.dir,
            steps,
            step_ms,
            start_col: self.col_offset,
        };
        (action, Duration::from_millis(u64::from(steps) * step_ms))
    }

    fn pick_next(
        &mut self,
        prev: Option<WalkAction>,
        walk_elapsed: Duration,
    ) -> (WalkAction, Duration) {
        if prev.is_none() {
            return self.pick_pace(false);
        }

        let long_wait = walk_elapsed >= Duration::from_secs(10);
        // 0 = Pace, 1 = Pause, 2 = SipCoffee, 3 = TapFeet, 4 = FlapStretch, 5 = ShakeHead
        let weights: [u32; 6] = match prev {
            Some(WalkAction::Pace { .. }) => {
                if long_wait {
                    [24, 30, 10, 18, 8, 10]
                } else {
                    [32, 38, 12, 0, 8, 10]
                }
            }
            Some(WalkAction::Pause { .. }) => {
                if long_wait {
                    [62, 8, 8, 10, 6, 6]
                } else {
                    [68, 10, 10, 0, 6, 6]
                }
            }
            Some(WalkAction::SipCoffee { .. })
            | Some(WalkAction::TapFeet { .. })
            | Some(WalkAction::FlapStretch { .. })
            | Some(WalkAction::ShakeHead { .. }) => [80, 20, 0, 0, 0, 0],
            None => [100, 0, 0, 0, 0, 0],
        };

        let total: u32 = weights.iter().sum();
        let mut roll = (self.rng.next_u64() % u64::from(total)) as u32;
        let mut kind = 0usize;
        for (idx, &w) in weights.iter().enumerate() {
            if roll < w {
                kind = idx;
                break;
            }
            roll -= w;
        }

        match kind {
            1 => {
                let look = if self.rng.chance(45) {
                    match self.dir {
                        Direction::Right => Direction::Left,
                        Direction::Left => Direction::Right,
                    }
                } else {
                    self.dir
                };
                (
                    WalkAction::Pause {
                        dir: self.dir,
                        look,
                    },
                    Duration::from_millis(self.rng.range_u64(550, 1650)),
                )
            }
            2 => {
                let dur = self.rng.range_u64(1100, 2100);
                let happy_ms = self.rng.range_u64(550, dur.saturating_sub(350).max(600));
                let steam_ms = self.rng.range_u64(460, 700);
                (
                    WalkAction::SipCoffee { happy_ms, steam_ms },
                    Duration::from_millis(dur),
                )
            }
            3 => (
                WalkAction::TapFeet {
                    step_ms: self.rng.range_u64(120, 185),
                },
                Duration::from_millis(self.rng.range_u64(900, 1800)),
            ),
            4 => (
                WalkAction::FlapStretch {
                    step_ms: self.rng.range_u64(110, 175),
                },
                Duration::from_millis(self.rng.range_u64(750, 1350)),
            ),
            5 => (
                WalkAction::ShakeHead {
                    dir: self.dir,
                    step_ms: self.rng.range_u64(80, 110),
                },
                Duration::from_millis(self.rng.range_u64(650, 1100)),
            ),
            _ => self.pick_pace(true),
        }
    }

    /// Advances the randomized thinking/pacing state to `now`.
    pub fn frame_at(&mut self, now: Instant, walk_elapsed: Duration, eye: Eye) -> WalkFrame {
        let need_next = match self.current {
            None => true,
            Some((_, _, ends_at)) => now >= ends_at,
        };
        if need_next {
            let prev = self.current.map(|(a, _, _)| a);
            if let Some(WalkAction::Pace {
                dir,
                steps,
                start_col,
                ..
            }) = prev
            {
                let (next_col, next_dir) = step_walk_pos(start_col, dir, steps);
                self.col_offset = next_col;
                self.dir = next_dir;
            }
            let (action, dur) = self.pick_next(prev, walk_elapsed);
            self.current = Some((action, now, now + dur));
        }

        let (action, started_at, _) = self.current.expect("walk action initialized");
        let action_elapsed = now.saturating_duration_since(started_at);
        let col_offset = match action {
            WalkAction::Pace {
                dir,
                steps,
                step_ms,
                start_col,
            } => {
                let done = (action_elapsed.as_millis() / u128::from(step_ms.max(1)))
                    .min(u128::from(steps.saturating_sub(1))) as u8;
                step_walk_pos(start_col, dir, done).0
            }
            _ => self.col_offset,
        };
        let dots_origin = self.dots_started.unwrap_or(now);
        let dots_elapsed = now.saturating_duration_since(dots_origin).as_millis();
        let dots = ((dots_elapsed / u128::from(self.dots_step_ms.max(1))) % 3 + 1) as u8;

        WalkFrame {
            action,
            action_elapsed,
            col_offset,
            dots,
            eye,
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
    Warning,
    Error,
    Interrupted,
    ModeChange,
    Idle,
}

/// How long without activity before PenPen starts an idle animation (sipping/looking around).
pub const IDLE_FIRST_DELAY: Duration = Duration::from_secs(45);
/// How long without activity before PenPen dozes off with `(zZz)`.
pub const IDLE_SLEEP_DELAY: Duration = Duration::from_secs(120);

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
pub fn speech_pool(trigger: SpeechTrigger) -> &'static [&'static str] {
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
#[expect(
    dead_code,
    reason = "kept as part of the mascot animation/drawing palette"
)]
pub fn thought_scene(canvas_w: usize, text: &str, eye: Eye) -> [SceneRow; 4] {
    thought_scene_at(canvas_w, text, eye, 0)
}

pub fn thought_scene_at(canvas_w: usize, text: &str, eye: Eye, pos_offset: i8) -> [SceneRow; 4] {
    let head_prefix = "*;;, ";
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
        return still_scene_at(canvas_w, eye, pos_offset);
    }

    let row0_w = prefix_w + 2 + shown.chars().count();
    let pad = scene_x(canvas_w, row0_w.max(6), pos_offset);
    let head = head_facing(eye, Direction::Right);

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
    r2.push(("/u  )]".to_string(), MascotPart::Body));

    let mut r3 = Vec::with_capacity(2);
    if pad > 0 {
        r3.push((" ".repeat(pad), MascotPart::Space));
    }
    r3.push((r"\ _/_".to_string(), MascotPart::Body));

    [r0, r1, r2, r3]
}

/// Question 4-line TUI scene: the penguin with its mug and a `(?)` thought bubble beside its head.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "kept as part of the mascot animation/drawing palette"
    )
)]
pub fn asking_scene(canvas_w: usize, eye: Eye) -> [SceneRow; 4] {
    asking_scene_at(canvas_w, eye, 0)
}

/// Question 4-line TUI scene at `pos_offset` columns from center.
pub fn asking_scene_at(canvas_w: usize, eye: Eye, pos_offset: i8) -> [SceneRow; 4] {
    thought_scene_at(canvas_w, "?", eye, pos_offset)
}

/// Wake-up jump scene when PenPen is roused from idle/sleep: a quick startled hop
/// (`airborne = true`, wing raised `/^  )`) followed by a calm landing back to its normal mug pose.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "kept as part of the mascot animation/drawing palette"
    )
)]
pub fn wakeup_scene(canvas_w: usize, elapsed: Duration) -> ([SceneRow; 4], bool) {
    wakeup_scene_at(canvas_w, elapsed, 0)
}

/// Wake-up jump scene at `pos_offset` columns from center.
pub fn wakeup_scene_at(
    canvas_w: usize,
    elapsed: Duration,
    pos_offset: i8,
) -> ([SceneRow; 4], bool) {
    let ms = elapsed.as_millis();
    let airborne = ms < 220;
    if airborne {
        let head_prefix = "*;;, ";
        let show_bang = canvas_w >= head_prefix.chars().count() + 3;
        let row0_w = if show_bang {
            head_prefix.chars().count() + 3
        } else {
            STILL_WIDTH
        };
        let pad = scene_x(canvas_w, row0_w.max(STILL_WIDTH), pos_offset);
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
        r2.push(("/^  )".to_string(), MascotPart::Body));

        let mut r3 = Vec::with_capacity(2);
        if pad > 0 {
            r3.push((" ".repeat(pad), MascotPart::Space));
        }
        r3.push((r"\ _/_".to_string(), MascotPart::Body));

        ([r0, r1, r2, r3], true)
    } else {
        (still_scene_at(canvas_w, Eye::Open, pos_offset), false)
    }
}

/// Victory jump scene when PenPen finishes a turn: happy `( ^ >` face and flapping wings
/// (`/u  )` <-> `/^  )`). Returns the 4-line scene and whether the penguin is currently airborne.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "kept as part of the mascot animation/drawing palette"
    )
)]
pub fn celebrate_scene(canvas_w: usize, elapsed: Duration) -> ([SceneRow; 4], bool) {
    celebrate_scene_with(canvas_w, elapsed, CelebrateStyle::default())
}

/// Randomized victory jump scene using `style` for hop count and wing-flap speed.
pub fn celebrate_scene_with(
    canvas_w: usize,
    elapsed: Duration,
    style: CelebrateStyle,
) -> ([SceneRow; 4], bool) {
    celebrate_scene_with_at(canvas_w, elapsed, style, 0)
}

/// Randomized victory jump scene at `pos_offset` columns from center.
pub fn celebrate_scene_with_at(
    canvas_w: usize,
    elapsed: Duration,
    style: CelebrateStyle,
    pos_offset: i8,
) -> ([SceneRow; 4], bool) {
    let ms = elapsed.as_millis();
    let airborne = if style.hops <= 1 {
        (60..340).contains(&ms)
    } else {
        ms < 180 || (320..520).contains(&ms)
    };
    let flap_ms = u128::from(style.flap_ms.max(70));
    let wing_up = ms < 640 && (ms / flap_ms).is_multiple_of(2);
    let rows = art_scene_at(
        canvas_w,
        flap_art(wing_up, Eye::Happy),
        STILL_WIDTH,
        pos_offset,
    );
    (rows, airborne)
}

/// Non-deterministic loading 4-line TUI scene driven by `WalkSchedule`: paces organically,
/// pauses to think or glance around, sips coffee, or taps its feet annoyed on long waits.
pub fn walking_frame_scene(canvas_w: usize, frame: WalkFrame) -> [SceneRow; 4] {
    let dot_str = ".".repeat(usize::from(frame.dots.clamp(1, 3)));
    let (min_x, max_x, allow_left_bubble) = if canvas_w >= 16 {
        let min_x = 5usize;
        let max_x = (canvas_w.saturating_sub(10)).min(9).max(min_x);
        (min_x, max_x, true)
    } else {
        let min_x = usize::from(canvas_w >= 11);
        let max_x = canvas_w.saturating_sub(10).min(3).max(min_x);
        (min_x, max_x, false)
    };
    let x = (min_x + usize::from(frame.col_offset)).min(max_x);

    let right_thought_scene = |art: [String; 4]| -> [SceneRow; 4] {
        let can_bubble = x + STILL_WIDTH + dot_str.len() + 2 <= canvas_w;
        let mut r0 = Vec::with_capacity(5);
        if x > 0 {
            r0.push((" ".repeat(x), MascotPart::Space));
        }
        r0.push((format!("{:<5}", art[0]), MascotPart::Body));
        if can_bubble {
            r0.push(("(".to_string(), MascotPart::BubbleEdge));
            r0.push((dot_str.clone(), MascotPart::BubbleDots));
            r0.push((")".to_string(), MascotPart::BubbleEdge));
        }

        let mut r1 = Vec::with_capacity(3);
        if x > 0 {
            r1.push((" ".repeat(x), MascotPart::Space));
        }
        r1.push((art[1].clone(), MascotPart::Body));
        if can_bubble {
            r1.push(("°".to_string(), MascotPart::BubbleEdge));
        }

        let mut r2 = Vec::with_capacity(2);
        if x > 0 {
            r2.push((" ".repeat(x), MascotPart::Space));
        }
        r2.push((art[2].clone(), MascotPart::Body));

        let mut r3 = Vec::with_capacity(2);
        if x > 0 {
            r3.push((" ".repeat(x), MascotPart::Space));
        }
        r3.push((art[3].clone(), MascotPart::Body));

        [r0, r1, r2, r3]
    };

    let left_thought_scene = |art: [String; 4]| -> [SceneRow; 4] {
        let bubble_w = dot_str.len() + 2;
        if !allow_left_bubble || x < bubble_w {
            return right_thought_scene(art);
        }
        let bubble_pad = x.saturating_sub(bubble_w);
        let mut r0 = Vec::with_capacity(5);
        if bubble_pad > 0 {
            r0.push((" ".repeat(bubble_pad), MascotPart::Space));
        }
        r0.push(("(".to_string(), MascotPart::BubbleEdge));
        r0.push((dot_str.clone(), MascotPart::BubbleDots));
        r0.push((")".to_string(), MascotPart::BubbleEdge));
        r0.push((art[0].clone(), MascotPart::Body));

        let mut r1 = Vec::with_capacity(3);
        let tail_pad = x.saturating_sub(1);
        if tail_pad > 0 {
            r1.push((" ".repeat(tail_pad), MascotPart::Space));
        }
        r1.push(("°".to_string(), MascotPart::BubbleEdge));
        r1.push((art[1].clone(), MascotPart::Body));

        let mut r2 = Vec::with_capacity(2);
        if x > 0 {
            r2.push((" ".repeat(x), MascotPart::Space));
        }
        r2.push((art[2].clone(), MascotPart::Body));

        let mut r3 = Vec::with_capacity(2);
        if x > 0 {
            r3.push((" ".repeat(x), MascotPart::Space));
        }
        r3.push((art[3].clone(), MascotPart::Body));

        [r0, r1, r2, r3]
    };

    match frame.action {
        WalkAction::Pace { dir, step_ms, .. } => {
            let step = (frame.action_elapsed.as_millis() / u128::from(step_ms.max(120))) as usize;
            let foot = step % 2;
            let facing_right = dir == Direction::Right || !allow_left_bubble;
            if facing_right {
                let base = WALK_RIGHT[foot];
                let art = [
                    base[0].to_string(),
                    head_facing(frame.eye, Direction::Right),
                    base[2].to_string(),
                    base[3].to_string(),
                ];
                right_thought_scene(art)
            } else {
                let base = WALK_LEFT[foot];
                let art = [
                    base[0].to_string(),
                    head_facing(frame.eye, Direction::Left),
                    base[2].to_string(),
                    base[3].to_string(),
                ];
                left_thought_scene(art)
            }
        }
        WalkAction::Pause { dir, look } => {
            let effective_look = if allow_left_bubble {
                look
            } else {
                Direction::Right
            };
            if dir == Direction::Left && allow_left_bubble {
                if effective_look == Direction::Left {
                    let art = [
                        " ,;;*".to_string(),
                        head_facing(frame.eye, Direction::Left),
                        r"(  u\".to_string(),
                        r"_\_ /".to_string(),
                    ];
                    left_thought_scene(art)
                } else {
                    let art = [
                        "*;;, ".to_string(),
                        head_facing(frame.eye, Direction::Right),
                        r"(  u\".to_string(),
                        r"_\_ /".to_string(),
                    ];
                    right_thought_scene(art)
                }
            } else if effective_look == Direction::Left {
                let art = head_turn_art(Direction::Left, frame.eye, false);
                left_thought_scene(art)
            } else {
                let art = [
                    "*;;, ".to_string(),
                    head_facing(frame.eye, Direction::Right),
                    "/u  )".to_string(),
                    r"\ _/_".to_string(),
                ];
                right_thought_scene(art)
            }
        }
        WalkAction::SipCoffee { happy_ms, steam_ms } => {
            let ms = frame.action_elapsed.as_millis();
            let puff = (ms / u128::from(steam_ms.max(200))).is_multiple_of(2);
            let eye = if frame.eye == Eye::PokerFace {
                Eye::PokerFace
            } else if ms < u128::from(happy_ms) {
                Eye::Happy
            } else {
                Eye::Closed
            };
            let can_steam = x + 7 <= canvas_w;
            let mut r0 = Vec::with_capacity(3);
            if x > 0 {
                r0.push((" ".repeat(x), MascotPart::Space));
            }
            r0.push(("*;;, ".to_string(), MascotPart::Body));
            if can_steam {
                r0.push((
                    if puff { " ~" } else { "~ " }.to_string(),
                    MascotPart::BubbleDots,
                ));
            }

            let mut r1 = Vec::with_capacity(3);
            if x > 0 {
                r1.push((" ".repeat(x), MascotPart::Space));
            }
            r1.push((head_facing(eye, Direction::Right), MascotPart::Body));
            if can_steam {
                r1.push((
                    if puff { "~ " } else { " ~" }.to_string(),
                    MascotPart::BubbleEdge,
                ));
            }

            let mut r2 = Vec::with_capacity(2);
            if x > 0 {
                r2.push((" ".repeat(x), MascotPart::Space));
            }
            r2.push(("/u  )]".to_string(), MascotPart::Body));

            let mut r3 = Vec::with_capacity(2);
            if x > 0 {
                r3.push((" ".repeat(x), MascotPart::Space));
            }
            r3.push((r"\ _/_".to_string(), MascotPart::Body));

            [r0, r1, r2, r3]
        }
        WalkAction::TapFeet { step_ms } => {
            let step = (frame.action_elapsed.as_millis() / u128::from(step_ms.max(60))) as usize;
            let eye = if frame.eye == Eye::PokerFace {
                Eye::PokerFace
            } else {
                Eye::Annoyed
            };
            right_thought_scene(tap_feet_art(step, eye, false))
        }
        WalkAction::FlapStretch { step_ms } => {
            let wing_up =
                (frame.action_elapsed.as_millis() / u128::from(step_ms.max(60))).is_multiple_of(2);
            right_thought_scene(flap_art(wing_up, frame.eye))
        }
        WalkAction::ShakeHead { dir, step_ms } => {
            let step = (frame.action_elapsed.as_millis() / u128::from(step_ms.max(60))) as usize;
            let body_dir = if allow_left_bubble {
                dir
            } else {
                Direction::Right
            };
            let eye = if frame.eye == Eye::PokerFace {
                Eye::PokerFace
            } else {
                Eye::Closed
            };
            let art = shake_head_art(step, body_dir, eye, false);
            let (drop_top, drop_head) = shake_droplets(step);
            let can_spray_right =
                x + STILL_WIDTH + drop_top.chars().count().max(drop_head.chars().count())
                    <= canvas_w;

            let mut r0 = Vec::with_capacity(3);
            if x > 0 {
                r0.push((" ".repeat(x), MascotPart::Space));
            }
            r0.push((art[0].clone(), MascotPart::Body));
            if can_spray_right {
                r0.push((drop_top.to_string(), MascotPart::BubbleDots));
            }

            let mut r1 = Vec::with_capacity(3);
            if x > 0 {
                r1.push((" ".repeat(x), MascotPart::Space));
            }
            r1.push((art[1].clone(), MascotPart::Body));
            if can_spray_right {
                r1.push((drop_head.to_string(), MascotPart::BubbleEdge));
            }

            let mut r2 = Vec::with_capacity(2);
            if x > 0 {
                r2.push((" ".repeat(x), MascotPart::Space));
            }
            r2.push((art[2].clone(), MascotPart::Body));

            let mut r3 = Vec::with_capacity(2);
            if x > 0 {
                r3.push((" ".repeat(x), MascotPart::Space));
            }
            r3.push((art[3].clone(), MascotPart::Body));

            [r0, r1, r2, r3]
        }
    }
}

/// Loading 4-line TUI scene: the penguin paces back and forth (turning around at each end)
/// with a `. .. ...` thought bubble beside its head.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "kept as part of the mascot animation/drawing palette"
    )
)]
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
            if p <= span {
                min_x + p
            } else {
                max_x - (p - span)
            }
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
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "kept as part of the mascot animation/drawing palette"
    )
)]
pub fn walking(step: usize, text: &str) -> Vec<String> {
    let frame = WALK[step % 2];
    let side = ["", "", text, ""];
    frame
        .iter()
        .zip(side)
        .map(|(art, text)| beside(art, text))
        .collect()
}

fn beside(art: &str, text: &str) -> String {
    match text.is_empty() {
        true => art.to_string(),
        false => format!("{art:<SIDE$}{text}"),
    }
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
    use super::{
        Direction, Eye, flap_art, head_turn_art, still, still_facing_art, tap_feet_art, walking,
    };
    use std::time::Duration;

    #[test]
    fn it_walks_on_two_frames_and_its_eye_says_how_things_go() {
        let (a, b) = (walking(0, "Generating"), walking(1, "Generating"));
        assert_eq!(a[0], "*;;,");
        assert_eq!(a[3], r"\ n/_");
        assert_eq!(b[3], r"\ _/n");
        assert_eq!(walking(2, ""), walking(0, ""));
        let at = Duration::from_millis;
        assert_eq!(super::waiting(at(0), "Generating"), "( o > Generating");
        assert_eq!(super::waiting(at(2900), "Generating"), "( - > Generating");
        assert_eq!(super::face(at(3100)), "( o >");
        assert!(a[2].starts_with("/u  )") && a[2].ends_with("Generating"));
        assert_eq!(a[2].find('G'), b[2].find('G'));
        let error = still(Eye::KnockedOut, &["", "Refused"]);
        assert_eq!(error[0], "*;;,");
        assert_eq!(error[1], "( x >    Refused");
        assert_eq!(error[2], "/u  )]");
        assert_eq!(still(Eye::Money, &[])[1], "( $ >");
        assert_eq!(still(Eye::PokerFace, &[])[1], "( ⋅ >");
        assert_eq!(still(Eye::Annoyed, &[])[1], "( = >");
        for eye in [
            Eye::Open,
            Eye::Closed,
            Eye::Happy,
            Eye::Surprised,
            Eye::KnockedOut,
            Eye::Money,
            Eye::PokerFace,
            Eye::Annoyed,
        ] {
            assert_eq!(still(eye, &[])[1].chars().count(), 5);
        }
    }

    #[test]
    fn mascot_poses_support_mug_perspective_head_turn_wing_flap_and_trepigner() {
        assert_eq!(
            still_facing_art(Eye::Open, Direction::Right),
            ["*;;,", "( o >", "/u  )]", r"\ _/_"]
        );
        assert_eq!(
            still_facing_art(Eye::Open, Direction::Left),
            ["  ,;;*", " < o )", r"[]c  \", r" _\_ /"]
        );
        assert_eq!(
            head_turn_art(Direction::Left, Eye::Open, true),
            [" ,;;*", "< o )", "/u  )]", r"\ _/_"]
        );
        assert_eq!(
            head_turn_art(Direction::Right, Eye::Open, false),
            ["*;;,", "( o >", "/u  )", r"\ _/_"]
        );
        assert_eq!(
            flap_art(false, Eye::Open),
            ["*;;,", "( o >", "/u  )", r"\ _/_"]
        );
        assert_eq!(
            flap_art(true, Eye::Open),
            ["*;;,", "( o >", "/^  )", r"\ _/_"]
        );
        assert_eq!(
            tap_feet_art(0, Eye::Annoyed, true),
            ["*;;,", "( = >", "/u  )]", r"\ n/_"]
        );
        assert_eq!(
            tap_feet_art(1, Eye::Annoyed, true),
            ["*;;,", "( = >", "/u  )]", r"\ _/n"]
        );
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
        assert!(
            blink_times.len() >= 6,
            "expected several blinks, got {blink_times:?}"
        );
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
    fn walk_schedule_is_non_deterministic_and_fits_canvas() {
        use super::{WalkAction, WalkSchedule};
        use std::time::Instant;

        let tag = |a: WalkAction| match a {
            WalkAction::Pace {
                dir: Direction::Right,
                ..
            } => "pace_r",
            WalkAction::Pace {
                dir: Direction::Left,
                ..
            } => "pace_l",
            WalkAction::Pause { .. } => "pause",
            WalkAction::SipCoffee { .. } => "sip",
            WalkAction::TapFeet { .. } => "tap",
            WalkAction::FlapStretch { .. } => "flap",
            WalkAction::ShakeHead { .. } => "shake",
        };

        let trace = |seed: u64| -> Vec<&'static str> {
            let start = Instant::now();
            let mut sched = WalkSchedule::from_seed(seed, start);
            let mut seq = Vec::new();
            for step in 0..160 {
                let elapsed = Duration::from_millis(step * 180);
                let now = start + elapsed;
                let frame = sched.frame_at(now, elapsed, Eye::Open);
                if seq.is_empty() || frame.action_elapsed == Duration::ZERO {
                    seq.push(tag(frame.action));
                }
                for canvas_w in [12usize, 18usize] {
                    let rows = super::walking_frame_scene(canvas_w, frame);
                    for row in rows {
                        let line: String = row.into_iter().map(|(s, _)| s).collect();
                        assert!(
                            line.chars().count() <= canvas_w,
                            "walk row {line:?} exceeded canvas {canvas_w}"
                        );
                    }
                }
            }
            seq
        };

        let seq_a = trace(17);
        let seq_b = trace(83);
        assert_ne!(
            seq_a, seq_b,
            "different seeds must produce different walk sequences"
        );
        let distinct: std::collections::HashSet<&str> = seq_a.iter().copied().collect();
        assert!(
            distinct.len() >= 3,
            "expected varied walk behaviors: {seq_a:?}"
        );

        // PokerFace mood propagates cleanly into WalkFrame rendering.
        let start = Instant::now();
        let mut sched = WalkSchedule::from_seed(5, start);
        let frame = sched.frame_at(start, Duration::ZERO, Eye::PokerFace);
        let rendered: Vec<String> = super::walking_frame_scene(18, frame)
            .into_iter()
            .map(|r| r.into_iter().map(|(s, _)| s).collect())
            .collect();
        assert!(
            rendered[1].contains("( ⋅ >") || rendered[1].contains("< ⋅ )"),
            "expected pokerface during thinking: {rendered:?}"
        );
    }

    #[test]
    fn celebrate_scene_jumps_with_happy_face_and_flaps_wings() {
        let (hop_up, airborne_hop) = super::celebrate_scene(18, Duration::from_millis(50));
        let (hop_down, _) = super::celebrate_scene(18, Duration::from_millis(140));
        let (land, airborne_land) = super::celebrate_scene(18, Duration::from_millis(660));
        assert!(airborne_hop);
        assert!(!airborne_land);
        let text_up: Vec<String> = hop_up
            .iter()
            .map(|r| r.iter().map(|(s, _)| s.as_str()).collect())
            .collect();
        let text_down: Vec<String> = hop_down
            .iter()
            .map(|r| r.iter().map(|(s, _)| s.as_str()).collect())
            .collect();
        assert!(text_up[1].contains("( ^ >"), "{text_up:?}");
        assert!(text_up[2].contains("/^  )"), "{text_up:?}");
        assert!(text_down[2].contains("/u  )"), "{text_down:?}");
        assert_eq!(land.len(), 4);
    }

    #[test]
    fn speech_probability_and_comic_bubble_stream_across_all_triggers() {
        use super::{
            SpeechBubble, SpeechTrigger, comic_bubble_lines, maybe_pick_speech_seed, speech_pool,
        };
        use std::time::Instant;

        for trigger in [
            SpeechTrigger::Startup,
            SpeechTrigger::Thinking,
            SpeechTrigger::Asking,
            SpeechTrigger::Celebrate,
            SpeechTrigger::Warning,
            SpeechTrigger::Error,
            SpeechTrigger::Interrupted,
            SpeechTrigger::ModeChange,
            SpeechTrigger::Idle,
        ] {
            assert!(!speech_pool(trigger).is_empty(), "{trigger:?}");
            // 0% never speaks, 100% always speaks.
            assert!(maybe_pick_speech_seed(trigger, 0, 0).is_none());
            assert!(maybe_pick_speech_seed(trigger, 100, 99).is_some());
            // 5 speaks for seeds with seed % 100 < 5 and stays silent otherwise.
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
        assert_eq!(
            w_start, w_full,
            "box width must stay steady while streaming"
        );
        assert_eq!(rows_start.len(), rows_full.len());
        assert!(rows_full[0].starts_with('┌') && rows_full[0].ends_with('┐'));
        assert!(
            rows_full.len() >= 5,
            "expected multiline wrapped box: {rows_full:?}"
        );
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
            assert!(rendered[0].contains("*;;, (?)"), "{rendered:?}");
            assert!(rendered[1].contains("( o >°"), "{rendered:?}");
            assert!(rendered[2].contains("/u  )]"), "{rendered:?}");
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn idle_scene_sips_coffee_looks_around_flaps_taps_and_sleeps() {
        use super::{IdleAction, IdleFrame};

        let collect = |rows: [super::SceneRow; 4]| -> Vec<String> {
            rows.iter()
                .map(|r| r.iter().map(|(s, _)| s.as_str()).collect())
                .collect()
        };

        let sip_text = collect(super::idle_scene(
            18,
            IdleFrame {
                action: IdleAction::SipCoffee {
                    happy_ms: 1500,
                    steam_ms: 600,
                    start_closed: false,
                },
                action_elapsed: Duration::from_millis(500),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
        ));
        assert!(
            sip_text[0].contains('~'),
            "expected coffee steam: {sip_text:?}"
        );
        assert!(sip_text[2].contains("/u  )]"), "{sip_text:?}");

        // Turns head left without moving body.
        let head_turn = collect(super::idle_scene(
            18,
            IdleFrame {
                action: IdleAction::HeadTurnLeft,
                action_elapsed: Duration::from_millis(200),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
        ));
        assert!(head_turn[0].contains(",;;*"), "{head_turn:?}");
        assert!(head_turn[1].contains("< o )"), "{head_turn:?}");
        assert!(
            head_turn[2].contains("/u  )]"),
            "body must stay right: {head_turn:?}"
        );
        assert!(
            head_turn[3].contains(r"\ _/_"),
            "feet must stay right: {head_turn:?}"
        );

        // Turns whole body left, holding mug in left wing (`[]c  \`).
        let body_left = collect(super::idle_scene(
            18,
            IdleFrame {
                action: IdleAction::BodyTurnLeft {
                    glance_right_at_ms: None,
                },
                action_elapsed: Duration::from_millis(200),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
        ));
        assert!(body_left[0].contains("  ,;;*"), "{body_left:?}");
        assert!(body_left[1].contains(" < o )"), "{body_left:?}");
        assert!(body_left[2].contains(r"[]c  \"), "{body_left:?}");
        assert!(body_left[3].contains(r" _\_ /"), "{body_left:?}");

        // When body faces left (`[]c  \`) and head glances right (` ( o >`),
        // the beanie `*;;,` aligns directly above `( o ` (1 leading space each).
        let body_left_glance_right = collect(super::idle_scene(
            20,
            IdleFrame {
                action: IdleAction::BodyTurnLeft {
                    glance_right_at_ms: Some(900),
                },
                action_elapsed: Duration::from_millis(1000),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
        ));
        assert_eq!(
            body_left_glance_right[0].find("*;;,"),
            body_left_glance_right[1].find("( o >"),
            "beanie must align directly over `( o >`: {body_left_glance_right:?}"
        );
        assert!(
            body_left_glance_right[2].contains(r"[]c  \"),
            "{body_left_glance_right:?}"
        );
        assert!(
            body_left_glance_right[3].contains(r" _\_ /"),
            "{body_left_glance_right:?}"
        );

        // Flaps wings (`/^  )` <-> `/u  )`).
        let flap_up = collect(super::idle_scene(
            18,
            IdleFrame {
                action: IdleAction::FlapWings {
                    eye: Eye::Happy,
                    step_ms: 140,
                    burst_ms: 700,
                    pause_ms: 350,
                },
                action_elapsed: Duration::from_millis(20),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
        ));
        let flap_down = collect(super::idle_scene(
            18,
            IdleFrame {
                action: IdleAction::FlapWings {
                    eye: Eye::Happy,
                    step_ms: 140,
                    burst_ms: 700,
                    pause_ms: 350,
                },
                action_elapsed: Duration::from_millis(160),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
        ));
        assert!(flap_up[2].contains("/^  )"), "{flap_up:?}");
        assert!(flap_down[2].contains("/u  )"), "{flap_down:?}");

        // Trépigne looking annoyed (`( = >`), never PokerFace.
        let tap_a = collect(super::idle_scene(
            18,
            IdleFrame {
                action: IdleAction::TapFeet {
                    eye: Eye::Annoyed,
                    with_mug: true,
                    step_ms: 140,
                    burst_ms: 700,
                    pause_ms: 300,
                },
                action_elapsed: Duration::from_millis(20),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
        ));
        let tap_b = collect(super::idle_scene(
            18,
            IdleFrame {
                action: IdleAction::TapFeet {
                    eye: Eye::Annoyed,
                    with_mug: true,
                    step_ms: 140,
                    burst_ms: 700,
                    pause_ms: 300,
                },
                action_elapsed: Duration::from_millis(160),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
        ));
        assert!(tap_a[1].contains("( = >"), "{tap_a:?}");
        assert!(tap_a[2].contains("/u  )]"), "{tap_a:?}");
        assert!(tap_a[3].contains(r"\ n/_"), "{tap_a:?}");
        assert!(tap_b[3].contains(r"\ _/n"), "{tap_b:?}");

        // Sleeps with pompon dropped forward and unparenthesized zZz.
        let sleep_text = collect(super::idle_scene(
            18,
            IdleFrame {
                action: IdleAction::Sleep,
                action_elapsed: Duration::from_millis(1600),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
        ));
        assert!(
            sleep_text[0].contains(" ,;;* zZz"),
            "expected sleep zZz: {sleep_text:?}"
        );
        assert!(!sleep_text[0].contains("(zZz)"), "{sleep_text:?}");
        assert!(sleep_text[1].contains("( - >°"), "{sleep_text:?}");
        assert!(sleep_text[2].contains("/u  )"), "{sleep_text:?}");
        assert!(sleep_text[3].contains(r"\ _/_"), "{sleep_text:?}");

        // Every idle frame stays within narrow and normal canvases.
        let samples = [
            IdleFrame {
                action: IdleAction::Rest,
                action_elapsed: Duration::from_millis(300),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
            IdleFrame {
                action: IdleAction::SipCoffee {
                    happy_ms: 1500,
                    steam_ms: 600,
                    start_closed: false,
                },
                action_elapsed: Duration::from_millis(500),
                blink_eye: Eye::Open,
                pos_offset: 1,
            },
            IdleFrame {
                action: IdleAction::HeadTurnLeft,
                action_elapsed: Duration::from_millis(500),
                blink_eye: Eye::Open,
                pos_offset: -1,
            },
            IdleFrame {
                action: IdleAction::BodyTurnLeft {
                    glance_right_at_ms: Some(900),
                },
                action_elapsed: Duration::from_millis(1000),
                blink_eye: Eye::Open,
                pos_offset: 2,
            },
            IdleFrame {
                action: IdleAction::FlapWings {
                    eye: Eye::Happy,
                    step_ms: 140,
                    burst_ms: 700,
                    pause_ms: 350,
                },
                action_elapsed: Duration::from_millis(100),
                blink_eye: Eye::Open,
                pos_offset: -2,
            },
            IdleFrame {
                action: IdleAction::TapFeet {
                    eye: Eye::Annoyed,
                    with_mug: true,
                    step_ms: 140,
                    burst_ms: 700,
                    pause_ms: 300,
                },
                action_elapsed: Duration::from_millis(100),
                blink_eye: Eye::Open,
                pos_offset: 2,
            },
            IdleFrame {
                action: IdleAction::Pace {
                    dir: Direction::Left,
                    step_ms: 340,
                    start_offset: 1,
                    steps: 2,
                },
                action_elapsed: Duration::from_millis(360),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
            IdleFrame {
                action: IdleAction::ShakeHead {
                    step_ms: 95,
                    with_mug: true,
                },
                action_elapsed: Duration::from_millis(120),
                blink_eye: Eye::Open,
                pos_offset: 2,
            },
            IdleFrame {
                action: IdleAction::Sleep,
                action_elapsed: Duration::from_millis(1600),
                blink_eye: Eye::Open,
                pos_offset: 2,
            },
        ];
        for canvas_w in [12usize, 18usize] {
            for frame in samples {
                let rows = super::idle_scene(canvas_w, frame);
                for line in collect(rows) {
                    assert!(
                        line.chars().count() <= canvas_w,
                        "idle row {line:?} exceeded canvas {canvas_w} for {frame:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn idle_schedule_is_non_deterministic_varied_and_transitions_to_sleep() {
        use super::{IdleAction, IdleSchedule};
        use std::time::Instant;

        let tag = |a: IdleAction| match a {
            IdleAction::Rest => "rest",
            IdleAction::SipCoffee { .. } => "sip",
            IdleAction::HeadTurnLeft => "head_left",
            IdleAction::BodyTurnLeft { .. } => "body_left",
            IdleAction::FlapWings { .. } => "flap",
            IdleAction::ShakeHead { .. } => "shake",
            IdleAction::TapFeet { .. } => "tap",
            IdleAction::Pace { .. } => "pace",
            IdleAction::Sleep => "sleep",
        };

        let trace_seed = |seed: u64| -> (Vec<&'static str>, Vec<u128>, bool) {
            let start = Instant::now();
            let mut sched = IdleSchedule::from_seed(seed);
            let mut seq = Vec::new();
            let mut durations = Vec::new();
            let mut prev_elapsed = 0u128;
            let mut all_taps_annoyed = true;
            for step in 0..360 {
                let idle_elapsed = super::IDLE_FIRST_DELAY + Duration::from_millis(step * 200);
                let now = start + idle_elapsed;
                let frame = sched.frame_at(now, idle_elapsed, Eye::Open);
                if let IdleAction::TapFeet { eye, .. } = frame.action
                    && eye != Eye::Annoyed
                {
                    all_taps_annoyed = false;
                }
                let cur_ms = frame.action_elapsed.as_millis();
                if seq.is_empty() || cur_ms == 0 {
                    if !seq.is_empty() {
                        durations.push(prev_elapsed);
                    }
                    seq.push(tag(frame.action));
                }
                prev_elapsed = cur_ms;
            }
            (seq, durations, all_taps_annoyed)
        };

        let (seq_a, durs_a, taps_ok_a) = trace_seed(11);
        let (seq_b, _, taps_ok_b) = trace_seed(97);
        assert!(
            taps_ok_a && taps_ok_b,
            "TapFeet must always look annoyed ( = >"
        );
        assert_ne!(
            seq_a, seq_b,
            "different seeds must yield different idle sequences"
        );

        // Visits diverse idle behaviors rather than repeating a short fixed cycle.
        let distinct: std::collections::HashSet<&str> = seq_a.iter().copied().collect();
        assert!(
            distinct.len() >= 4,
            "expected varied idle behaviors, got {seq_a:?}"
        );

        // Action durations vary rather than repeating identical intervals.
        let min_d = *durs_a.iter().min().unwrap();
        let max_d = *durs_a.iter().max().unwrap();
        assert!(
            max_d > min_d + 600,
            "expected varied action durations, got {durs_a:?}"
        );

        // No identical 3-action sub-sequence repeats back-to-back.
        let has_immediate_cycle = seq_a.windows(6).any(|w| w[0..3] == w[3..6]);
        assert!(
            !has_immediate_cycle,
            "idle sequence should not repeat a fixed 3-step loop: {seq_a:?}"
        );

        // Enters Sleep once IDLE_SLEEP_DELAY is reached and resets cleanly on activity.
        let start = Instant::now();
        let mut sched = IdleSchedule::from_seed(7);
        let sleep_frame = sched.frame_at(
            start + super::IDLE_SLEEP_DELAY + Duration::from_secs(1),
            super::IDLE_SLEEP_DELAY + Duration::from_secs(1),
            Eye::Open,
        );
        assert_eq!(sleep_frame.action, IdleAction::Sleep);
        sched.reset();
        let awake_frame = sched.frame_at(
            start + super::IDLE_FIRST_DELAY,
            super::IDLE_FIRST_DELAY,
            Eye::Open,
        );
        assert_ne!(awake_frame.action, IdleAction::Sleep);
    }

    #[test]
    fn idle_and_walk_preserve_horizontal_position_without_teleporting() {
        use super::{IdleAction, IdleSchedule, WalkSchedule};
        use std::time::Instant;

        let head_col = |rows: &[super::SceneRow; 4]| -> usize {
            let line: String = rows[1].iter().map(|(s, _)| s.as_str()).collect();
            line.chars()
                .position(|c| c == '(' || c == '<')
                .expect("expected head in row 1")
        };

        // IdleSchedule: PenPen never teleports when starting, stopping, or finishing Pace.
        for seed in [3u64, 17, 42, 99] {
            let start = Instant::now();
            let mut sched = IdleSchedule::from_seed(seed);
            let mut prev_col: Option<usize> = None;
            let mut saw_pace = false;
            let mut moved = false;
            for step in 0..400 {
                let idle_elapsed = super::IDLE_FIRST_DELAY + Duration::from_millis(step * 150);
                let now = start + idle_elapsed;
                let frame = sched.frame_at(now, idle_elapsed, Eye::Open);
                if matches!(frame.action, IdleAction::Pace { .. }) {
                    saw_pace = true;
                }
                let col = head_col(&super::idle_scene(20, frame));
                if let Some(pcol) = prev_col {
                    if col != pcol {
                        moved = true;
                    }
                    assert!(
                        col.abs_diff(pcol) <= 1,
                        "idle head teleported from col {pcol} to {col} on seed {seed} step {step} ({:?})",
                        frame.action
                    );
                }
                prev_col = Some(col);
            }
            assert!(saw_pace && moved, "expected idle pacing on seed {seed}");
        }

        // WalkSchedule: starts right at the passed offset and moves at most 1 col per frame.
        for start_offset in -2i8..=2 {
            let start = Instant::now();
            let mut sched = WalkSchedule::from_seed(29, start);
            sched.reset_at(start, start_offset);
            let first = sched.frame_at(start, Duration::ZERO, Eye::Open);
            assert_eq!(first.pos_offset(), start_offset);
            let mut prev_col = head_col(&super::walking_frame_scene(20, first));
            for step in 1..200 {
                let elapsed = Duration::from_millis(step * 140);
                let frame = sched.frame_at(start + elapsed, elapsed, Eye::Open);
                let col = head_col(&super::walking_frame_scene(20, frame));
                assert!(
                    col.abs_diff(prev_col) <= 1,
                    "walk head teleported from col {prev_col} to {col} (start_offset={start_offset}, step={step})"
                );
                prev_col = col;
            }
        }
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
        assert!(hop_text[0].contains("*;;, (!)"), "{hop_text:?}");
        assert!(hop_text[1].contains("( @ >°"), "{hop_text:?}");
        assert!(hop_text[2].contains("/^  )"), "{hop_text:?}");
        assert!(land_text[1].contains("( o >"), "{land_text:?}");
        assert!(land_text[2].contains("/u  )]"), "{land_text:?}");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn torso_and_feet_always_face_the_same_direction_and_shake_head_sprays_droplets() {
        use super::{
            IdleAction, IdleFrame, WalkAction, WalkFrame, idle_scene, walking_frame_scene,
        };

        let render = |rows: [super::SceneRow; 4]| -> Vec<String> {
            rows.iter()
                .map(|r| r.iter().map(|(s, _)| s.as_str()).collect())
                .collect()
        };
        let assert_body_feet_aligned = |lines: &[String], context: &str| {
            let torso = lines[2].trim();
            let feet = lines[3].trim();
            let torso_right = torso.starts_with("/u") || torso.starts_with("/^");
            let torso_left = torso.starts_with("(  u") || torso.starts_with("[]c");
            assert!(
                torso_right ^ torso_left,
                "ambiguous torso `{torso}` in {context}: {lines:?}"
            );
            if torso_right {
                assert!(
                    feet.starts_with('\\'),
                    "torso faces right `{torso}` but feet do not `{feet}` in {context}: {lines:?}"
                );
            } else {
                assert!(
                    feet.ends_with('/'),
                    "torso faces left `{torso}` but feet do not `{feet}` in {context}: {lines:?}"
                );
            }
        };

        // Check left-facing WalkAction::Pause both looking left and glancing right.
        for look in [Direction::Left, Direction::Right] {
            let lines = render(walking_frame_scene(
                20,
                WalkFrame {
                    action: WalkAction::Pause {
                        dir: Direction::Left,
                        look,
                    },
                    action_elapsed: Duration::from_millis(200),
                    col_offset: 2,
                    dots: 2,
                    eye: Eye::Open,
                },
            ));
            assert_body_feet_aligned(&lines, &format!("WalkAction::Pause look={look:?}"));
            if look == Direction::Right {
                assert!(
                    lines[1].contains("( o >"),
                    "head should glance right: {lines:?}"
                );
            }
        }

        // Check ShakeHead alternates head left/right with droplets while keeping body/feet steady.
        let shake_0 = render(idle_scene(
            20,
            IdleFrame {
                action: IdleAction::ShakeHead {
                    step_ms: 95,
                    with_mug: true,
                },
                action_elapsed: Duration::from_millis(10),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
        ));
        let shake_1 = render(idle_scene(
            20,
            IdleFrame {
                action: IdleAction::ShakeHead {
                    step_ms: 95,
                    with_mug: true,
                },
                action_elapsed: Duration::from_millis(110),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
        ));
        assert!(shake_0[1].contains("< - )"), "{shake_0:?}");
        assert!(shake_1[1].contains("( - >"), "{shake_1:?}");
        assert!(
            shake_0[0].contains('·') || shake_0[1].contains('·'),
            "expected water droplets during shake: {shake_0:?}"
        );
        assert_body_feet_aligned(&shake_0, "IdleAction::ShakeHead step 0");
        assert_body_feet_aligned(&shake_1, "IdleAction::ShakeHead step 1");

        // Check left-facing WalkAction::ShakeHead keeps torso and feet facing left.
        for ms in [10, 110] {
            let lines = render(walking_frame_scene(
                20,
                WalkFrame {
                    action: WalkAction::ShakeHead {
                        dir: Direction::Left,
                        step_ms: 95,
                    },
                    action_elapsed: Duration::from_millis(ms),
                    col_offset: 2,
                    dots: 1,
                    eye: Eye::Open,
                },
            ));
            assert_body_feet_aligned(&lines, "WalkAction::ShakeHead left");
        }

        // Check all IdleAction variants stay aligned.
        for frame in [
            IdleFrame {
                action: IdleAction::Rest,
                action_elapsed: Duration::from_millis(100),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
            IdleFrame {
                action: IdleAction::HeadTurnLeft,
                action_elapsed: Duration::from_millis(100),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
            IdleFrame {
                action: IdleAction::BodyTurnLeft {
                    glance_right_at_ms: Some(900),
                },
                action_elapsed: Duration::from_millis(1000),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
            IdleFrame {
                action: IdleAction::Pace {
                    dir: Direction::Left,
                    step_ms: 340,
                    start_offset: 1,
                    steps: 2,
                },
                action_elapsed: Duration::from_millis(200),
                blink_eye: Eye::Open,
                pos_offset: 0,
            },
        ] {
            assert_body_feet_aligned(&render(idle_scene(20, frame)), &format!("{frame:?}"));
        }
    }
}
