use super::core::{
    Direction, Eye, FLAP_STEP, MascotPart, STILL_WIDTH, SceneRow, TAP_STEP, head_facing,
};
use std::time::Duration;

pub(super) const WALK_RIGHT: [[&str; 4]; 2] = [
    ["*;;, ", "( o >", "/u  )", r"\ n/_"],
    ["*;;, ", "( o >", "/u  )", r"\ _/n"],
];

pub(super) const WALK_LEFT: [[&str; 4]; 2] = [
    [" ,;;*", "< o )", r"(  u\", r"_\n /"],
    [" ,;;*", "< o )", r"(  u\", r"n\_ /"],
];

/// Full 4-line still penguin (with its mug in its left wing) for the TUI left gutter.
pub(super) fn still_art(eye: Eye) -> [String; 4] {
    still_facing_art(eye, Direction::Right)
}

/// 4-line penguin holding its mug `[]` in its left wing, facing `dir`.
pub(super) fn still_facing_art(eye: Eye, dir: Direction) -> [String; 4] {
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
pub(super) fn head_turn_art(head_dir: Direction, eye: Eye, with_mug: bool) -> [String; 4] {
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
pub(super) fn shake_head_art(
    step: usize,
    body_dir: Direction,
    eye: Eye,
    with_mug: bool,
) -> [String; 4] {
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

pub(super) fn shake_droplets(step: usize) -> (&'static str, &'static str) {
    match step % 4 {
        0 => (" ·'", " ·"),
        1 => (" '", "  ·"),
        2 => (" ·", " '"),
        _ => ("  ·", " '"),
    }
}

/// 4-line penguin with its wing down (`u`) or raised (`^`) for wing-flapping animations.
pub(super) fn flap_art(wing_up: bool, eye: Eye) -> [String; 4] {
    [
        "*;;,".to_string(),
        head_facing(eye, Direction::Right),
        if wing_up { "/^  )" } else { "/u  )" }.to_string(),
        r"\ _/_".to_string(),
    ]
}

/// 4-line penguin tapping its feet in place (`trépigner`: alternating `\ n/_` and `\ _/n`).
pub(super) fn tap_feet_art(step: usize, eye: Eye, with_mug: bool) -> [String; 4] {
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

pub(super) fn art_scene_at(
    canvas_w: usize,
    art: [String; 4],
    width: usize,
    pos_offset: i8,
) -> [SceneRow; 4] {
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

pub(super) fn padded_scene(pad: usize, art: [String; 4]) -> [SceneRow; 4] {
    std::array::from_fn(|i| {
        let mut row = Vec::with_capacity(2);
        if pad > 0 {
            row.push((" ".repeat(pad), MascotPart::Space));
        }
        row.push((art[i].clone(), MascotPart::Body));
        row
    })
}

pub(super) fn padded_scene_with_top_suffixes(
    pad: usize,
    art: [String; 4],
    top_suffixes: Option<(&str, &str)>,
) -> [SceneRow; 4] {
    let mut rows = padded_scene(pad, art);
    if let Some((r0_suf, r1_suf)) = top_suffixes {
        rows[0].push((r0_suf.to_string(), MascotPart::BubbleDots));
        rows[1].push((r1_suf.to_string(), MascotPart::BubbleEdge));
    }
    rows
}
