use super::handle::TuiHandle;
use super::scope::{with_chat_tab, with_command_mode};
use super::ui::TuiUi;
use crate::domain::harness::lane::Lane;
use crate::domain::tui_host::LaneProbe;
use crate::domain::ui_port::{Kind, Message, Ui};
use crate::infra::chat::AppContext;
use crate::ui::tui::event::{CircuitId, PromptRequest, StreamChunk, TuiEvent};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedReceiver;

struct HarnessLaneProbe;

impl LaneProbe for HarnessLaneProbe {
    fn current_lane(&self) -> Lane {
        crate::infra::harness::lane::current()
    }

    fn build_in_review(&self) -> bool {
        crate::infra::harness::runtime::lanes::build_in_review()
    }

    fn global_prompts(&self) -> bool {
        crate::infra::harness::runtime::lanes::global_prompts()
    }
}

fn harness_channel() -> (TuiHandle, UnboundedReceiver<TuiEvent>) {
    TuiHandle::channel_with_probe(Arc::new(HarnessLaneProbe))
}

#[test]
fn tui_ui_routes_messages_and_prompts_with_circuit_tag() {
    let (handle, mut rx) = TuiHandle::channel();
    let ui = TuiUi::new(handle);
    assert!(ui.is_tui());

    ui.show(Message::Note(Kind::Done, "ready".into()));
    match rx.try_recv().unwrap() {
        TuiEvent::Show { circuit, message } => {
            assert_eq!(circuit, CircuitId::Design);
            assert_eq!(message, Message::Note(Kind::Done, "ready".into()));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let ui_clone = ui.clone();
    let waiter = std::thread::spawn(move || ui_clone.confirm("Commit?", true));
    match rx.blocking_recv().unwrap() {
        TuiEvent::Prompt {
            circuit,
            request:
                PromptRequest::Confirm {
                    prompt,
                    default_yes,
                    reply,
                },
            global,
        } => {
            assert!(!global);
            assert_eq!(circuit, CircuitId::Design);
            assert_eq!(prompt, "Commit?");
            assert!(default_yes);
            reply.send(Some(true)).unwrap();
        }
        other => panic!("unexpected event: {other:?}"),
    }
    assert_eq!(waiter.join().unwrap(), Some(true));
}

#[test]
fn tui_ui_tags_build_lane_events_as_build_circuit() {
    let (handle, mut rx) = harness_channel();
    let ui = TuiUi::new(handle);
    let thread = crate::infra::harness::runtime::lanes::spawn_build(
        &AppContext::default(),
        move |_| async move {
            assert!(ui.shows_streams());
            ui.show(Message::Text("from build".into()));
            ui.stream_thinking("pondering");
            let picked = tokio::task::spawn_blocking(move || {
                ui.choose("Run oracle?", &["Refuse".into(), "Allow".into()])
            })
            .await
            .unwrap();
            assert_eq!(picked, Some(1));
        },
    )
    .unwrap();

    match rx.blocking_recv().unwrap() {
        TuiEvent::Show { circuit, message } => {
            assert_eq!(circuit, CircuitId::Build);
            assert_eq!(message, Message::Text("from build".into()));
        }
        other => panic!("unexpected event: {other:?}"),
    }
    match rx.blocking_recv().unwrap() {
        TuiEvent::StreamChunk { circuit, chunk } => {
            assert_eq!(circuit, CircuitId::Build);
            assert_eq!(chunk, StreamChunk::Thinking("pondering".into()));
        }
        other => panic!("unexpected event: {other:?}"),
    }
    match rx.blocking_recv().unwrap() {
        TuiEvent::Prompt {
            circuit,
            request: PromptRequest::Choose { reply, .. },
            global,
        } => {
            assert_eq!(circuit, CircuitId::Build);
            assert!(!global);
            reply.send(Some(1)).unwrap();
        }
        other => panic!("unexpected event: {other:?}"),
    }
    thread.join().unwrap();
}

#[test]
fn cancelled_prompt_unblocks_caller_with_none() {
    let (handle, mut rx) = TuiHandle::channel();
    let ui = TuiUi::new(handle);
    let waiter = std::thread::spawn(move || ui.choose("Pick?", &["a".into(), "b".into()]));
    match rx.blocking_recv().unwrap() {
        TuiEvent::Prompt { request, .. } => request.cancel(),
        other => panic!("unexpected event: {other:?}"),
    }
    assert_eq!(waiter.join().unwrap(), None);
}

fn handle_next_suspend(rx: &mut tokio::sync::mpsc::UnboundedReceiver<TuiEvent>) -> bool {
    if let Some(TuiEvent::Suspend { ready, resume }) = rx.blocking_recv() {
        ready.send(()).unwrap();
        resume.recv().unwrap();
        return true;
    }
    false
}

#[test]
fn suspend_for_hands_off_and_resumes_even_on_panic() {
    let (handle, mut rx) = TuiHandle::channel();
    let responder = std::thread::spawn(move || {
        let mut resumed = 0;
        for _ in 0..2 {
            resumed += usize::from(handle_next_suspend(&mut rx));
        }
        resumed
    });

    let value = handle.suspend_for(|| 42);
    assert_eq!(value, 42);

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        handle.suspend_for(|| panic!("editor failed"));
    }));
    assert!(panicked.is_err());
    assert_eq!(responder.join().unwrap(), 2);
}

#[test]
fn tui_ui_tags_plan_lane_events_steps_and_prompt_cancellation() {
    let (handle, mut rx) = harness_channel();
    let ui = TuiUi::new(handle);
    let ui_clone = ui.clone();
    let thread = crate::infra::harness::runtime::lanes::spawn_plan(
        &AppContext::default(),
        move |_| async move {
            ui_clone.show(Message::Text("from plan".into()));
            assert!(ui_clone.step("I-1: auditing specs"));
            ui_clone.cancel_plan_prompts();
        },
    )
    .unwrap();
    thread.join().unwrap();

    match rx.blocking_recv().unwrap() {
        TuiEvent::Show { circuit, message } => {
            assert_eq!(circuit, CircuitId::Plan);
            assert_eq!(message, Message::Text("from plan".into()));
        }
        other => panic!("unexpected event: {other:?}"),
    }
    match rx.blocking_recv().unwrap() {
        TuiEvent::Step { circuit, text } => {
            assert_eq!(circuit, CircuitId::Plan);
            assert_eq!(text, "I-1: auditing specs");
        }
        other => panic!("unexpected event: {other:?}"),
    }
    match rx.blocking_recv().unwrap() {
        TuiEvent::CancelPrompts { circuit } => {
            assert_eq!(circuit, CircuitId::Plan);
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn tui_ui_routes_chat_tab_events_independently_of_code_lanes() {
    let (handle, mut rx) = TuiHandle::channel();
    let ui = TuiUi::new(handle);

    assert_eq!(ui.handle.current_circuit(), CircuitId::Design);
    with_chat_tab(2, || {
        assert_eq!(ui.handle.current_circuit(), CircuitId::Chat(2));
        ui.show(Message::Text("hello tab 2".into()));
        with_chat_tab(5, || {
            assert_eq!(ui.handle.current_circuit(), CircuitId::Chat(5));
            ui.stream_text("chunk 5");
        });
        assert_eq!(ui.handle.current_circuit(), CircuitId::Chat(2));
    });
    assert_eq!(ui.handle.current_circuit(), CircuitId::Design);

    assert!(matches!(
        rx.try_recv().unwrap(),
        TuiEvent::Show {
            circuit: CircuitId::Chat(2),
            ..
        }
    ));
    assert!(matches!(
        rx.try_recv().unwrap(),
        TuiEvent::StreamChunk {
            circuit: CircuitId::Chat(5),
            ..
        }
    ));
}

#[test]
fn tui_ui_routes_build_lane_between_exec_and_review_by_pilot() {
    let (handle, mut rx) = harness_channel();
    let ui = TuiUi::new(handle);
    let ui_clone = ui.clone();
    let thread = crate::infra::harness::runtime::lanes::spawn_build(
        &AppContext::default(),
        move |ctx| async move {
            crate::infra::harness::runtime::pilot::set_dev_pilot(&ctx, "PenBuild");
            ui_clone.show(Message::Text("from exec".into()));
            crate::infra::harness::runtime::pilot::set_dev_pilot(&ctx, "PenCare");
            ui_clone.show(Message::Text("from review".into()));
            crate::infra::harness::runtime::pilot::set_dev_pilot(&ctx, "PenTest");
            ui_clone.step("testing E2E");
            crate::infra::harness::runtime::pilot::set_dev_pilot(&ctx, "PenBuild");
            ui_clone.cancel_build_prompts();
        },
    )
    .unwrap();
    thread.join().unwrap();

    assert!(matches!(
        rx.blocking_recv().unwrap(),
        TuiEvent::Show {
            circuit: CircuitId::Build,
            ..
        }
    ));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        TuiEvent::Show {
            circuit: CircuitId::Review,
            ..
        }
    ));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        TuiEvent::Step {
            circuit: CircuitId::Review,
            ..
        }
    ));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        TuiEvent::CancelPrompts {
            circuit: CircuitId::Build
        }
    ));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        TuiEvent::CancelPrompts {
            circuit: CircuitId::Review
        }
    ));
}

#[test]
fn tui_ui_tags_global_prompts_across_spawn_blocking() {
    let (handle, mut rx) = harness_channel();
    let ui = TuiUi::new(handle);
    let thread = crate::infra::harness::runtime::lanes::spawn_build(
        &AppContext::default(),
        move |_| async move {
            let _global = crate::infra::harness::runtime::lanes::global_prompts_guard();
            let picked = tokio::task::spawn_blocking(move || {
                ui.choose(
                    "Work finished",
                    &["Merge".into(), "Discard and quit".into()],
                )
            })
            .await
            .unwrap();
            assert_eq!(picked, Some(0));
        },
    )
    .unwrap();

    match rx.blocking_recv().unwrap() {
        TuiEvent::Prompt {
            circuit,
            request: PromptRequest::Choose { reply, .. },
            global,
        } => {
            assert_eq!(circuit, CircuitId::Build);
            assert!(global);
            reply.send(Some(0)).unwrap();
        }
        other => panic!("unexpected event: {other:?}"),
    }
    thread.join().unwrap();
}

#[test]
fn command_mode_routes_notes_and_errors_to_notice_and_marks_prompts_global() {
    let (handle, mut rx) = TuiHandle::channel();
    let ui = TuiUi::new(handle);
    let ui_clone = ui.clone();

    let t = std::thread::spawn(move || {
        with_command_mode(|| {
            ui_clone.show(Message::Note(
                crate::domain::ui_port::Kind::Done,
                "Model set.".into(),
            ));
            ui_clone.error("Unknown command.");
            ui_clone.start_line();
            assert!(ui_clone.show_window("Help", &["line 1".into()]));
        });
    });

    assert!(matches!(
        rx.blocking_recv().unwrap(),
        TuiEvent::Notice(ref s) if s == "Model set."
    ));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        TuiEvent::Notice(ref s) if s.contains("Unknown command.")
    ));
    match rx.blocking_recv().unwrap() {
        TuiEvent::Prompt {
            request: PromptRequest::Viewer { title, reply, .. },
            global,
            ..
        } => {
            assert_eq!(title, "Help");
            assert!(global, "command windows must open globally over any tab");
            reply.send(Some(())).unwrap();
        }
        other => panic!("unexpected event (start_line must be suppressed): {other:?}"),
    }
    t.join().unwrap();
}
