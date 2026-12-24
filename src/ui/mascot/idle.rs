use super::core::{Direction, Eye, Rng};

use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

/// How long without activity before PenPen starts an idle animation (sipping/looking around).
pub const IDLE_FIRST_DELAY: Duration = Duration::from_secs(45);
/// How long without activity before PenPen dozes off with `(zZz)`.
pub const IDLE_SLEEP_DELAY: Duration = Duration::from_secs(120);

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

    fn idle_weights(prev: Option<IdleAction>, late_idle: bool) -> [u32; 8] {
        // Weighted action table:
        // 0 = SipCoffee, 1 = HeadTurnLeft, 2 = BodyTurnLeft, 3 = FlapWings,
        // 4 = TapFeet, 5 = Rest, 6 = Pace, 7 = ShakeHead
        match prev {
            None => [24, 20, 8, 10, 8, 14, 8, 8],
            Some(IdleAction::Rest) if late_idle => [16, 14, 10, 10, 20, 10, 10, 10],
            Some(IdleAction::Rest) => [24, 18, 12, 12, 10, 6, 10, 8],
            Some(IdleAction::HeadTurnLeft) => [15, 0, 26, 10, 10, 20, 10, 9],
            Some(IdleAction::BodyTurnLeft { .. }) => [18, 12, 0, 12, 10, 30, 10, 8],
            Some(IdleAction::SipCoffee { .. }) if late_idle => [6, 16, 10, 12, 18, 20, 10, 8],
            Some(IdleAction::SipCoffee { .. }) => [6, 20, 10, 12, 10, 24, 10, 8],
            Some(IdleAction::FlapWings { .. }) => [20, 16, 10, 0, 10, 24, 10, 10],
            Some(IdleAction::ShakeHead { .. }) => [20, 14, 10, 14, 10, 22, 10, 0],
            Some(IdleAction::TapFeet { .. }) => [16, 16, 10, 12, 0, 24, 12, 10],
            Some(IdleAction::Pace { .. }) => [20, 16, 10, 12, 12, 20, 0, 10],
            Some(IdleAction::Sleep) => [0, 0, 0, 0, 0, 100, 0, 0],
        }
    }

    fn build_pace_action(&mut self) -> (IdleAction, Duration) {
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

    fn pick_next(
        &mut self,
        prev: Option<IdleAction>,
        idle_elapsed: Duration,
    ) -> (IdleAction, Duration) {
        // As idle drags on toward sleep, PenPen gets a bit more restless (taps feet) or drowsy (longer rests).
        let late_idle = idle_elapsed >= IDLE_FIRST_DELAY + Duration::from_secs(35);
        let weights = Self::idle_weights(prev, late_idle);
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
                let (step_ms, burst_ms, pause_ms) = (
                    self.rng.range_u64(110, 185),
                    self.rng.range_u64(450, 1050),
                    self.rng.range_u64(260, 680),
                );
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
                let (step_ms, burst_ms, pause_ms) = (
                    self.rng.range_u64(115, 200),
                    self.rng.range_u64(520, 1200),
                    self.rng.range_u64(240, 620),
                );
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
            6 => self.build_pace_action(),
            7 => (
                IdleAction::ShakeHead {
                    step_ms: self.rng.range_u64(80, 115),
                    with_mug: self.rng.chance(65),
                },
                Duration::from_millis(self.rng.range_u64(700, 1250)),
            ),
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
