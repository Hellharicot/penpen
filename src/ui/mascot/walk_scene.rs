use super::art::{
    WALK_LEFT, WALK_RIGHT, flap_art, head_turn_art, padded_scene, padded_scene_with_top_suffixes,
    shake_droplets, shake_head_art, tap_feet_art,
};
use super::core::{
    BUBBLE_STEP, Direction, Eye, MascotPart, PACE_STEP, STILL_WIDTH, SceneRow, head_facing,
};
use super::walk::{WalkAction, WalkFrame};

use std::time::Duration;

/// Non-deterministic loading 4-line TUI scene driven by `WalkSchedule`: paces organically,
/// pauses to think or glance around, sips coffee, or taps its feet annoyed on long waits.
fn right_thought_scene(
    x: usize,
    canvas_w: usize,
    dot_str: &str,
    art: [String; 4],
) -> [SceneRow; 4] {
    let can_bubble = x + STILL_WIDTH + dot_str.len() + 2 <= canvas_w;
    let first = format!("{:<5}", art[0]);
    let mut rows = padded_scene(x, [first, art[1].clone(), art[2].clone(), art[3].clone()]);
    if can_bubble {
        rows[0].push(("(".to_string(), MascotPart::BubbleEdge));
        rows[0].push((dot_str.to_string(), MascotPart::BubbleDots));
        rows[0].push((")".to_string(), MascotPart::BubbleEdge));
        rows[1].push(("°".to_string(), MascotPart::BubbleEdge));
    }
    rows
}

fn left_thought_scene(
    x: usize,
    canvas_w: usize,
    allow_left_bubble: bool,
    dot_str: &str,
    art: [String; 4],
) -> [SceneRow; 4] {
    let bubble_w = dot_str.len() + 2;
    if !allow_left_bubble || x < bubble_w {
        return right_thought_scene(x, canvas_w, dot_str, art);
    }
    let bubble_pad = x.saturating_sub(bubble_w);
    let mut r0 = Vec::with_capacity(5);
    if bubble_pad > 0 {
        r0.push((" ".repeat(bubble_pad), MascotPart::Space));
    }
    r0.push(("(".to_string(), MascotPart::BubbleEdge));
    r0.push((dot_str.to_string(), MascotPart::BubbleDots));
    r0.push((")".to_string(), MascotPart::BubbleEdge));
    r0.push((art[0].clone(), MascotPart::Body));

    let mut r1 = Vec::with_capacity(3);
    let tail_pad = x.saturating_sub(1);
    if tail_pad > 0 {
        r1.push((" ".repeat(tail_pad), MascotPart::Space));
    }
    r1.push(("°".to_string(), MascotPart::BubbleEdge));
    r1.push((art[1].clone(), MascotPart::Body));

    let mut rows = padded_scene(
        x,
        [String::new(), String::new(), art[2].clone(), art[3].clone()],
    );
    rows[0] = r0;
    rows[1] = r1;
    rows
}

fn walking_pause_art(
    dir: Direction,
    look: Direction,
    eye: Eye,
    allow_left_bubble: bool,
) -> (bool, [String; 4]) {
    let effective_look = if allow_left_bubble {
        look
    } else {
        Direction::Right
    };
    if dir == Direction::Left && allow_left_bubble {
        if effective_look == Direction::Left {
            (
                false,
                [
                    " ,;;*".to_string(),
                    head_facing(eye, Direction::Left),
                    r"(  u\".to_string(),
                    r"_\_ /".to_string(),
                ],
            )
        } else {
            (
                true,
                [
                    "*;;, ".to_string(),
                    head_facing(eye, Direction::Right),
                    r"(  u\".to_string(),
                    r"_\_ /".to_string(),
                ],
            )
        }
    } else if effective_look == Direction::Left {
        (false, head_turn_art(Direction::Left, eye, false))
    } else {
        (
            true,
            [
                "*;;, ".to_string(),
                head_facing(eye, Direction::Right),
                "/u  )".to_string(),
                r"\ _/_".to_string(),
            ],
        )
    }
}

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
    let right = |art: [String; 4]| right_thought_scene(x, canvas_w, &dot_str, art);
    let left = |art: [String; 4]| left_thought_scene(x, canvas_w, allow_left_bubble, &dot_str, art);

    match frame.action {
        WalkAction::Pace { dir, step_ms, .. } => {
            let step = (frame.action_elapsed.as_millis() / u128::from(step_ms.max(120))) as usize;
            let foot = step % 2;
            let facing_right = dir == Direction::Right || !allow_left_bubble;
            let (base, face, use_right) = if facing_right {
                (WALK_RIGHT[foot], Direction::Right, true)
            } else {
                (WALK_LEFT[foot], Direction::Left, false)
            };
            let art = [
                base[0].to_string(),
                head_facing(frame.eye, face),
                base[2].to_string(),
                base[3].to_string(),
            ];
            if use_right { right(art) } else { left(art) }
        }
        WalkAction::Pause { dir, look } => {
            let (use_right, art) = walking_pause_art(dir, look, frame.eye, allow_left_bubble);
            if use_right { right(art) } else { left(art) }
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
            let steam = can_steam.then_some(if puff { (" ~", "~ ") } else { ("~ ", " ~") });
            let art = [
                "*;;, ".to_string(),
                head_facing(eye, Direction::Right),
                "/u  )]".to_string(),
                r"\ _/_".to_string(),
            ];
            padded_scene_with_top_suffixes(x, art, steam)
        }
        WalkAction::TapFeet { step_ms } => {
            let step = (frame.action_elapsed.as_millis() / u128::from(step_ms.max(60))) as usize;
            let eye = if frame.eye == Eye::PokerFace {
                Eye::PokerFace
            } else {
                Eye::Annoyed
            };
            right(tap_feet_art(step, eye, false))
        }
        WalkAction::FlapStretch { step_ms } => {
            let wing_up =
                (frame.action_elapsed.as_millis() / u128::from(step_ms.max(60))).is_multiple_of(2);
            right(flap_art(wing_up, frame.eye))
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
            padded_scene_with_top_suffixes(x, art, can_spray_right.then_some((drop_top, drop_head)))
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
