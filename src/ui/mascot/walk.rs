use super::core::{Direction, Eye, Rng};

use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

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
