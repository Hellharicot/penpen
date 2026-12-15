//! PenPen's penguin. It walks while a model works, at the pace of an old game, and its eye
//! shows how things go: happy when work is done, surprised when you are asked something,
//! knocked out on an error. Only in a terminal, and `repl.mascot: false` turns it off.
use super::IS_STDOUT_TERMINAL;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Lines of each drawing.
pub const HEIGHT: u16 = 4;
/// One step of the walk.
pub const STEP: Duration = Duration::from_millis(450);
/// Where the text next to the penguin starts.
const SIDE: usize = 9;

const WALK: [[&str; 4]; 2] = [
    [" ___", "( o >", "/u  )", "\\ n/_"],
    [" ___", "( o >", "/u  )", "\\ _/n"],
];

static IS_ON: AtomicBool = AtomicBool::new(true);

/// What its eye shows in the status line, until the next message of the user.
static MOOD: std::sync::Mutex<Eye> = std::sync::Mutex::new(Eye::Open);

pub fn set_mood(eye: Eye) {
    *MOOD.lock().unwrap_or_else(|v| v.into_inner()) = eye;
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

/// What its eye says. The penguin is drawn in profile: one eye does all the acting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eye {
    Open,
    Closed,
    Happy,
    Surprised,
    KnockedOut,
}

impl Eye {
    fn char(self) -> char {
        match self {
            Eye::Open => 'o',
            Eye::Closed => '-',
            Eye::Happy => '^',
            Eye::Surprised => '@',
            Eye::KnockedOut => 'x',
        }
    }
}

/// How often it blinks, and for how long its eye stays closed.
const BLINK_EVERY: Duration = Duration::from_millis(3000);
const BLINK_FOR: Duration = Duration::from_millis(250);

/// Its face while a model works, `elapsed` after it started: it blinks now and then.
pub fn face(elapsed: Duration) -> String {
    let in_cycle = elapsed.as_millis() % BLINK_EVERY.as_millis();
    let eye = match in_cycle >= (BLINK_EVERY - BLINK_FOR).as_millis() {
        true => Eye::Closed,
        false => Eye::Open,
    };
    format!("( {} >", eye.char())
}

/// While a model works, before it answers: its face and what it does.
pub fn waiting(elapsed: Duration, text: &str) -> String {
    format!("{} {text}", face(elapsed))
}

/// A step of the walk, with `text` next to its body. For the terminal UI, where the penguin
/// has a place of its own.
#[allow(dead_code)]
pub fn walking(step: usize, text: &str) -> Vec<String> {
    let frame = WALK[step % 2];
    let side = ["", "", text, ""];
    frame
        .iter()
        .zip(side)
        .map(|(art, text)| beside(art, text))
        .collect()
}

/// Standing with its beer. `side` goes next to its lines, from the top.
pub fn still(eye: Eye, side: &[&str]) -> Vec<String> {
    let head = format!("( {} >", eye.char());
    let art = [" ___", head.as_str(), "/u  ){}", "\\ _/_"];
    let side = |i: usize| side.get(i).copied().unwrap_or_default();
    (0..art.len()).map(|i| beside(art[i], side(i))).collect()
}

fn beside(art: &str, text: &str) -> String {
    match text.is_empty() {
        true => art.to_string(),
        false => format!("{art:<SIDE$}{text}"),
    }
}

/// Says `text` with the penguin, its eye showing `eye`. Without it, `fallback` comes first.
pub fn say(eye: Eye, fallback: char, text: &str) {
    set_mood(eye);
    let text = text.to_string();
    super::ui::show_message(super::ui::Message::Mood {
        eye,
        fallback,
        text,
    });
}

/// Before an error: knocked out, as the error follows.
pub fn knocked_out() {
    set_mood(Eye::KnockedOut);
    let mood = super::ui::Message::Mood {
        eye: Eye::KnockedOut,
        fallback: ' ',
        text: String::new(),
    };
    super::ui::show_message(mood);
}

/// When PenPen starts: it says hello, and blinks once.
pub fn hello(side: &[&str]) {
    let lines = side.iter().map(|v| v.to_string()).collect();
    super::ui::show_message(super::ui::Message::Hello(lines));
}

/// How the terminal draws a mood: the penguin with its eye, and the text beside it.
pub(super) fn draw_mood(eye: Eye, fallback: char, text: &str) {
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
pub(super) fn draw_hello(side: &[String]) {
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

#[cfg(test)]
mod tests {
    use super::{Eye, still, walking};
    use std::time::Duration;

    #[test]
    fn it_walks_on_two_frames_and_its_eye_says_how_things_go() {
        let (a, b) = (walking(0, "Generating"), walking(1, "Generating"));
        assert_eq!(a[3], "\\ n/_");
        assert_eq!(b[3], "\\ _/n");
        assert_eq!(walking(2, ""), walking(0, ""));
        let at = Duration::from_millis;
        assert_eq!(super::waiting(at(0), "Generating"), "( o > Generating");
        assert_eq!(super::waiting(at(2900), "Generating"), "( - > Generating");
        assert_eq!(super::face(at(3100)), "( o >");
        assert!(a[2].starts_with("/u  )") && a[2].ends_with("Generating"));
        assert_eq!(a[2].find('G'), b[2].find('G'));
        let error = still(Eye::KnockedOut, &["", "Refused"]);
        assert_eq!(error[1], "( x >    Refused");
        assert_eq!(error[2], "/u  ){}");
        for eye in [Eye::Open, Eye::Closed, Eye::Happy, Eye::Surprised] {
            assert_eq!(still(eye, &[])[1].chars().count(), 5);
        }
    }
}
