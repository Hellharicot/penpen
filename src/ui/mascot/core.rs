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
pub(super) fn head_facing(eye: Eye, dir: Direction) -> String {
    match dir {
        Direction::Right => format!("( {} >", eye.char()),
        Direction::Left => format!("< {} )", eye.char()),
    }
}

/// How often it blinks, and for how long its eye stays closed.
const BLINK_EVERY: Duration = Duration::from_millis(3000);
const BLINK_FOR: Duration = Duration::from_millis(250);

/// Eye state for a periodic blink cycle (closes briefly every `BLINK_EVERY`).
pub(super) fn blink_eye(elapsed: Duration, base: Eye) -> Eye {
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
pub(super) struct Rng {
    state: u64,
}

impl Rng {
    pub(super) fn from_entropy(nonce: &AtomicU64, salt: u64) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x5A17_C0DE);
        let pid = u64::from(std::process::id());
        let n = nonce.fetch_add(1, Ordering::Relaxed);
        let seed = nanos ^ pid.rotate_left(23) ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ salt;
        Self::from_seed(seed)
    }

    pub(super) fn from_seed(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        Self {
            state: if z == 0 { 0xD1B5_4A32_D192_ED03 } else { z },
        }
    }

    pub(super) fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    pub(super) fn range_u64(&mut self, min: u64, max: u64) -> u64 {
        if max <= min {
            return min;
        }
        min + (self.next_u64() % (max - min + 1))
    }

    pub(super) fn range_usize(&mut self, min: usize, max: usize) -> usize {
        if max <= min {
            return min;
        }
        min + (self.next_u64() as usize % (max - min + 1))
    }

    pub(super) fn chance(&mut self, pct: u8) -> bool {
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
                let open_ms = self.next_open_ms();
                self.next_change = now + Duration::from_millis(open_ms);
            }
        }
        if self.closed { Eye::Closed } else { Eye::Open }
    }

    fn next_open_ms(&mut self) -> u64 {
        if self.can_double_blink && self.rng.chance(28) {
            self.can_double_blink = false;
            return self.rng.range_u64(130, 230);
        }
        self.can_double_blink = true;
        let pace = self.rng.next_u64() % 100;
        if pace < 28 {
            self.rng.range_u64(650, 1750)
        } else if pace < 68 {
            self.rng.range_u64(2000, 4100)
        } else {
            self.rng.range_u64(4400, 7400)
        }
    }
}
