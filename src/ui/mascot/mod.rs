//! PenPen's penguin. It walks while a model works, at the pace of an old game, and its eye
//! shows how things go: happy when work is done, surprised when you are asked something,
//! knocked out on an error. Only in a terminal, and `tui.mascot = false` turns it off.

mod art;
mod core;
mod draw;
mod idle;
mod idle_scene;
mod scenes;
mod speech;
#[cfg(test)]
mod tests;
mod walk;
mod walk_scene;

pub use self::art::{scene_x, still_scene_at};
#[cfg(test)]
pub use self::core::SceneRow;
pub use self::core::{
    BlinkSchedule, CELEBRATE_DURATION, Eye, HEIGHT, MascotPart, STEP, STILL_WIDTH, WAKEUP_DURATION,
    face, head, is_shown, mood, set_mascot, set_mood,
};
pub use self::draw::waiting;
pub(super) use self::draw::{draw_hello, draw_mood};
#[cfg(test)]
pub use self::idle::IDLE_SLEEP_DELAY;
pub use self::idle::{IDLE_FIRST_DELAY, IdleAction, IdleFrame, IdleSchedule};
pub use self::idle_scene::idle_scene;
pub use self::scenes::{asking_scene_at, celebrate_scene_with_at, wakeup_scene_at};
pub use self::speech::{
    SpeechBubble, SpeechTrigger, comic_bubble_lines, maybe_pick_speech, random_idle_quip_delay,
};
pub use self::walk::{CelebrateStyle, WalkFrame, WalkSchedule};
pub use self::walk_scene::walking_frame_scene;
