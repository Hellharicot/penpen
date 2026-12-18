mod display;
mod markdown;
mod stream;
mod thinking;

pub use self::display::{print_markdown, render_options};
pub use self::markdown::{MarkdownRender, RenderOptions, WrapJoin, highlight_code_lines};
use self::stream::{markdown_stream, raw_stream};
pub use self::thinking::SplitThinking;

use crate::client::SseEvent;
use crate::config::settings::DisplaySettings;
use crate::config::settings::Shared;
use crate::utils::{AbortSignal, IS_STDOUT_TERMINAL, error_text, pretty_error};

use anyhow::Result;
use tokio::sync::mpsc::UnboundedReceiver;

/// A reply that is not shown: until it is done, as its sender lives as long as its
/// handler, so the channel never closes before.
pub async fn drain_stream(mut rx: UnboundedReceiver<SseEvent>) {
    while let Some(event) = rx.recv().await {
        if matches!(event, SseEvent::Done) {
            break;
        }
    }
}

pub async fn render_stream(
    rx: UnboundedReceiver<SseEvent>,
    display: &Shared<DisplaySettings>,
    abort_signal: AbortSignal,
) -> Result<()> {
    if crate::utils::ui::is_tui() {
        return tui_stream(rx, abort_signal).await;
    }
    if !crate::utils::ui::shows_streams() {
        drain_stream(rx).await;
        return Ok(());
    }
    let show_thinking = display.read().show_thinking;
    let rx = if show_thinking {
        rx
    } else {
        let (tx, rx2) = tokio::sync::mpsc::unbounded_channel();
        let mut rx = rx;
        tokio::spawn(async move {
            let mut split = SplitThinking::default();
            while let Some(event) = rx.recv().await {
                for event in split.split(event) {
                    if !matches!(event, SseEvent::Thinking(_)) && tx.send(event).is_err() {
                        return;
                    }
                }
            }
        });
        rx2
    };
    let ret = if *IS_STDOUT_TERMINAL && display.read().highlight {
        let render_options = render_options(&display.read())?;
        let mut render = MarkdownRender::init(render_options)?;
        markdown_stream(rx, &mut render, &abort_signal).await
    } else {
        raw_stream(rx, &abort_signal).await
    };
    ret.map_err(|err| err.context("Failed to reader stream"))
}

/// Streams every SSE event to the active TUI via `utils::ui`, preserving thinking vs text
/// so the user can inspect or toggle reasoning live on both Design and Build.
async fn tui_stream(
    rx: UnboundedReceiver<SseEvent>,
    abort_signal: AbortSignal,
) -> Result<()> {
    tui_stream_with(
        rx,
        abort_signal,
        crate::utils::ui::stream_start,
        crate::utils::ui::stream_thinking,
        crate::utils::ui::stream_text,
        crate::utils::ui::stream_end,
        |msg| {
            crate::utils::ui::spinner(msg);
        },
    )
    .await
}

async fn tui_stream_with(
    mut rx: UnboundedReceiver<SseEvent>,
    abort_signal: AbortSignal,
    on_start: impl Fn(),
    on_thinking: impl Fn(&str),
    on_text: impl Fn(&str),
    on_end: impl Fn(),
    on_spinner: impl Fn(Option<&str>),
) -> Result<()> {
    on_start();
    on_spinner(Some("Generating"));
    let mut split = SplitThinking::default();
    let mut spinner_active = true;

    loop {
        if abort_signal.aborted() {
            break;
        }
        let next = tokio::select! {
            biased;
            _ = crate::utils::wait_abort_signal(&abort_signal) => None,
            evt = rx.recv() => evt,
        };
        let Some(event) = next else {
            break;
        };
        if spinner_active {
            on_spinner(None);
            spinner_active = false;
        }
        let mut finished = false;
        for part in split.split(event) {
            match part {
                SseEvent::Thinking(text) => on_thinking(&text),
                SseEvent::Text(text) => on_text(&text),
                SseEvent::Done => finished = true,
            }
        }
        if finished {
            break;
        }
    }

    if spinner_active {
        on_spinner(None);
    }
    on_end();
    Ok(())
}

/// The penguin is knocked out first, unless the user stopped what ran.
pub fn render_error(err: anyhow::Error) {
    let text = err.to_string().to_lowercase();
    if text.starts_with("aborted") || text.starts_with("interrupted") {
        crate::utils::mascot::set_mood(crate::utils::mascot::Eye::Annoyed);
    } else {
        crate::utils::mascot::knocked_out();
    }
    let formatted = pretty_error(&err);
    if crate::utils::ui::error(&formatted) {
        return;
    }
    eprintln!("{}", error_text(&formatted));
}

#[cfg(test)]
mod tests {
    use super::tui_stream_with;
    use crate::client::SseEvent;

    use std::cell::RefCell;

    #[tokio::test]
    async fn tui_stream_separates_thinking_and_text_and_clears_spinner() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(SseEvent::Text("<think>plan</think>answer".into()))
            .unwrap();
        tx.send(SseEvent::Done).unwrap();
        let signal = crate::utils::create_abort_signal();

        let log = RefCell::new(Vec::<String>::new());
        tui_stream_with(
            rx,
            signal,
            || log.borrow_mut().push("start".into()),
            |t| log.borrow_mut().push(format!("think:{t}")),
            |t| log.borrow_mut().push(format!("text:{t}")),
            || log.borrow_mut().push("end".into()),
            |m| log.borrow_mut().push(format!("spin:{m:?}")),
        )
        .await
        .unwrap();

        let events = log.into_inner();
        assert_eq!(events.first().map(String::as_str), Some("start"));
        assert!(events.iter().any(|e| e == r#"spin:Some("Generating")"#));
        assert!(events.iter().any(|e| e == "spin:None"));
        assert!(events.iter().any(|e| e == "think:plan"));
        assert!(events.iter().any(|e| e == "text:answer"));
        assert_eq!(events.last().map(String::as_str), Some("end"));
    }
}
