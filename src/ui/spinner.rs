use super::mascot::{self, STEP};
use crate::base::IS_STDOUT_TERMINAL;
use crate::base::abort_signal::AbortSignal;
use crate::domain::ui_port;

use anyhow::Result;
use crossterm::{cursor, queue, style, terminal};
use std::{
    io::{Write, stdout},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::mpsc::{self, UnboundedReceiver},
    time::interval,
};

/// One line: the penguin waiting, or a spinner when it is off.
#[derive(Debug, Default)]
pub struct SpinnerInner {
    index: usize,
    message: String,
    /// When the penguin started to wait.
    walking_since: Option<Instant>,
}

impl SpinnerInner {
    const DATA: [&'static str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

    fn step(&mut self) -> Result<()> {
        if ui_port::is_tui() {
            return Ok(());
        }
        if !*IS_STDOUT_TERMINAL || self.message.is_empty() {
            return Ok(());
        }
        if mascot::is_shown() {
            return self.walk();
        }
        let mut writer = stdout();
        let frame = Self::DATA[self.index % Self::DATA.len()];
        let dots = ".".repeat((self.index / 5) % 4);
        let line = format!("{frame}{}{:<3}", self.message, dots);
        queue!(writer, cursor::MoveToColumn(0), style::Print(line),)?;
        if self.index == 0 {
            queue!(writer, cursor::Hide)?;
        }
        writer.flush()?;
        self.index += 1;
        Ok(())
    }

    /// The penguin's head, on the line of the message.
    fn walk(&mut self) -> Result<()> {
        let mut writer = stdout();
        let since = *self.walking_since.get_or_insert_with(Instant::now);
        let step = (since.elapsed().as_millis() / STEP.as_millis()) as usize;
        let text = format!("{}{:<3}", self.message.trim_start(), ".".repeat(step % 4));
        let line = mascot::waiting(since.elapsed(), &text);
        let clear = terminal::Clear(terminal::ClearType::CurrentLine);
        queue!(
            writer,
            cursor::Hide,
            cursor::MoveToColumn(0),
            clear,
            style::Print(line)
        )?;
        writer.flush()?;
        Ok(())
    }

    fn set_message(&mut self, message: String) -> Result<()> {
        if ui_port::is_tui() {
            self.message = message.clone();
            let text = (!message.is_empty()).then_some(message.as_str());
            ui_port::spinner(text);
            return Ok(());
        }
        self.clear_message()?;
        if !message.is_empty() {
            self.message = format!(" {message}");
        }
        Ok(())
    }

    fn clear_message(&mut self) -> Result<()> {
        if ui_port::is_tui() {
            if !self.message.is_empty() {
                self.message.clear();
                ui_port::spinner(None);
            }
            return Ok(());
        }
        if !*IS_STDOUT_TERMINAL || self.message.is_empty() {
            return Ok(());
        }
        self.message.clear();
        self.walking_since = None;
        let mut writer = stdout();
        queue!(
            writer,
            cursor::MoveToColumn(0),
            terminal::Clear(terminal::ClearType::FromCursorDown),
            cursor::Show
        )?;
        writer.flush()?;
        Ok(())
    }
}

#[derive(Clone)]
pub struct Spinner(mpsc::UnboundedSender<SpinnerEvent>);

impl Spinner {
    pub fn create(message: &str) -> (Self, UnboundedReceiver<SpinnerEvent>) {
        let (tx, spinner_rx) = mpsc::unbounded_channel();
        let spinner = Spinner(tx);
        let _ = spinner.set_message(message.to_string());
        (spinner, spinner_rx)
    }

    pub fn set_message(&self, message: String) -> Result<()> {
        self.0.send(SpinnerEvent::SetMessage(message))?;
        std::thread::sleep(Duration::from_millis(10));
        Ok(())
    }

    pub fn stop(&self) {
        let _ = self.0.send(SpinnerEvent::Stop);
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub enum SpinnerEvent {
    SetMessage(String),
    Stop,
}

pub fn spawn_spinner(message: &str) -> Spinner {
    let (spinner, mut spinner_rx) = Spinner::create(message);
    tokio::spawn(async move {
        let mut spinner = SpinnerInner::default();
        let mut interval = interval(Duration::from_millis(50));
        loop {
            tokio::select! {
                evt = spinner_rx.recv() => {
                    if let Some(evt) = evt {
                        match evt {
                            SpinnerEvent::SetMessage(message) => {
                                spinner.set_message(message)?;
                            }
                            SpinnerEvent::Stop => {
                                spinner.clear_message()?;
                                break;
                            }
                        }

                    }
                }
                _ = interval.tick() => {
                    let _ = spinner.step();
                }
            }
        }
        Ok::<(), anyhow::Error>(())
    });
    spinner
}

struct TerminalSpinnerGuard {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for TerminalSpinnerGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Starts a terminal spinner on a background OS thread that also polls `abort_signal`.
/// Dropping the returned guard stops the thread and clears the spinner line synchronously.
pub(crate) fn start_terminal_spinner(
    message: &str,
    abort_signal: AbortSignal,
    poll_abort: fn(&AbortSignal) -> Result<bool>,
) -> Box<dyn Send> {
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let message = message.to_string();
    let handle = std::thread::spawn(move || {
        let mut spinner = SpinnerInner::default();
        if let Err(err) = spinner.set_message(message) {
            log::warn!("Failed to start terminal spinner: {err}");
            return;
        }
        while !thread_stop.load(Ordering::Relaxed) && !abort_signal.aborted() {
            match poll_abort(&abort_signal) {
                Ok(true) => break,
                Ok(false) => {}
                Err(err) => {
                    log::warn!("Failed to poll terminal abort signal: {err}");
                    break;
                }
            }
            if let Err(err) = spinner.step() {
                log::warn!("Failed to draw terminal spinner: {err}");
                break;
            }
        }
        if let Err(err) = spinner.clear_message() {
            log::warn!("Failed to clear terminal spinner: {err}");
        }
    });
    Box::new(TerminalSpinnerGuard {
        stop,
        handle: Some(handle),
    })
}
