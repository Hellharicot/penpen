use super::core::{Eye, HEIGHT, face, is_shown, still};

use std::time::Duration;

/// Where the text next to the penguin starts.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "kept as part of the mascot animation/drawing palette"
    )
)]
const SIDE: usize = 9;

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "kept as part of the mascot animation/drawing palette"
    )
)]
const WALK: [[&str; 4]; 2] = [
    ["*;;,", "( o >", "/u  )", r"\ n/_"],
    ["*;;,", "( o >", "/u  )", r"\ _/n"],
];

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

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "kept as part of the mascot animation/drawing palette"
    )
)]
fn beside(art: &str, text: &str) -> String {
    match text.is_empty() {
        true => art.to_string(),
        false => format!("{art:<SIDE$}{text}"),
    }
}

/// How the terminal draws a mood: the penguin with its eye, and the text beside it.
pub(in crate::ui) fn draw_mood(eye: Eye, fallback: char, text: &str) {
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
pub(in crate::ui) fn draw_hello(side: &[String]) {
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
