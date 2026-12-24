use super::art::{flap_art, head_turn_art, still_facing_art, tap_feet_art};
use super::core::{BlinkSchedule, Direction, Eye, SceneRow, face, still};
use super::draw::{waiting, walking};
use super::idle::{IDLE_FIRST_DELAY, IDLE_SLEEP_DELAY, IdleAction, IdleFrame, IdleSchedule};
use super::idle_scene::idle_scene;
use super::scenes::{asking_scene, celebrate_scene, wakeup_scene};
use super::speech::{
    SpeechBubble, SpeechTrigger, comic_bubble_lines, maybe_pick_speech_seed, speech_pool,
};
use super::walk::{WalkAction, WalkFrame, WalkSchedule};
use super::walk_scene::{walking_frame_scene, walking_scene};

use std::time::{Duration, Instant};

#[test]
fn it_walks_on_two_frames_and_its_eye_says_how_things_go() {
    let (a, b) = (walking(0, "Generating"), walking(1, "Generating"));
    assert_eq!(a[0], "*;;,");
    assert_eq!(a[3], r"\ n/_");
    assert_eq!(b[3], r"\ _/n");
    assert_eq!(walking(2, ""), walking(0, ""));
    let at = Duration::from_millis;
    assert_eq!(waiting(at(0), "Generating"), "( o > Generating");
    assert_eq!(waiting(at(2900), "Generating"), "( - > Generating");
    assert_eq!(face(at(3100)), "( o >");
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
    let start = Instant::now();
    let mut sched = BlinkSchedule::from_seed(42, start);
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
    fn check_step(
        canvas_w: usize,
        step: u64,
        saw_right: &mut bool,
        saw_left: &mut bool,
        saw_bubbles: &mut [bool; 3],
    ) {
        let elapsed = Duration::from_millis(step * 340);
        let rows = walking_scene(canvas_w, elapsed, Eye::Open);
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
        *saw_right |= rendered[1].contains("( o >");
        *saw_left |= rendered[1].contains("< o )");
        saw_bubbles[0] |= rendered[0].contains("(.)");
        saw_bubbles[1] |= rendered[0].contains("(..)");
        saw_bubbles[2] |= rendered[0].contains("(...)");
    }

    let mut saw_right = false;
    let mut saw_left = false;
    let mut saw_bubbles = [false; 3];
    for canvas_w in [12usize, 18usize] {
        for step in 0..16 {
            check_step(
                canvas_w,
                step,
                &mut saw_right,
                &mut saw_left,
                &mut saw_bubbles,
            );
        }
    }
    assert!(saw_right && saw_left);
    assert!(saw_bubbles.iter().all(|&b| b));
}

fn assert_walk_frame_fits(frame: WalkFrame) {
    for canvas_w in [12usize, 18usize] {
        for row in walking_frame_scene(canvas_w, frame) {
            let line: String = row.into_iter().map(|(s, _)| s).collect();
            assert!(
                line.chars().count() <= canvas_w,
                "walk row {line:?} exceeded canvas {canvas_w}"
            );
        }
    }
}

fn record_walk_transition(
    frame: WalkFrame,
    seq: &mut Vec<&'static str>,
    tag: &dyn Fn(WalkAction) -> &'static str,
) {
    if seq.is_empty() || frame.action_elapsed == Duration::ZERO {
        seq.push(tag(frame.action));
    }
}

fn record_idle_transition(
    seq: &mut Vec<&'static str>,
    durations: &mut Vec<u128>,
    prev_elapsed: u128,
    label: &'static str,
) {
    if !seq.is_empty() {
        durations.push(prev_elapsed);
    }
    seq.push(label);
}

#[test]
fn walk_schedule_is_non_deterministic_and_fits_canvas() {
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

    let assert_fits = |frame: WalkFrame| {
        assert_walk_frame_fits(frame);
    };

    let trace = |seed: u64| -> Vec<&'static str> {
        let start = Instant::now();
        let mut sched = WalkSchedule::from_seed(seed, start);
        let mut seq = Vec::new();
        for step in 0..160 {
            let elapsed = Duration::from_millis(step * 180);
            let frame = sched.frame_at(start + elapsed, elapsed, Eye::Open);
            record_walk_transition(frame, &mut seq, &tag);
            assert_fits(frame);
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
    let rendered: Vec<String> = walking_frame_scene(18, frame)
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
    let (hop_up, airborne_hop) = celebrate_scene(18, Duration::from_millis(50));
    let (hop_down, _) = celebrate_scene(18, Duration::from_millis(140));
    let (land, airborne_land) = celebrate_scene(18, Duration::from_millis(660));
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
        let hits = (0..100u64)
            .filter(|&seed| maybe_pick_speech_seed(trigger, 5, seed).is_some())
            .count();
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
        let rows = asking_scene(canvas_w, Eye::Open);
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
    let collect = |rows: [SceneRow; 4]| -> Vec<String> {
        rows.iter()
            .map(|r| r.iter().map(|(s, _)| s.as_str()).collect())
            .collect()
    };

    let sip_text = collect(idle_scene(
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
    let head_turn = collect(idle_scene(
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
    let body_left = collect(idle_scene(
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
    let body_left_glance_right = collect(idle_scene(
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
    let flap_up = collect(idle_scene(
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
    let flap_down = collect(idle_scene(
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
    let tap_a = collect(idle_scene(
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
    let tap_b = collect(idle_scene(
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
    let sleep_text = collect(idle_scene(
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
    let assert_fits = |canvas_w: usize, frame: IdleFrame| {
        let rows = idle_scene(canvas_w, frame);
        for line in collect(rows) {
            assert!(
                line.chars().count() <= canvas_w,
                "idle row {line:?} exceeded canvas {canvas_w} for {frame:?}"
            );
        }
    };
    for canvas_w in [12usize, 18usize] {
        for frame in samples {
            assert_fits(canvas_w, frame);
        }
    }
}

#[test]
fn idle_schedule_is_non_deterministic_varied_and_transitions_to_sleep() {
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

    fn check_idle_frame(
        frame: IdleFrame,
        seq: &mut Vec<&'static str>,
        durations: &mut Vec<u128>,
        prev_elapsed: &mut u128,
        all_taps_annoyed: &mut bool,
        tag: &dyn Fn(IdleAction) -> &'static str,
    ) {
        if matches!(frame.action, IdleAction::TapFeet { eye, .. } if eye != Eye::Annoyed) {
            *all_taps_annoyed = false;
        }
        let cur_ms = frame.action_elapsed.as_millis();
        if seq.is_empty() || cur_ms == 0 {
            record_idle_transition(seq, durations, *prev_elapsed, tag(frame.action));
        }
        *prev_elapsed = cur_ms;
    }

    let trace_seed = |seed: u64| -> (Vec<&'static str>, Vec<u128>, bool) {
        let start = Instant::now();
        let mut sched = IdleSchedule::from_seed(seed);
        let mut seq = Vec::new();
        let mut durations = Vec::new();
        let mut prev_elapsed = 0u128;
        let mut all_taps_annoyed = true;
        for step in 0..360 {
            let idle_elapsed = IDLE_FIRST_DELAY + Duration::from_millis(step * 200);
            let frame = sched.frame_at(start + idle_elapsed, idle_elapsed, Eye::Open);
            check_idle_frame(
                frame,
                &mut seq,
                &mut durations,
                &mut prev_elapsed,
                &mut all_taps_annoyed,
                &tag,
            );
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
        start + IDLE_SLEEP_DELAY + Duration::from_secs(1),
        IDLE_SLEEP_DELAY + Duration::from_secs(1),
        Eye::Open,
    );
    assert_eq!(sleep_frame.action, IdleAction::Sleep);
    sched.reset();
    let awake_frame = sched.frame_at(start + IDLE_FIRST_DELAY, IDLE_FIRST_DELAY, Eye::Open);
    assert_ne!(awake_frame.action, IdleAction::Sleep);
}

#[test]
fn idle_and_walk_preserve_horizontal_position_without_teleporting() {
    let head_col = |rows: &[SceneRow; 4]| -> usize {
        let line: String = rows[1].iter().map(|(s, _)| s.as_str()).collect();
        line.chars()
            .position(|c| c == '(' || c == '<')
            .expect("expected head in row 1")
    };

    fn check_idle_step(
        seed: u64,
        step: u64,
        frame: IdleFrame,
        prev_col: &mut Option<usize>,
        saw_pace: &mut bool,
        moved: &mut bool,
        head_col: &dyn Fn(&[SceneRow; 4]) -> usize,
    ) {
        *saw_pace |= matches!(frame.action, IdleAction::Pace { .. });
        let col = head_col(&idle_scene(20, frame));
        if let Some(pcol) = *prev_col {
            *moved |= col != pcol;
            assert!(
                col.abs_diff(pcol) <= 1,
                "idle head teleported from col {pcol} to {col} on seed {seed} step {step} ({:?})",
                frame.action
            );
        }
        *prev_col = Some(col);
    }

    // IdleSchedule: PenPen never teleports when starting, stopping, or finishing Pace.
    for seed in [3u64, 17, 42, 99] {
        let start = Instant::now();
        let mut sched = IdleSchedule::from_seed(seed);
        let mut prev_col: Option<usize> = None;
        let mut saw_pace = false;
        let mut moved = false;
        for step in 0..400 {
            let idle_elapsed = IDLE_FIRST_DELAY + Duration::from_millis(step * 150);
            let frame = sched.frame_at(start + idle_elapsed, idle_elapsed, Eye::Open);
            check_idle_step(
                seed,
                step,
                frame,
                &mut prev_col,
                &mut saw_pace,
                &mut moved,
                &head_col,
            );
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
        let mut prev_col = head_col(&walking_frame_scene(20, first));
        for step in 1..200 {
            let elapsed = Duration::from_millis(step * 140);
            let frame = sched.frame_at(start + elapsed, elapsed, Eye::Open);
            let col = head_col(&walking_frame_scene(20, frame));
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
    let (hop, airborne_hop) = wakeup_scene(18, Duration::from_millis(80));
    let (land, airborne_land) = wakeup_scene(18, Duration::from_millis(320));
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
    let render = |rows: [SceneRow; 4]| -> Vec<String> {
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
