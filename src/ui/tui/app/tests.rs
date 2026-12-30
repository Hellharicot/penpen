use super::grid::{SelectionTarget, TextSelection};
use super::types::{AppCommand, DisplayPrefs, MascotPose, StatusSnapshot, TuiApp};
use crate::ui::tui::event::{CircuitId, FIRST_CHAT_TAB, PromptRequest, StreamChunk, TuiEvent};
use crate::ui::tui::input::{EditStyle, ViMode};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::sync::mpsc::sync_channel;

#[test]
fn global_prompt_opens_immediately_on_any_tab_and_promotes_after_active_modal() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.is_dev = true;
    app.active = CircuitId::Design;

    // Global prompt from Build opens immediately even while viewing Spec (no background banner).
    let (tx, rx) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Build,
        request: PromptRequest::Choose {
            title: "Work finished".into(),
            options: vec!["Merge".into(), "Discard and quit".into()],
            reply: tx,
        },
        global: true,
    });
    assert!(app.active_modal.is_some());
    assert!(app.first_queued_background_prompt().is_none());

    // A second global prompt while a modal is already open waits, then auto-opens on close.
    let (tx2, rx2) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Build,
        request: PromptRequest::Confirm {
            prompt: "Delete branch?".into(),
            default_yes: false,
            reply: tx2,
        },
        global: true,
    });
    assert_eq!(app.queued_prompt_count(CircuitId::Build), 1);

    // Answer first modal -> second global modal opens immediately on Spec.
    app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
    assert_eq!(rx.recv().unwrap(), Some(1));
    assert!(app.active_modal.is_some());

    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(rx2.recv().unwrap(), Some(true));
    assert!(app.active_modal.is_none());
}

#[test]
fn show_diff_overlay_opens_immediately_on_current_tab_and_reopens_parent_menu() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.is_dev = true;
    app.active = CircuitId::Design;

    // Floating Diff viewer from Build opens immediately even while user is on Spec.
    let (tx_diff, rx_diff) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Build,
        request: PromptRequest::Diff {
            title: "Feature diff".into(),
            lines: vec!["@@ -1 +1 @@".into(), "-old".into(), "+new".into()],
            reply: tx_diff,
        },
        global: false,
    });
    assert!(app.active_modal.as_ref().is_some_and(|m| m.is_diff()));
    assert!(app.first_queued_background_prompt().is_none());

    // Closing the diff window remembers the circuit so its returning menu opens right here.
    app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
    assert_eq!(rx_diff.recv().unwrap(), Some(()));
    assert!(app.active_modal.is_none());

    let (tx_menu, rx_menu) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Build,
        request: PromptRequest::Choose {
            title: "Commit these changes?".into(),
            options: vec!["Show the diff".into(), "Commit".into()],
            reply: tx_menu,
        },
        global: false,
    });
    assert!(app.active_modal.is_some());
    assert!(app.first_queued_background_prompt().is_none());

    app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
    assert_eq!(rx_menu.recv().unwrap(), Some(1));
}

#[test]
fn build_prompt_queues_while_on_design_and_opens_on_alt_a() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let (tx, rx) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Build,
        request: PromptRequest::Confirm {
            prompt: "Commit T-1?".into(),
            default_yes: true,
            reply: tx,
        },
        global: false,
    });
    assert!(app.active_modal.is_none());
    assert_eq!(app.queued_prompt_count(CircuitId::Build), 1);
    assert_eq!(
        app.first_queued_background_prompt(),
        Some((CircuitId::Build, "Commit T-1?"))
    );

    app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT));
    assert!(app.active_modal.is_some());
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(app.active_modal.is_none());
    assert_eq!(rx.recv().unwrap(), Some(true));
}

#[test]
fn cancel_prompts_only_cancels_target_circuit() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let (tx_b, rx_b) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Build,
        request: PromptRequest::Confirm {
            prompt: "Build?".into(),
            default_yes: true,
            reply: tx_b,
        },
        global: false,
    });
    app.apply_event(TuiEvent::CancelPrompts {
        circuit: CircuitId::Build,
    });
    assert_eq!(app.queued_prompt_count(CircuitId::Build), 0);
    assert_eq!(rx_b.recv().unwrap(), None);
}

#[test]
fn toggle_split_thinking_and_mouse() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.is_dev = true;
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::ALT));
    assert!(app.split);
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT));
    assert!(!app.show_thinking);
    let cmd = app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT));
    assert_eq!(cmd, AppCommand::ToggleMouse(false));
    assert!(!app.mouse_enabled);
}

#[test]
fn queues_prompt_during_reply_and_interrupts_on_enter() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let chat = CircuitId::Chat(FIRST_CHAT_TAB);
    app.apply_event(TuiEvent::Busy {
        circuit: chat,
        busy: true,
    });
    for c in "follow up".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let cmd = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(cmd, AppCommand::None);
    assert_eq!(app.active_pending_input(), Some("follow up"));

    // Pressing Enter again on empty input interrupts the model.
    let cmd = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(cmd, AppCommand::Abort);
    assert!(app.active_pending_interrupt_requested());

    // Once the current turn ends, the queued prompt flushes cleanly.
    app.apply_event(TuiEvent::Busy {
        circuit: chat,
        busy: false,
    });
    assert_eq!(app.take_ready_pending_input().as_deref(), Some("follow up"));
    assert!(app.active_pending_input().is_none());
}

#[test]
fn mascot_celebrates_after_walking_then_rests() {
    use std::time::{Duration, Instant};

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let chat = CircuitId::Chat(FIRST_CHAT_TAB);
    let t0 = Instant::now();
    app.apply_event(TuiEvent::Busy {
        circuit: chat,
        busy: true,
    });
    assert!(matches!(
        app.update_mascot_state(t0),
        MascotPose::Walking(..)
    ));

    let t1 = t0 + Duration::from_millis(400);
    app.apply_event(TuiEvent::Busy {
        circuit: chat,
        busy: false,
    });
    assert!(matches!(
        app.update_mascot_state(t1),
        MascotPose::Celebrate(_)
    ));

    let t2 = t1 + Duration::from_millis(900);
    assert!(matches!(app.update_mascot_state(t2), MascotPose::Still(_)));
}

#[test]
fn mascot_shows_pokerface_on_warning_or_failure_and_annoyed_on_interrupt() {
    use crate::domain::ui_port::{Kind, Message};
    use crate::ui::mascot::{self, Eye};
    use std::time::{Duration, Instant};

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let chat = CircuitId::Chat(FIRST_CHAT_TAB);
    let t0 = Instant::now();
    mascot::set_mood(Eye::Open);

    app.apply_event(TuiEvent::Busy {
        circuit: chat,
        busy: true,
    });
    assert!(matches!(
        app.update_mascot_state(t0),
        MascotPose::Walking(..)
    ));

    // Warning during a turn gives PenPen a pokerface and suppresses celebration at turn end.
    app.apply_event(TuiEvent::Show {
        circuit: chat,
        message: Message::Note(Kind::Warning, "careful".into()),
    });
    assert_eq!(mascot::mood(), Eye::PokerFace);

    let t1 = t0 + Duration::from_millis(400);
    app.apply_event(TuiEvent::Busy {
        circuit: chat,
        busy: false,
    });
    assert!(matches!(
        app.update_mascot_state(t1),
        MascotPose::Still(Eye::PokerFace)
    ));

    // Interrupting mid-turn makes PenPen look annoyed `( = >` instead of celebrating.
    mascot::set_mood(Eye::Open);
    app.apply_event(TuiEvent::Busy {
        circuit: chat,
        busy: true,
    });
    let _ = app.update_mascot_state(t1);
    app.apply_event(TuiEvent::Show {
        circuit: chat,
        message: Message::Note(Kind::Dim, "Interrupted.".into()),
    });
    assert_eq!(mascot::mood(), Eye::Annoyed);
    app.apply_event(TuiEvent::Busy {
        circuit: chat,
        busy: false,
    });
    assert!(matches!(
        app.update_mascot_state(t1 + Duration::from_millis(400)),
        MascotPose::Still(Eye::Annoyed)
    ));
}

#[test]
fn mascot_shows_asking_pose_for_modals_and_queued_prompts() {
    use std::time::Instant;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let now = Instant::now();
    let (tx, _rx) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Build,
        request: PromptRequest::Confirm {
            prompt: "Commit T-1?".into(),
            default_yes: true,
            reply: tx,
        },
        global: false,
    });
    assert!(matches!(
        app.update_mascot_state(now),
        MascotPose::Asking(_)
    ));

    app.open_next_prompt(Some(CircuitId::Build));
    assert!(matches!(
        app.update_mascot_state(now),
        MascotPose::Asking(_)
    ));

    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(matches!(app.update_mascot_state(now), MascotPose::Still(_)));
}

#[test]
fn speech_bubble_respects_probability_and_clears_on_submit() {
    use crate::ui::mascot::SpeechTrigger;
    use std::time::Instant;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let now = Instant::now();
    app.status.mascot_speech_chance = 0;
    app.trigger_mascot_speech(SpeechTrigger::Startup, now);
    assert!(app.speech.is_none());

    app.status.mascot_speech_chance = 100;
    app.trigger_mascot_speech(SpeechTrigger::Startup, now);
    assert!(app.speech.is_some());

    for c in "hi".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        AppCommand::Submit("hi".into())
    );
    assert!(app.speech.is_none());
}

#[test]
fn ctrl_c_aborts_and_restores_queued_input_and_ctrl_o_opens_editor() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
        AppCommand::OpenEditor
    );

    let chat = CircuitId::Chat(FIRST_CHAT_TAB);
    app.apply_event(TuiEvent::Busy {
        circuit: chat,
        busy: true,
    });
    for c in "next".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        AppCommand::None
    );
    assert_eq!(app.active_pending_input(), Some("next"));

    // Ctrl+C while busy aborts and returns the queued text to the input box.
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        AppCommand::Abort
    );
    assert!(app.active_pending_input().is_none());
    assert_eq!(app.input.text(), "next");

    // Ctrl+C while idle clears the input box.
    app.apply_event(TuiEvent::Busy {
        circuit: chat,
        busy: false,
    });
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        AppCommand::None
    );
    assert!(app.input.is_empty());
}

#[test]
fn diff_preview_scrolls_while_inline_modal_is_open_and_circuits_stream_independently() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.is_dev = true;
    app.toggle_split();
    app.apply_event(TuiEvent::StreamChunk {
        circuit: CircuitId::Design,
        chunk: StreamChunk::Text("design text".into()),
    });
    app.apply_event(TuiEvent::StreamChunk {
        circuit: CircuitId::Build,
        chunk: StreamChunk::Text("build text".into()),
    });
    assert!(app.buffer(CircuitId::Design).is_streaming());
    assert!(app.buffer(CircuitId::Build).is_streaming());
    assert_eq!(app.buffer(CircuitId::Design).unread, 0);
    assert_eq!(app.buffer(CircuitId::Build).unread, 0);

    let diff_lines: Vec<String> = (0..60).map(|i| format!("+line {i}")).collect();
    app.apply_event(TuiEvent::DiffPreview {
        preview: Some(("Proposed change".into(), diff_lines)),
    });
    let (tx, _rx) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Build,
        request: PromptRequest::Choose {
            title: "Write this change?".into(),
            options: vec!["Refuse".into(), "Write it".into()],
            reply: tx,
        },
        global: false,
    });
    assert!(app.active_modal.is_some());
    app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    assert!(app.diff_preview.as_ref().unwrap().scroll > 0);
    app.handle_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE));
    assert_eq!(app.diff_preview.as_ref().unwrap().scroll, 0);
}

#[test]
fn shift_tab_cycles_configured_auto_modes_excluding_yolo_by_default() {
    use crate::domain::config::settings::AutoMode;

    let mut app = TuiApp::new(EditStyle::Vi, true, true);
    assert_eq!(app.status.auto_mode, AutoMode::Normal);
    assert_eq!(
        app.status.auto_modes,
        vec![AutoMode::Normal, AutoMode::Test, AutoMode::YesMan]
    );

    let backtab = KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(
        app.handle_key(backtab),
        AppCommand::SetAutoMode(AutoMode::Test)
    );
    assert_eq!(
        app.handle_key(backtab),
        AppCommand::SetAutoMode(AutoMode::YesMan)
    );
    assert_eq!(
        app.handle_key(backtab),
        AppCommand::SetAutoMode(AutoMode::Normal)
    );

    // If set to YOLO externally (via `:auto yolo`), Shift+Tab returns to first configured mode.
    app.status.auto_mode = AutoMode::Yolo;
    assert_eq!(
        app.handle_key(backtab),
        AppCommand::SetAutoMode(AutoMode::Normal)
    );
}

#[test]
fn mouse_drag_selects_without_shift_and_auto_copies_on_release() {
    use crate::ui::tui::view::draw;
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.apply_event(TuiEvent::Show {
        circuit: CircuitId::Chat(FIRST_CHAT_TAB),
        message: crate::domain::ui_port::Message::Text("Hello selectable world".into()),
    });
    let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();

    let inner = app.regions.chat_pane_inner_rect;
    let down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: inner.x,
        row: inner.y,
        modifiers: KeyModifiers::NONE,
    };
    let drag = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: inner.x + 15,
        row: inner.y,
        modifiers: KeyModifiers::NONE,
    };
    let up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: inner.x + 15,
        row: inner.y,
        modifiers: KeyModifiers::NONE,
    };

    assert_eq!(app.handle_mouse(down), AppCommand::None);
    assert_eq!(app.handle_mouse(drag), AppCommand::None);
    assert!(app.selection.as_ref().is_some_and(|s| s.active));
    assert_eq!(
        app.handle_mouse(up),
        AppCommand::Copy("Hello selectable".into())
    );

    // Next key press clears the highlight cleanly.
    app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    assert!(app.selection.is_none());
}

#[test]
fn alt_t_and_alt_r_toggle_tool_and_reasoning_folds() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.apply_event(TuiEvent::Show {
        circuit: CircuitId::Design,
        message: crate::domain::ui_port::Message::ToolCall {
            name: "run_read".into(),
            detail: "line 1\nline 2".into(),
        },
    });
    assert!(!app.fold_tools);
    // Alt+T folds tools.
    app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::ALT));
    assert!(app.fold_tools);
    assert!(app.buffer(CircuitId::Design).default_fold_tools);
    let palette = crate::base::style::Palette::default();
    let folded: Vec<String> = app
        .buffer_mut(CircuitId::Design)
        .render_lines(80, 60, &palette, false, true)
        .into_iter()
        .map(|l| l.to_string())
        .collect();
    assert!(folded.iter().any(|l| l.contains("2 lines")), "{folded:?}");

    // Alt+R toggles reasoning.
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT));
    assert!(!app.show_thinking);
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT));
    assert!(app.show_thinking);
}

#[test]
fn mascot_keeps_horizontal_position_across_pose_transitions() {
    use crate::ui::mascot::{self, Eye};
    use std::time::{Duration, Instant};

    let head_col = |rows: &[mascot::SceneRow; 4]| -> usize {
        let line: String = rows[1].iter().map(|(s, _)| s.as_str()).collect();
        line.chars()
            .position(|c| c == '(' || c == '<')
            .expect("expected head in row 1")
    };

    mascot::set_mood(Eye::Open);
    let mut app = TuiApp::new(EditStyle::Emacs, false, true);
    let chat = CircuitId::Chat(FIRST_CHAT_TAB);
    let t0 = Instant::now();
    app.last_activity = t0;
    let MascotPose::Still(e0) = app.update_mascot_state(t0) else {
        panic!("expected Still");
    };
    let mut prev_col = head_col(&mascot::still_scene_at(20, e0, app.mascot_offset));

    // Start walking: must start from current position without teleporting.
    app.apply_event(TuiEvent::Busy {
        circuit: chat,
        busy: true,
    });
    for i in 0..40 {
        let now = t0 + Duration::from_millis(i * 150);
        let MascotPose::Walking(wf) = app.update_mascot_state(now) else {
            panic!("expected Walking");
        };
        let col = head_col(&mascot::walking_frame_scene(20, wf));
        assert!(
            col.abs_diff(prev_col) <= 1,
            "walk jumped {prev_col} -> {col}"
        );
        prev_col = col;
    }

    // Stop walking: Celebrate / Still stay right where PenPen stopped.
    let t_stop = t0 + Duration::from_millis(40 * 150);
    app.apply_event(TuiEvent::Busy {
        circuit: chat,
        busy: false,
    });
    let stop_col = match app.update_mascot_state(t_stop) {
        MascotPose::Celebrate(ce) => head_col(
            &mascot::celebrate_scene_with_at(20, ce, app.celebrate_style, app.mascot_offset).0,
        ),
        MascotPose::Still(se) => head_col(&mascot::still_scene_at(20, se, app.mascot_offset)),
        other => panic!("expected Celebrate or Still, got {other:?}"),
    };
    assert_eq!(
        stop_col, prev_col,
        "stop pose must not teleport back to center"
    );

    let t_still = t_stop + mascot::CELEBRATE_DURATION + Duration::from_millis(20);
    let MascotPose::Still(se) = app.update_mascot_state(t_still) else {
        panic!("expected Still");
    };
    let still_col = head_col(&mascot::still_scene_at(20, se, app.mascot_offset));
    assert_eq!(still_col, prev_col, "still must stay where PenPen stopped");

    // Enter Idle and WakeUp: position stays continuous across Idle and WakeUp -> Still.
    app.last_activity = t_still;
    let t_idle = t_still + mascot::IDLE_FIRST_DELAY + Duration::from_millis(100);
    let MascotPose::Idle(iframe) = app.update_mascot_state(t_idle) else {
        panic!("expected Idle");
    };
    let idle_col = head_col(&mascot::idle_scene(20, iframe));
    assert_eq!(idle_col, still_col, "idle must start where Still was");

    let t_wake = t_idle + Duration::from_millis(50);
    app.note_activity(t_wake);
    let MascotPose::WakeUp(we) = app.update_mascot_state(t_wake) else {
        panic!("expected WakeUp");
    };
    let wake_col = head_col(&mascot::wakeup_scene_at(20, we, app.mascot_offset).0);
    assert_eq!(wake_col, idle_col, "wakeup must hop in place");
}

#[test]
fn mascot_enters_idle_pose_hops_on_wakeup_and_returns_to_normal_mood() {
    use crate::ui::mascot::{self, Eye};
    use std::time::Duration;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.mascot_speech_chance = 100;
    mascot::set_mood(Eye::Happy);
    let t0 = app.last_activity;
    assert!(matches!(
        app.update_mascot_state(t0 + Duration::from_secs(10)),
        MascotPose::Still(_)
    ));

    let t_idle = t0 + mascot::IDLE_FIRST_DELAY + Duration::from_secs(2);
    assert!(matches!(
        app.update_mascot_state(t_idle),
        MascotPose::Idle(_)
    ));
    assert!(
        app.speech.is_some(),
        "expected idle speech bubble at 100% chance"
    );
    assert_eq!(
        mascot::mood(),
        Eye::Open,
        "idle must reset lingering happy mood"
    );

    // Waking up triggers the startled wake-up hop, then settles into normal Still(Open).
    let wake_at = t_idle + Duration::from_secs(1);
    app.note_activity(wake_at);
    assert!(matches!(
        app.update_mascot_state(wake_at),
        MascotPose::WakeUp(_)
    ));
    let after_hop = wake_at + mascot::WAKEUP_DURATION + Duration::from_millis(10);
    assert!(matches!(
        app.update_mascot_state(after_hop),
        MascotPose::Still(Eye::Open | Eye::Closed)
    ));
}

#[test]
fn sleeping_mascot_suppresses_and_clears_speech() {
    use crate::ui::mascot::{self, Eye};
    use std::time::Duration;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.mascot_speech_chance = 100;
    app.next_idle_quip_at = None;
    mascot::set_mood(Eye::Open);

    let sleep_at = app.last_activity + mascot::IDLE_SLEEP_DELAY;
    app.speech = Some(mascot::SpeechBubble::new("Still visible", sleep_at));
    let MascotPose::Idle(frame) = app.update_mascot_state(sleep_at) else {
        panic!("expected Idle");
    };
    assert_eq!(frame.action, mascot::IdleAction::Sleep);
    assert!(app.speech.is_none());
    assert!(app.next_idle_quip_at.is_none());

    // Subsequent sleeping frames still suppress new idle speech.
    let MascotPose::Idle(frame) = app.update_mascot_state(sleep_at + Duration::from_millis(10))
    else {
        panic!("expected Idle");
    };
    assert_eq!(frame.action, mascot::IdleAction::Sleep);
    assert!(app.speech.is_none());
}

#[test]
fn mouse_drag_can_scroll_to_select_offscreen_lines() {
    use crate::ui::tui::view::draw;
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let body = (0..40)
        .map(|i| format!("row-{i:02} content"))
        .collect::<Vec<_>>()
        .join("\n");
    app.apply_event(TuiEvent::Show {
        circuit: CircuitId::Chat(FIRST_CHAT_TAB),
        message: crate::domain::ui_port::Message::Text(body),
    });
    let mut term = Terminal::new(TestBackend::new(60, 16)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();

    let inner = app.regions.chat_pane_inner_rect;
    let bottom_row = inner.y + inner.height - 1;
    // Start dragging near the bottom row.
    assert_eq!(
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: inner.x + 14,
            row: bottom_row,
            modifiers: KeyModifiers::NONE,
        }),
        AppCommand::None
    );
    // Scroll up while holding left button -> selection stays active and scrolls upward!
    for _ in 0..5 {
        assert_eq!(
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: inner.x,
                row: inner.y,
                modifiers: KeyModifiers::NONE,
            }),
            AppCommand::None
        );
    }
    // Dragging above the top border also scrolls upward further.
    assert_eq!(
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: inner.x,
            row: inner.y.saturating_sub(1),
            modifiers: KeyModifiers::NONE,
        }),
        AppCommand::None
    );
    // Releasing copies MORE lines than fit in the viewport!
    let cmd = app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: inner.x,
        row: inner.y,
        modifiers: KeyModifiers::NONE,
    });
    match cmd {
        AppCommand::Copy(text) => {
            let count = text.lines().count();
            assert!(
                count > inner.height as usize,
                "expected multi-page selection > {} lines, got {count}: {text:?}",
                inner.height
            );
            assert!(text.contains("row-39"), "{text}");
        }
        other => panic!("expected AppCommand::Copy, got {other:?}"),
    }
}

#[test]
fn plan_circuit_navigation_and_queued_prompt_work_alongside_design_and_build() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let mut dev_snap = StatusSnapshot::default();
    dev_snap.is_dev = true;
    app.set_status(dev_snap);
    assert_eq!(app.active, CircuitId::Design);

    // Alt+2 selects Plan, Alt+3 selects Build, Alt+4 selects Review, Alt+Tab cycles all 4.
    app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT));
    assert_eq!(app.active, CircuitId::Plan);
    app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT));
    assert_eq!(app.active, CircuitId::Build);
    app.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::ALT));
    assert_eq!(app.active, CircuitId::Review);
    app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT));
    assert_eq!(app.active, CircuitId::Design);
    app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT));
    assert_eq!(app.active, CircuitId::Plan);

    // Return to Design, then queue prompts from Plan and Build.
    app.handle_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT));
    let (tx_p, rx_p) = sync_channel(1);
    let (tx_b, rx_b) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Plan,
        request: PromptRequest::Confirm {
            prompt: "Audit GO — proceed to Plan?".into(),
            default_yes: true,
            reply: tx_p,
        },
        global: false,
    });
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Build,
        request: PromptRequest::Confirm {
            prompt: "Commit T-1?".into(),
            default_yes: true,
            reply: tx_b,
        },
        global: false,
    });
    assert_eq!(
        app.first_queued_background_prompt(),
        Some((CircuitId::Plan, "Audit GO — proceed to Plan?"))
    );
    // Cancelling Plan prompts leaves Build prompt intact.
    app.apply_event(TuiEvent::CancelPrompts {
        circuit: CircuitId::Plan,
    });
    assert_eq!(rx_p.recv().unwrap(), None);
    assert_eq!(
        app.first_queued_background_prompt(),
        Some((CircuitId::Build, "Commit T-1?"))
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT));
    assert!(app.active_modal.is_some());
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(rx_b.recv().unwrap(), Some(true));
}

#[test]
fn chat_mode_locks_to_single_tab_and_select_circuit_returns_to_design() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    // With only 1 chat tab open in CHAT mode, Alt+2/3/Tab/Split keep focus on Chat(1).
    app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT));
    app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT));
    app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT));
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::ALT));
    assert_eq!(app.active, CircuitId::Chat(FIRST_CHAT_TAB));
    assert!(!app.split);

    // In CODE mode, switching to Build works, and SelectCircuit(Design) returns to Design.
    let mut dev_snap = StatusSnapshot::default();
    dev_snap.is_dev = true;
    app.set_status(dev_snap);
    app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT));
    assert_eq!(app.active, CircuitId::Build);
    app.apply_event(TuiEvent::SelectCircuit {
        circuit: CircuitId::Design,
    });
    assert_eq!(app.active, CircuitId::Design);

    // Returning to CHAT mode restores the active chat tab and disables split view.
    app.active = CircuitId::Build;
    app.split = true;
    let mut chat_snap = StatusSnapshot::default();
    chat_snap.is_dev = false;
    app.set_status(chat_snap);
    assert_eq!(app.active, CircuitId::Chat(FIRST_CHAT_TAB));
    assert!(!app.split);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn chat_tabs_open_switch_cycle_preserve_drafts_and_close() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    assert_eq!(app.active, CircuitId::Chat(1));

    // Closing the only tab is refused cleanly.
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::ALT)),
        AppCommand::None
    );
    assert!(app.active_notice().unwrap().contains("Last chat tab"));

    // Alt+N requests a new tab.
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::ALT)),
        AppCommand::NewChatTab(None)
    );

    // Type a draft in tab 1, then add tabs 2 and 3.
    app.input.load_text("draft one");
    app.apply_event(TuiEvent::AddChatTab {
        id: 2,
        title: "work".into(),
        select: true,
    });
    assert_eq!(app.active, CircuitId::Chat(2));
    assert_eq!(app.input.text(), "");
    app.input.load_text("draft two");

    app.apply_event(TuiEvent::AddChatTab {
        id: 3,
        title: "@coder".into(),
        select: false,
    });
    assert_eq!(app.active, CircuitId::Chat(2));

    // Direct Alt+1..3 switching preserves drafts per tab.
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT)),
        AppCommand::SelectChatTab(1)
    );
    assert_eq!(app.active, CircuitId::Chat(1));
    assert_eq!(app.input.text(), "draft one");

    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT)),
        AppCommand::SelectChatTab(2)
    );
    assert_eq!(app.input.text(), "draft two");

    // Alt+Tab / Alt+] cycles forward and Alt+[ / Alt+Shift+Tab cycles backward.
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT)),
        AppCommand::SelectChatTab(3)
    );
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::ALT)),
        AppCommand::SelectChatTab(1)
    );
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('['), KeyModifiers::ALT)),
        AppCommand::SelectChatTab(3)
    );
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::ALT)),
        AppCommand::SelectChatTab(2)
    );

    // Switch to tab 3 (empty draft), keeping tab 2's "draft two" saved.
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT)),
        AppCommand::SelectChatTab(3)
    );
    assert_eq!(app.input.text(), "");

    // `:tab ...` commands execute immediately even while the active tab is busy.
    app.apply_event(TuiEvent::Busy {
        circuit: CircuitId::Chat(3),
        busy: true,
    });
    app.input.load_text(":tab work");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        AppCommand::NewChatTab(Some("work".into()))
    );
    app.input.load_text(":tab close");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        AppCommand::CloseChatTab(3)
    );

    // Removing active tab 3 focuses neighbor tab 2 and restores tab 2's draft.
    app.apply_event(TuiEvent::RemoveChatTab { id: 3 });
    assert_eq!(app.active, CircuitId::Chat(2));
    assert_eq!(app.chat_tabs.len(), 2);
    assert_eq!(app.input.text(), "draft two");

    // `:tab prev` / `:tab next` and short aliases (`:t`, `:to`, `:tc`, `:tn`, `:tp`) work too.
    app.input.load_text(":tab prev");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        AppCommand::SelectChatTab(1)
    );
    assert_eq!(app.active, CircuitId::Chat(1));
    app.input.load_text(":tn");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        AppCommand::SelectChatTab(2)
    );
    assert_eq!(app.active, CircuitId::Chat(2));
    app.input.load_text(":tp");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        AppCommand::SelectChatTab(1)
    );
    app.input.load_text(":to");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        AppCommand::NewChatTab(None)
    );
    app.input.load_text(":t review");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        AppCommand::NewChatTab(Some("review".into()))
    );
    app.input.load_text(":tc");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        AppCommand::CloseChatTab(1)
    );
    app.select_chat_tab(2);

    // Alt+W requests closing active tab 2.
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::ALT)),
        AppCommand::CloseChatTab(2)
    );
}

#[test]
fn background_chat_tab_queues_prompts_tracks_unread_and_flushes_pending_independently() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.apply_event(TuiEvent::AddChatTab {
        id: 2,
        title: "second".into(),
        select: false,
    });

    // Queue a follow-up on busy tab 1, then switch to tab 2.
    app.apply_event(TuiEvent::Busy {
        circuit: CircuitId::Chat(1),
        busy: true,
    });
    app.input.load_text("tab 1 followup");
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        AppCommand::None
    );
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT)),
        AppCommand::SelectChatTab(2)
    );
    assert!(app.active_pending_input().is_none());

    // Background tab 1 receives text (unread++) and asks for approval (queued).
    app.apply_event(TuiEvent::Show {
        circuit: CircuitId::Chat(1),
        message: crate::domain::ui_port::Message::Text("done in tab 1".into()),
    });
    assert_eq!(app.buffer(CircuitId::Chat(1)).unread, 1);

    let (tx, rx) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Chat(1),
        request: PromptRequest::Confirm {
            prompt: "Run cargo test?".into(),
            default_yes: true,
            reply: tx,
        },
        global: false,
    });
    assert!(app.active_modal.is_none());
    assert_eq!(
        app.first_queued_background_prompt(),
        Some((CircuitId::Chat(1), "Run cargo test?"))
    );

    // When tab 1 finishes, its queued follow-up flushes even while tab 2 is active.
    app.apply_event(TuiEvent::Busy {
        circuit: CircuitId::Chat(1),
        busy: false,
    });
    assert_eq!(
        app.take_ready_pending_inputs(),
        vec![(CircuitId::Chat(1), "tab 1 followup".into())]
    );

    // Alt+A switches to tab 1 and opens its queued prompt modal.
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT)),
        AppCommand::SelectChatTab(1)
    );
    assert_eq!(app.active, CircuitId::Chat(1));
    assert_eq!(app.buffer(CircuitId::Chat(1)).unread, 0);
    assert!(app.active_modal.is_some());
    app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(rx.recv().unwrap(), Some(true));

    // Round-tripping through CODE mode preserves both chat tabs and active tab 2.
    app.select_chat_tab(2);
    let mut dev_snap = StatusSnapshot::default();
    dev_snap.is_dev = true;
    app.set_status(dev_snap);
    assert_eq!(app.active, CircuitId::Design);
    let mut chat_snap = StatusSnapshot::default();
    chat_snap.is_dev = false;
    chat_snap.chat_tab_titles = vec![(1, "renamed".into()), (2, "second".into())];
    app.set_status(chat_snap);
    assert_eq!(app.active, CircuitId::Chat(2));
    assert_eq!(app.chat_tab(1).unwrap().title, "renamed");
}

#[test]
fn mouse_clicks_chat_tabs_new_tab_button_and_middle_click_close() {
    use crate::ui::tui::view::draw;
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.apply_event(TuiEvent::AddChatTab {
        id: 2,
        title: "work".into(),
        select: false,
    });
    let mut term = Terminal::new(TestBackend::new(110, 24)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();

    assert_eq!(app.regions.chat_tabs.len(), 2);
    let (tab2_id, tab2_rect) = app.regions.chat_tabs[1];
    assert_eq!(tab2_id, 2);
    assert!(tab2_rect.width > 0);
    assert!(app.regions.btn_new_tab.width > 0);

    // Left-click on tab 2 switches to it.
    assert_eq!(
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: tab2_rect.x + 1,
            row: tab2_rect.y,
            modifiers: KeyModifiers::NONE,
        }),
        AppCommand::SelectChatTab(2)
    );
    assert_eq!(app.active, CircuitId::Chat(2));

    // Left-click on [+] requests a new tab.
    assert_eq!(
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: app.regions.btn_new_tab.x + 1,
            row: app.regions.btn_new_tab.y,
            modifiers: KeyModifiers::NONE,
        }),
        AppCommand::NewChatTab(None)
    );

    // Middle-click on tab 2 requests closing it.
    assert_eq!(
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Middle),
            column: tab2_rect.x + 1,
            row: tab2_rect.y,
            modifiers: KeyModifiers::NONE,
        }),
        AppCommand::CloseChatTab(2)
    );
}

#[test]
fn plan_overlay_opens_via_alt_p_or_sidebar_click_scrolls_and_closes() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::layout::Rect;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.is_dev = true;
    app.regions.sidebar = Rect::new(80, 1, 34, 20);
    app.regions.plan_window = Rect::new(5, 2, 100, 20);
    app.plan_overlay_max_scroll = 25;
    app.plan_overlay_page_h = 10;

    // Alt+P toggles overlay on.
    app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::ALT));
    assert!(app.plan_overlay_open);

    // Scrolling keys work while overlay is open.
    app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    assert_eq!(app.plan_overlay_scroll, 1);
    app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    assert_eq!(app.plan_overlay_scroll, 9);
    app.handle_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT));
    assert_eq!(app.plan_overlay_scroll, 25);
    app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
    assert_eq!(app.plan_overlay_scroll, 0);

    // Mouse wheel scrolls overlay, click inside keeps it open, click outside closes it.
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 20,
        row: 10,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.plan_overlay_scroll, 3);
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 20,
        row: 10,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.plan_overlay_open);
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    });
    assert!(!app.plan_overlay_open);

    // Clicking sidebar opens the full plan overlay.
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 85,
        row: 5,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.plan_overlay_open);

    // Esc closes it.
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.plan_overlay_open);

    // Alt+B toggles the synthetic Plan & Backlog sidebar.
    assert!(app.show_progress);
    app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT));
    assert!(!app.show_progress);
}

#[test]
fn apply_display_prefs_initializes_all_buffers_and_preserves_split_across_mode_switches() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.apply_display_prefs(DisplayPrefs {
        show_thinking: false,
        show_tools: false,
        show_progress: false,
        split: true,
        mouse: false,
    });

    assert!(!app.show_thinking);
    assert!(app.fold_tools);
    assert!(!app.show_progress);
    assert!(!app.mouse_enabled);
    // Still in CHAT mode: split view is inactive, but split_pref is remembered.
    assert!(!app.split);
    assert!(app.split_pref);
    for circuit in CircuitId::ALL {
        assert!(
            app.buffer(circuit).default_fold_tools,
            "circuit {circuit:?} must fold new tools by default"
        );
    }

    // Entering CODE mode restores the persisted split preference.
    let mut dev_snap = StatusSnapshot::default();
    dev_snap.is_dev = true;
    app.set_status(dev_snap);
    assert!(app.split);

    // Returning to CHAT mode hides split view while keeping split_pref.
    let mut chat_snap = StatusSnapshot::default();
    chat_snap.is_dev = false;
    app.set_status(chat_snap);
    assert!(!app.split);
    assert!(app.split_pref);
}

#[test]
fn review_tab_hides_when_disabled_and_code_split_filters_it() {
    use crate::domain::config::settings::CodePane;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let mut snap = StatusSnapshot::default();
    snap.is_dev = true;
    snap.reviews_enabled = true;
    snap.code_split = vec![CodePane::Plan, CodePane::Build, CodePane::Review];
    app.set_status(snap.clone());

    app.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::ALT));
    assert_eq!(app.active, CircuitId::Review);
    assert_eq!(
        app.split_panes(130),
        vec![CircuitId::Plan, CircuitId::Build, CircuitId::Review]
    );

    // Disabling reviews hides the Review tab, falls active focus back to Design,
    // ignores Alt+4, cycles across 3 tabs only, and filters Review out of split_panes.
    snap.reviews_enabled = false;
    app.set_status(snap);
    assert_eq!(app.active, CircuitId::Design);
    assert_eq!(
        app.visible_code_tabs(),
        vec![CircuitId::Design, CircuitId::Plan, CircuitId::Build]
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::ALT));
    assert_eq!(app.active, CircuitId::Design);
    app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT));
    app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT));
    assert_eq!(app.active, CircuitId::Design);
    assert_eq!(
        app.split_panes(130),
        vec![CircuitId::Plan, CircuitId::Build]
    );
}

#[test]
fn selection_copy_strips_code_box_borders_padding_and_rejoins_wrapped_code() {
    use crate::base::style::Palette;
    use ratatui::layout::Rect;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let chat = CircuitId::Chat(FIRST_CHAT_TAB);
    let buf = app.buffer_mut(chat);
    buf.stream_start();
    // Width 26 => code box inner_w = 22.
    // Line 3 wraps right after the space in `let msg = "hello world";`
    buf.stream_chunk(StreamChunk::Text(
        "```rust\nfn alpha() {}\n\nlet value = 1234567890 + 42;\n```".into(),
    ));
    buf.stream_end();
    let _ = buf.render_lines(26, 20, &Palette::default(), true, true);
    let total = app.buffer(chat).last_copy_lines.len();
    assert!(total >= 5);

    let sel = TextSelection {
        target: SelectionTarget::Circuit(chat),
        bounds: Rect::new(1, 1, 26, 20),
        start: (0, 0),
        end: (25, total - 1),
        active: true,
        dragging: false,
        drag_edge_dir: 0,
        last_drag_col: 25,
    };
    let copied = app.extract_selection(&sel);
    assert_eq!(
        copied, "fn alpha() {}\n\nlet value = 1234567890 + 42;",
        "copied text must omit borders/padding and preserve blank line & spaces across wrap"
    );
}

#[test]
fn selection_copy_strips_ui_chrome_keeps_markdown_tables_and_tool_timer() {
    use crate::base::style::Palette;
    use crate::domain::ui_port::Message;
    use ratatui::layout::Rect;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let chat = CircuitId::Chat(FIRST_CHAT_TAB);
    {
        let buf = app.buffer_mut(chat);
        buf.push_user("hello from a wrapped user bubble message".into());
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Thinking("internal thought".into()));
        buf.stream_chunk(StreamChunk::Text(
            "> quoted line that wraps cleanly\n---\n| Col | Val |\n| --- | --- |\n| foo | bar |"
                .into(),
        ));
        buf.stream_end();
        buf.push_message(Message::ToolCall {
            name: "bash".into(),
            detail: "echo hi".into(),
        });
        buf.tool_end();
        buf.push_message(Message::HistoryAssistant {
            thinking: String::new(),
            answer: "old archived reply".into(),
            compressed: true,
        });
        let _ = buf.render_lines(28, 22, &Palette::default(), true, true);
    }

    let total = app.buffer(chat).last_copy_lines.len();
    let sel = TextSelection {
        target: SelectionTarget::Circuit(chat),
        bounds: Rect::new(1, 1, 28, 40),
        start: (0, 0),
        end: (27, total - 1),
        active: true,
        dragging: false,
        drag_edge_dir: 0,
        last_drag_col: 27,
    };
    let copied = app.extract_selection(&sel);
    assert!(
        copied.contains("hello from a wrapped user bubble message"),
        "{copied:?}"
    );
    assert!(
        !copied.contains('▎'),
        "user bubble border leaked: {copied:?}"
    );
    assert!(copied.contains("internal thought"), "{copied:?}");
    assert!(
        !copied.contains("Reasoning ("),
        "reasoning header leaked: {copied:?}"
    );
    assert!(
        copied.contains("quoted line that wraps cleanly"),
        "{copied:?}"
    );
    assert!(
        !copied.contains("│ quoted"),
        "blockquote border leaked: {copied:?}"
    );
    // Markdown table stays intact (borders included as part of table content).
    assert!(
        copied.contains("Col │ Val"),
        "table header missing: {copied:?}"
    );
    assert!(
        copied.contains("────┼────"),
        "table divider missing: {copied:?}"
    );
    assert!(
        copied.contains("foo │ bar"),
        "table row missing: {copied:?}"
    );
    // Tool call keeps name + timer, skips UI arrow/icon and detail gutter.
    assert!(
        copied.contains("bash (0.0s)"),
        "tool call + timer missing: {copied:?}"
    );
    assert!(!copied.contains("▾ "), "tool fold arrow leaked: {copied:?}");
    assert!(copied.contains("echo hi"), "{copied:?}");
    assert!(
        !copied.contains("  │ echo"),
        "tool detail gutter leaked: {copied:?}"
    );
    // Compressed history gutter stripped.
    assert!(copied.contains("old archived reply"), "{copied:?}");
    assert!(
        !copied.contains('┆'),
        "compressed gutter leaked: {copied:?}"
    );
}

#[test]
fn viewer_modal_selection_aligns_with_left_margin_and_rejoins_wrapped_lines() {
    use crate::base::style::Palette;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let (tx, _rx) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Chat(FIRST_CHAT_TAB),
        request: PromptRequest::Viewer {
            title: "Help".into(),
            lines: vec![
                "alpha beta gamma delta epsilon zeta eta theta".into(),
                "second line".into(),
            ],
            reply: tx,
        },
        global: true,
    });

    let mut terminal = Terminal::new(TestBackend::new(40, 14)).unwrap();
    terminal
        .draw(|frame| {
            let area = frame.area();
            if let Some(m) = &mut app.active_modal {
                m.render_overlay(frame, area, &Palette::default(), true);
            }
        })
        .unwrap();

    let modal = app.active_modal.as_ref().unwrap();
    let inner = modal.diff_inner_rect().unwrap();
    let copy_lines = modal.diff_copy_lines().unwrap();
    assert!(
        copy_lines.len() >= 3,
        "first line must wrap: {copy_lines:?}"
    );
    // Cell at (inner.x, inner.y) must be the first letter 'a' of "alpha", not the left margin space.
    assert_eq!(
        terminal.backend().buffer()[(inner.x, inner.y)].symbol(),
        "a"
    );

    let sel = TextSelection {
        target: SelectionTarget::DiffModal,
        bounds: Rect::new(inner.x, inner.y, inner.width, inner.height),
        start: (0, 0),
        end: (inner.width as usize - 1, copy_lines.len() - 1),
        active: true,
        dragging: false,
        drag_edge_dir: 0,
        last_drag_col: 0,
    };
    assert_eq!(
        app.extract_selection(&sel),
        "alpha beta gamma delta epsilon zeta eta theta\nsecond line"
    );
}

#[test]
fn vi_normal_colon_command_runs_immediately_even_while_busy_with_pending_input() {
    let mut app = TuiApp::new(EditStyle::Vi, true, true);
    let chat = CircuitId::Chat(FIRST_CHAT_TAB);
    // Simulate an active streaming LLM reply plus an already-queued chat follow-up.
    app.buffer_mut(chat).busy = true;
    app.buffer_mut(chat).stream_start();
    app.queue_active_pending_input("queued chat message".into());
    let palette = crate::base::style::Palette::default();
    let lines_before: Vec<String> = app
        .buffer_mut(chat)
        .render_lines(60, 40, &palette, true, true)
        .iter()
        .map(ToString::to_string)
        .collect();

    // Switch from Vi Insert to Vi Normal via Esc (leaves pending_input intact).
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.input.vi_mode, ViMode::Normal);
    assert_eq!(app.active_pending_input(), Some("queued chat message"));

    // Type `:help` + Enter from Vi Normal mode.
    for ch in [':', 'h', 'e', 'l', 'p'] {
        let cmd = app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        assert_eq!(cmd, AppCommand::None);
    }
    assert!(app.input.is_vi_command());
    let cmd = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(cmd, AppCommand::Command(":help".into()));
    // Pending chat input must remain untouched, and no `:help` entry was pushed to chat.
    assert_eq!(app.active_pending_input(), Some("queued chat message"));
    let lines_after: Vec<String> = app
        .buffer_mut(chat)
        .render_lines(60, 40, &palette, true, true)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(lines_after, lines_before);

    // Esc while typing `:info` cancels only Vi command mode, leaving pending_input intact.
    app.handle_key(KeyEvent::new(KeyCode::Char(':'), KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
    assert!(app.input.is_vi_command());
    let cmd = app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(cmd, AppCommand::None);
    assert!(!app.input.is_vi_command());
    assert_eq!(app.active_pending_input(), Some("queued chat message"));
}

#[test]
fn selection_highlight_skips_code_box_borders_and_padding() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Modifier;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let chat = CircuitId::Chat(FIRST_CHAT_TAB);
    let buf = app.buffer_mut(chat);
    buf.stream_start();
    buf.stream_chunk(StreamChunk::Text("```rust\nlet x = 1;\n```".into()));
    buf.stream_end();

    let mut terminal = Terminal::new(TestBackend::new(60, 18)).unwrap();
    terminal
        .draw(|frame| crate::ui::tui::view::draw(frame, &mut app))
        .unwrap();

    let inner = app.regions.chat_pane_inner_rect;
    let total = app.buffer(chat).last_copy_lines.len();
    app.selection = Some(TextSelection {
        target: SelectionTarget::Circuit(chat),
        bounds: inner,
        start: (0, 0),
        end: (inner.width as usize - 1, total - 1),
        active: true,
        dragging: false,
        drag_edge_dir: 0,
        last_drag_col: 0,
    });

    terminal
        .draw(|frame| crate::ui::tui::view::draw(frame, &mut app))
        .unwrap();

    let screen = terminal.backend().buffer();
    // Top border row (`╭─ rust ──╮`): no cell should be REVERSED.
    for x in inner.x..inner.x + inner.width {
        assert!(
            !screen[(x, inner.y)].modifier.contains(Modifier::REVERSED),
            "top code border cell at x={x} must not be highlighted"
        );
    }
    // Code row (`│ let x = 1;   │`): left `│ ` and trailing padding / right ` │` not REVERSED,
    // while `let x = 1;` IS REVERSED.
    let code_y = inner.y + 1;
    assert!(
        !screen[(inner.x, code_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    assert!(
        !screen[(inner.x + 1, code_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    assert!(
        screen[(inner.x + 2, code_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    assert!(
        !screen[(inner.x + 12, code_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    // Bottom border row (`╰────╯`): no cell should be REVERSED.
    let bot_y = inner.y + 2;
    for x in inner.x..inner.x + inner.width {
        assert!(
            !screen[(x, bot_y)].modifier.contains(Modifier::REVERSED),
            "bottom code border cell at x={x} must not be highlighted"
        );
    }
}

/// Such as a mistake in a configuration file, found by the thread that watches them.
#[test]
fn an_announcement_is_shown_in_the_pane_in_use() {
    use crate::domain::ui_port::Kind;
    for is_dev in [false, true] {
        let mut app = TuiApp::new(EditStyle::Emacs, true, true);
        app.status.is_dev = is_dev;
        let chat = CircuitId::Chat(FIRST_CHAT_TAB);
        let counts = |app: &mut TuiApp| {
            [CircuitId::Design, chat].map(|circuit| {
                let palette = crate::base::style::Palette::default();
                let buffer = app.buffer_mut(circuit);
                buffer.render_lines(80, 40, &palette, false, true).len()
            })
        };
        let before = counts(&mut app);
        app.apply_event(TuiEvent::Announce {
            kind: Kind::Next,
            text: "tui.toml is applied".into(),
        });
        let after = counts(&mut app);
        assert_eq!(after[0] > before[0], is_dev);
        assert_eq!(after[1] > before[1], !is_dev);
    }
}
