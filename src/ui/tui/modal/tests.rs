use super::types::{ActiveModal, ModalOutcome};
use crate::base::style::Palette;
use crate::domain::ui_port::Pick;
use crate::ui::tui::event::{CircuitId, PromptRequest};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use std::sync::mpsc::sync_channel;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn choose_supports_numeric_shortcut_and_is_inline() {
    let (tx, rx) = sync_channel(1);
    let mut modal = ActiveModal::from_request(
        CircuitId::Build,
        PromptRequest::Choose {
            title: "Approve?".into(),
            options: vec!["Refuse".into(), "Allow".into()],
            reply: tx,
        },
    );
    assert!(modal.is_inline());
    assert_eq!(
        modal.handle_key(key(KeyCode::Char('2'))),
        ModalOutcome::Finished
    );
    assert_eq!(rx.recv().unwrap(), Some(1));
}

#[test]
fn confirm_and_pick_filter_work() {
    let (tx, rx) = sync_channel(1);
    let mut confirm = ActiveModal::from_request(
        CircuitId::Design,
        PromptRequest::Confirm {
            prompt: "Continue?".into(),
            default_yes: false,
            reply: tx,
        },
    );
    assert!(confirm.is_inline());
    assert_eq!(
        confirm.handle_key(key(KeyCode::Char('y'))),
        ModalOutcome::Finished
    );
    assert_eq!(rx.recv().unwrap(), Some(true));

    let (tx, rx) = sync_channel(1);
    let pick = Pick {
        title: "Model".into(),
        items: vec!["gpt-4o".into(), "claude-sonnet".into()],
        names: vec!["gpt-4o".into(), "claude-sonnet".into()],
        ..Pick::default()
    };
    let mut modal =
        ActiveModal::from_request(CircuitId::Design, PromptRequest::Pick { pick, reply: tx });
    assert!(!modal.is_inline());
    for c in "son".chars() {
        assert_eq!(
            modal.handle_key(key(KeyCode::Char(c))),
            ModalOutcome::Continue
        );
    }
    assert_eq!(
        modal.handle_key(key(KeyCode::Enter)),
        ModalOutcome::Finished
    );
    assert_eq!(rx.recv().unwrap(), Some(1));
}

#[test]
fn diff_modal_scrolls_and_closes_on_q() {
    let (tx, rx) = sync_channel(1);
    let lines: Vec<String> = (0..50).map(|i| format!("+line {i}")).collect();
    let mut modal = ActiveModal::from_request(
        CircuitId::Build,
        PromptRequest::Diff {
            title: "Diff".into(),
            lines,
            reply: tx,
        },
    );
    assert!(!modal.is_inline());
    assert!(modal.is_diff());
    assert_eq!(
        modal.handle_key(key(KeyCode::Char('j'))),
        ModalOutcome::Continue
    );
    assert!(modal.handle_scroll(3));
    assert_eq!(
        modal.handle_key(key(KeyCode::Char('q'))),
        ModalOutcome::Finished
    );
    assert_eq!(rx.recv().unwrap(), Some(()));
}

#[test]
fn choose_wraps_long_options_and_clicks_wrapped_continuation_lines() {
    let (tx, rx) = sync_channel(1);
    let mut modal = ActiveModal::from_request(
        CircuitId::Build,
        PromptRequest::Choose {
            title: "D-1 acceptance failed — what next?".into(),
            options: vec![
                "Change the acceptance command (the code is fine, the command was wrong)".into(),
                "Give guidance to the lead and try again".into(),
            ],
            reply: tx,
        },
    );
    let width = 44u16;
    let height = modal.desired_height(30, width);
    assert!(
        height >= 7,
        "expected expanded height for wrapped options, got {height}"
    );

    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    let palette = Palette::default();
    term.draw(|f| {
        modal.render_inline(f, Rect::new(0, 0, width, height), &palette, true);
    })
    .unwrap();

    let buf = term.backend().buffer();
    let rendered: String = (0..height)
        .map(|y| (0..width).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    // Full wrapped tail of option 1 must appear, never truncated!
    assert!(rendered.contains("command was"), "{rendered}");
    assert!(rendered.contains("wrong)"), "{rendered}");
    assert!(rendered.contains("again"), "{rendered}");

    // Clicking row 1 inside list area (continuation line of option 0) selects option 0.
    let list = modal.last_list_area;
    assert_eq!(modal.last_row_options[0], 0);
    assert_eq!(modal.last_row_options[1], 0);
    assert_eq!(
        modal.handle_click(list.x + 2, list.y + 1),
        ModalOutcome::Finished
    );
    assert_eq!(rx.recv().unwrap(), Some(0));
}

#[test]
fn choose_desired_height_expands_dynamically_for_many_options() {
    let (tx, _rx) = sync_channel(1);
    let options: Vec<String> = (1..=20).map(|i| format!("Option number {i}")).collect();
    let modal = ActiveModal::from_request(
        CircuitId::Design,
        PromptRequest::Choose {
            title: "Pick one:".into(),
            options,
            reply: tx,
        },
    );
    // On a 45-row terminal (60% = 27), all 20 options + title + borders = 23 rows fit cleanly.
    assert_eq!(modal.desired_height(45, 60), 23);
    // On a smaller 20-row terminal, clamps cleanly to 60% = 12 rows.
    assert_eq!(modal.desired_height(20, 60), 12);
}

#[test]
fn viewer_modal_renders_wraps_scrolls_and_closes_on_q() {
    let (tx, rx) = sync_channel(1);
    let lines = vec![
        "Header line".into(),
        "A very long informational line that should wrap cleanly inside the floating viewer window without clipping".into(),
        "Footer line".into(),
    ];
    let mut modal = ActiveModal::from_request(
        CircuitId::Design,
        PromptRequest::Viewer {
            title: "Info".into(),
            lines,
            reply: tx,
        },
    );
    assert!(!modal.is_inline());
    assert!(modal.is_diff());

    let mut term = Terminal::new(TestBackend::new(60, 16)).unwrap();
    let palette = Palette::default();
    term.draw(|f| {
        modal.render_overlay(f, Rect::new(0, 0, 60, 16), &palette, true);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let rendered: String = (0..16)
        .map(|y| (0..60).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Info"), "{rendered}");
    assert!(rendered.contains("without clipping"), "{rendered}");
    assert!(rendered.contains("Footer line"), "{rendered}");
    assert_eq!(
        modal.handle_key(key(KeyCode::Char('q'))),
        ModalOutcome::Finished
    );
    assert_eq!(rx.recv().unwrap(), Some(()));
}
