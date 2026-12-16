//! Terminal lifecycle management for Ratatui: alternate screen, raw mode, optional
//! mouse capture, clean suspend/resume for external editors, and panic restoration.
use anyhow::Result;
use crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use std::io::{Stdout, Write, stdout};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

static PANIC_HOOK: Once = Once::new();
static IN_ALTERNATE: AtomicBool = AtomicBool::new(false);
static MOUSE_ENABLED: AtomicBool = AtomicBool::new(false);

/// Owns the Ratatui terminal and guarantees restoration on drop or panic.
pub struct TuiTerminal {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    mouse: bool,
    suspended: bool,
    active: bool,
}

impl TuiTerminal {
    pub fn enter(mouse: bool) -> Result<Self> {
        install_panic_hook();
        enter_screen(mouse)?;
        let backend = CrosstermBackend::new(stdout());
        let mut terminal = Terminal::new(backend)?;
        terminal.hide_cursor()?;
        terminal.clear()?;
        Ok(Self {
            terminal,
            mouse,
            suspended: false,
            active: true,
        })
    }

    pub fn terminal_mut(&mut self) -> &mut Terminal<CrosstermBackend<Stdout>> {
        &mut self.terminal
    }

    pub fn mouse_enabled(&self) -> bool {
        self.mouse
    }

    /// Toggles mouse capture at runtime (for switching to full-keyboard mode).
    pub fn set_mouse(&mut self, enabled: bool) -> Result<()> {
        if self.mouse == enabled {
            return Ok(());
        }
        self.mouse = enabled;
        if self.active && !self.suspended {
            let mut out = stdout();
            if enabled {
                execute!(out, EnableMouseCapture)?;
            } else {
                execute!(out, DisableMouseCapture)?;
            }
            MOUSE_ENABLED.store(enabled, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Leaves alternate screen and raw mode so an external editor can use the terminal.
    pub fn suspend(&mut self) -> Result<()> {
        if !self.active || self.suspended {
            return Ok(());
        }
        self.terminal.show_cursor()?;
        leave_screen(self.mouse)?;
        self.suspended = true;
        Ok(())
    }

    /// Re-enters alternate screen and raw mode after the external editor exits.
    pub fn resume(&mut self) -> Result<()> {
        if !self.active || !self.suspended {
            return Ok(());
        }
        enter_screen(self.mouse)?;
        self.terminal.hide_cursor()?;
        self.terminal.clear()?;
        self.suspended = false;
        Ok(())
    }

    pub fn leave(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        if !self.suspended {
            let _ = self.terminal.show_cursor();
            let _ = leave_screen(self.mouse);
        }
    }
}

impl Drop for TuiTerminal {
    fn drop(&mut self) {
        self.leave();
    }
}

fn enter_screen(mouse: bool) -> Result<()> {
    enable_raw_mode()?;
    let mut out = stdout();
    execute!(out, EnterAlternateScreen)?;
    IN_ALTERNATE.store(true, Ordering::SeqCst);
    if mouse {
        execute!(out, EnableMouseCapture)?;
        MOUSE_ENABLED.store(true, Ordering::SeqCst);
    }
    out.flush()?;
    Ok(())
}

fn leave_screen(mouse: bool) -> Result<()> {
    let mut out = stdout();
    if mouse || MOUSE_ENABLED.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, DisableMouseCapture);
    }
    if IN_ALTERNATE.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, LeaveAlternateScreen);
    }
    let _ = disable_raw_mode();
    let _ = out.flush();
    Ok(())
}

fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = leave_screen(MOUSE_ENABLED.load(Ordering::SeqCst));
            previous(info);
        }));
    });
}
