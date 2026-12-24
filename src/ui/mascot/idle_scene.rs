use super::art::{
    WALK_LEFT, WALK_RIGHT, art_scene_at, flap_art, head_turn_art, padded_scene,
    padded_scene_with_top_suffixes, scene_x, shake_droplets, shake_head_art, still_facing_art,
    still_scene_at, tap_feet_art,
};
use super::core::{Direction, Eye, STILL_WIDTH, SceneRow, head_facing};
use super::idle::{IdleAction, IdleFrame};

fn idle_sip_coffee_scene(
    canvas_w: usize,
    frame: IdleFrame,
    happy_ms: u64,
    steam_ms: u64,
    start_closed: bool,
) -> [SceneRow; 4] {
    let elapsed_ms = frame.action_elapsed.as_millis();
    let puff = (elapsed_ms / u128::from(steam_ms.max(200))).is_multiple_of(2);
    let eye = if (elapsed_ms < u128::from(happy_ms)) == start_closed {
        Eye::Closed
    } else {
        Eye::Happy
    };
    let pad = scene_x(canvas_w, 7, frame.pos_offset);
    let art = [
        "*;;, ".to_string(),
        head_facing(eye, Direction::Right),
        "/u  )]".to_string(),
        r"\ _/_".to_string(),
    ];
    let steam = if puff { (" ~", "~ ") } else { ("~ ", " ~") };
    padded_scene_with_top_suffixes(pad, art, Some(steam))
}

fn idle_body_turn_left_scene(
    canvas_w: usize,
    frame: IdleFrame,
    glance_right_at_ms: Option<u64>,
) -> [SceneRow; 4] {
    let left_pad = scene_x(canvas_w, 6, frame.pos_offset).saturating_sub(1);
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
    padded_scene(left_pad, art)
}

fn idle_tap_feet_scene(
    canvas_w: usize,
    frame: IdleFrame,
    eye: Eye,
    with_mug: bool,
    step_ms: u64,
    burst_ms: u64,
    pause_ms: u64,
) -> [SceneRow; 4] {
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
            let art = [
                " ,;;* ".to_string(),
                "( - >".to_string(),
                "/u  )".to_string(),
                r"\ _/_".to_string(),
            ];
            padded_scene_with_top_suffixes(pad, art, Some((zzz, "°")))
        }
        IdleAction::Rest => still_scene_at(canvas_w, frame.blink_eye, frame.pos_offset),
        IdleAction::SipCoffee {
            happy_ms,
            steam_ms,
            start_closed,
        } => idle_sip_coffee_scene(canvas_w, frame, happy_ms, steam_ms, start_closed),
        IdleAction::HeadTurnLeft => art_scene_at(
            canvas_w,
            head_turn_art(Direction::Left, frame.blink_eye, true),
            STILL_WIDTH,
            frame.pos_offset,
        ),
        IdleAction::BodyTurnLeft { glance_right_at_ms } => {
            idle_body_turn_left_scene(canvas_w, frame, glance_right_at_ms)
        }
        IdleAction::FlapWings {
            eye,
            step_ms,
            burst_ms,
            pause_ms,
        } => {
            let cycle = u128::from((burst_ms + pause_ms).max(1));
            let in_cycle = frame.action_elapsed.as_millis() % cycle;
            let wing_up = in_cycle < u128::from(burst_ms)
                && (in_cycle / u128::from(step_ms.max(60))).is_multiple_of(2);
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
            padded_scene_with_top_suffixes(pad, art, can_spray.then_some((drop_top, drop_head)))
        }
        IdleAction::TapFeet {
            eye,
            with_mug,
            step_ms,
            burst_ms,
            pause_ms,
        } => idle_tap_feet_scene(canvas_w, frame, eye, with_mug, step_ms, burst_ms, pause_ms),
        IdleAction::Pace { dir, step_ms, .. } => {
            let step = (frame.action_elapsed.as_millis() / u128::from(step_ms.max(120))) as usize;
            let foot = step % 2;
            let x = scene_x(canvas_w, STILL_WIDTH, frame.pos_offset);
            let base = match dir {
                Direction::Right => WALK_RIGHT[foot],
                Direction::Left => WALK_LEFT[foot],
            };
            let lines = [
                base[0].to_string(),
                head_facing(frame.blink_eye, dir),
                base[2].to_string(),
                base[3].to_string(),
            ];
            padded_scene(x, lines)
        }
    }
}
