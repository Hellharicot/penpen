mod display;
mod markdown;
mod stream;
mod thinking;

pub use self::display::{print_markdown, render_options};
pub use self::markdown::{MarkdownRender, RenderOptions};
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

/// The penguin is knocked out first, unless the user stopped what ran.
pub fn render_error(err: anyhow::Error) {
    let text = err.to_string().to_lowercase();
    if !text.starts_with("aborted") && !text.starts_with("interrupted") {
        crate::utils::mascot::knocked_out();
    }
    eprintln!("{}", error_text(&pretty_error(&err)));
}
