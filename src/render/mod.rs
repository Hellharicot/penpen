mod display;
mod markdown;
mod stream;

pub use self::display::{print_markdown, render_options};
pub use self::markdown::{MarkdownRender, RenderOptions};
use self::stream::{markdown_stream, raw_stream};

use crate::client::SseEvent;
use crate::config::settings::DisplaySettings;
use crate::config::settings::Shared;
use crate::utils::{AbortSignal, IS_STDOUT_TERMINAL, error_text, pretty_error};

use anyhow::Result;
use tokio::sync::mpsc::UnboundedReceiver;

pub async fn render_stream(
    rx: UnboundedReceiver<SseEvent>,
    display: &Shared<DisplaySettings>,
    abort_signal: AbortSignal,
) -> Result<()> {
    let show_thinking = display.read().show_thinking;
    let rx = if show_thinking {
        rx
    } else {
        let (tx, rx2) = tokio::sync::mpsc::unbounded_channel();
        let mut rx = rx;
        tokio::spawn(async move {
            while let Some(evt) = rx.recv().await {
                let evt = match evt {
                    SseEvent::Text(t) => {
                        SseEvent::Text(crate::utils::strip_think_tag(&t).into_owned())
                    }
                    other => other,
                };
                if tx.send(evt).is_err() {
                    break;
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
