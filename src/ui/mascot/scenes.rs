use super::art::{art_scene_at, flap_art, scene_x, still_scene_at};
use super::core::{Direction, Eye, MascotPart, STILL_WIDTH, SceneRow, head_facing};
use super::walk::CelebrateStyle;

use std::time::Duration;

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
