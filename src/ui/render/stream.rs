use super::display::{print_markdown, render_options};
use super::markdown::MarkdownRender;
use crate::base::{AbortSignal, IS_STDOUT_TERMINAL, dimmed_text};
use crate::domain::client::{SplitThinking, SseEvent};
use crate::domain::config::settings::{DisplaySettings, Shared};
use crate::domain::ui_port;
use crate::ui::mascot;
use crate::ui::spinner::spawn_spinner;
use crate::ui::terminal::poll_abort_signal;

use anyhow::Result;
use crossterm::{
    cursor, queue, style,
    terminal::{self, disable_raw_mode, enable_raw_mode},
};
use std::{
    io::{self, Stdout, Write, stdout},
    time::{Duration, Instant},
};
use textwrap::core::display_width;
use tokio::sync::mpsc::UnboundedReceiver;

#[derive(Debug, Clone, Copy)]
pub struct TerminalRenderer;

#[async_trait::async_trait]
impl crate::chat::ReplyRenderer for TerminalRenderer {
    fn print_markdown(&self, settings: &DisplaySettings, text: &str) -> Result<()> {
        print_markdown(settings, text)
    }

    async fn render_stream(
        &self,
        rx: UnboundedReceiver<SseEvent>,
        display: &Shared<DisplaySettings>,
        abort_signal: AbortSignal,
    ) -> Result<()> {
        render_stream(rx, display, abort_signal).await
    }
}

pub async fn render_stream(
    rx: UnboundedReceiver<SseEvent>,
    display: &Shared<DisplaySettings>,
    abort_signal: AbortSignal,
) -> Result<()> {
    if ui_port::is_tui() {
        return tui_stream(rx, abort_signal).await;
    }
    if !ui_port::shows_streams() {
        let mut rx = rx;
        while let Some(event) = rx.recv().await {
            if matches!(event, SseEvent::Done) {
                break;
            }
        }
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
async fn tui_stream(rx: UnboundedReceiver<SseEvent>, abort_signal: AbortSignal) -> Result<()> {
    tui_stream_with(
        rx,
        abort_signal,
        ui_port::stream_start,
        ui_port::stream_thinking,
        ui_port::stream_text,
        ui_port::stream_end,
        |msg| {
            ui_port::spinner(msg);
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
            _ = crate::base::wait_abort_signal(&abort_signal) => None,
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

pub async fn markdown_stream(
    rx: UnboundedReceiver<SseEvent>,
    render: &mut MarkdownRender,
    abort_signal: &AbortSignal,
) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();

    let ret = markdown_stream_inner(rx, render, abort_signal, &mut stdout).await;

    disable_raw_mode()?;

    if ret.is_err() {
        println!();
    }
    ret
}

pub async fn raw_stream(
    mut rx: UnboundedReceiver<SseEvent>,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let mut spinner = Some(spawn_spinner("Generating"));

    loop {
        if abort_signal.aborted() {
            break;
        }
        if let Some(evt) = rx.recv().await {
            if let Some(spinner) = spinner.take() {
                spinner.stop();
            }

            match evt {
                SseEvent::Text(text) | SseEvent::Thinking(text) => {
                    print!("{text}");
                    stdout().flush()?;
                }
                SseEvent::Done => {
                    break;
                }
            }
        }
    }
    if let Some(spinner) = spinner.take() {
        spinner.stop();
    }
    Ok(())
}

/// Each complete line is rendered once. The line still arriving is shown as it is, then
/// replaced by its rendering: the rows it took are known from its width, so the terminal is
/// never asked where its cursor is.
async fn markdown_stream_inner(
    mut rx: UnboundedReceiver<SseEvent>,
    render: &mut MarkdownRender,
    abort_signal: &AbortSignal,
    writer: &mut Stdout,
) -> Result<()> {
    let mut buffer = String::new();
    let mut shown_rows: u16 = 0;
    let columns = terminal::size()?.0.max(1);
    let mut spinner = Some(spawn_spinner("Generating"));
    // PenPen follows the reply while it arrives, and blinks now and then.
    let started = Instant::now();
    let face = || match mascot::is_shown() {
        true => mascot::face(started.elapsed()),
        false => String::new(),
    };
    let mut shown_face = String::new();

    'outer: loop {
        if abort_signal.aborted() {
            break;
        }
        let events = gather_events(&mut rx).await;
        if events.is_empty() && spinner.is_none() && face() != shown_face {
            // Only its eye changed.
            erase(writer, shown_rows)?;
            shown_face = face();
            shown_rows = print_arriving(writer, &buffer, &shown_face, columns)?;
            writer.flush()?;
        }
        for reply_event in events {
            if let Some(spinner) = spinner.take() {
                spinner.stop();
            }
            let is_done = matches!(reply_event, SseEvent::Done);
            if let SseEvent::Text(text) = reply_event {
                buffer.push_str(&text);
            }
            erase(writer, shown_rows)?;
            while let Some(end) = buffer.find('\n') {
                let line: String = buffer.drain(..=end).collect();
                for rendered in render.render_line(line.trim_end_matches(['\n', '\r'])) {
                    queue!(writer, style::Print(raw_lines(&rendered)))?;
                }
            }
            if is_done {
                if !buffer.is_empty() {
                    for rendered in render.render_line(&buffer) {
                        queue!(writer, style::Print(raw_lines(&rendered)))?;
                    }
                }
                for rendered in render.flush() {
                    queue!(writer, style::Print(raw_lines(&rendered)))?;
                }
                writer.flush()?;
                shown_rows = 0;
                break 'outer;
            }
            shown_face = face();
            shown_rows = print_arriving(writer, &buffer, &shown_face, columns)?;
            writer.flush()?;
        }
        if poll_abort_signal(abort_signal)? {
            break;
        }
    }
    if let Some(spinner) = spinner.take() {
        spinner.stop();
    }
    if shown_rows > 0 {
        // Stopped: what arrived stays, without PenPen.
        erase(writer, shown_rows)?;
        queue!(writer, style::Print(&buffer))?;
        writer.flush()?;
    }
    Ok(())
}

/// The line still arriving, as it is, with PenPen after it. Returns the rows it takes.
fn print_arriving(writer: &mut Stdout, buffer: &str, face: &str, columns: u16) -> Result<u16> {
    let face = match (face.is_empty(), buffer.is_empty()) {
        (true, _) => String::new(),
        (false, true) => face.to_string(),
        (false, false) => format!(" {face}"),
    };
    queue!(
        writer,
        style::Print(buffer),
        style::Print(dimmed_text(&face))
    )?;
    Ok(need_rows(&format!("{buffer}{face}"), columns))
}

/// Removes the line that was still arriving.
fn erase(writer: &mut Stdout, rows: u16) -> Result<()> {
    if rows == 0 {
        return Ok(());
    }
    queue!(writer, cursor::MoveToColumn(0))?;
    if rows > 1 {
        queue!(writer, cursor::MoveUp(rows - 1))?;
    }
    queue!(writer, terminal::Clear(terminal::ClearType::FromCursorDown))?;
    Ok(())
}

async fn gather_events(rx: &mut UnboundedReceiver<SseEvent>) -> Vec<SseEvent> {
    let mut texts = vec![];
    let mut done = false;
    tokio::select! {
        _ = async {
            while let Some(reply_event) = rx.recv().await {
                match reply_event {
                    SseEvent::Text(v) | SseEvent::Thinking(v) => texts.push(v),
                    SseEvent::Done => {
                        done = true;
                        break;
                    }
                }
            }
        } => {}
        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
    };
    let mut events = vec![];
    if !texts.is_empty() {
        events.push(SseEvent::Text(texts.join("")))
    }
    if done {
        events.push(SseEvent::Done)
    }
    events
}

/// The rows that `text` takes on the screen: none when it is empty.
fn need_rows(text: &str, columns: u16) -> u16 {
    let width = display_width(text) as u16;
    width.div_ceil(columns).max(u16::from(!text.is_empty()))
}

/// In raw mode, a new line also goes back to the first column.
fn raw_lines(text: &str) -> String {
    format!("{}\r\n", text.replace('\n', "\r\n"))
}

#[cfg(test)]
mod tests {
    use super::{need_rows, raw_lines, tui_stream_with};
    use crate::domain::client::SseEvent;

    use std::cell::RefCell;

    #[test]
    fn the_line_still_arriving_takes_the_rows_of_its_width() {
        assert_eq!(need_rows("", 80), 0);
        assert_eq!(need_rows("abc", 80), 1);
        assert_eq!(need_rows(&"x".repeat(80), 80), 1);
        assert_eq!(need_rows(&"x".repeat(81), 80), 2);
        assert_eq!(raw_lines("a\nb"), "a\r\nb\r\n");
    }

    #[tokio::test]
    async fn tui_stream_separates_thinking_and_text_and_clears_spinner() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(SseEvent::Text("<think>plan</think>answer".into()))
            .unwrap();
        tx.send(SseEvent::Done).unwrap();
        let signal = crate::base::create_abort_signal();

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
