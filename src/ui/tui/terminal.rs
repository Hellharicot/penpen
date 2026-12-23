//! Terminal lifecycle management for Ratatui: alternate screen, raw mode, optional
//! mouse capture, clean suspend/resume for external editors, and panic restoration.
use anyhow::Result;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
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
static OSC11_PROBED: Once = Once::new();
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
    OSC11_PROBED.call_once(probe_terminal_bg_osc11);
    let mut out = stdout();
    execute!(out, EnterAlternateScreen, EnableBracketedPaste)?;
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
    let _ = execute!(out, DisableBracketedPaste);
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

/// Queries the terminal background color once via OSC 11 (`\x1b]11;?\x07`) while raw mode is
/// active and before mouse capture starts. Never blocks longer than 60ms.
fn probe_terminal_bg_osc11() {
    #[cfg(unix)]
    if *crate::base::NO_COLOR {
        return;
    }
    #[cfg(unix)]
    {
        if let Some(rgb) = query_osc11_unix() {
            crate::base::style::set_detected_terminal_bg(rgb);
        }
    }
}

#[cfg(unix)]
#[expect(unsafe_code, reason = "queries terminal background via libc poll/read")]
fn query_osc11_unix() -> Option<(u8, u8, u8)> {
    use std::time::{Duration, Instant};

    let mut out = stdout();
    if out.write_all(b"\x1b]11;?\x07").is_err() || out.flush().is_err() {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(60);
    let mut buf = Vec::with_capacity(64);
    let mut chunk = [0u8; 64];
    while Instant::now() < deadline && buf.len() < 128 {
        let remaining_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 60) as libc::c_int;
        let mut pfd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, remaining_ms) };
        if rc <= 0 || (pfd.revents & libc::POLLIN) == 0 {
            break;
        }
        let n = unsafe { libc::read(libc::STDIN_FILENO, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n <= 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n as usize]);
        if buf.contains(&0x07) || buf.windows(2).any(|w| w == b"\x1b\\") {
            break;
        }
    }
    parse_osc11_response(&buf)
}

/// Parses an OSC 11 reply (`\x1b]11;rgb:RRRR/GGGG/BBBB\x07` or ST-terminated) into 8-bit RGB.
pub(crate) fn parse_osc11_response(bytes: &[u8]) -> Option<(u8, u8, u8)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let idx = text.find("11;rgb:")?;
    let rest = &text[idx + "11;rgb:".len()..];
    let end = rest.find(['\x07', '\x1b']).unwrap_or(rest.len());
    let body = &rest[..end];
    let mut parts = body.split('/');
    let r = parse_osc_channel(parts.next()?)?;
    let g = parse_osc_channel(parts.next()?)?;
    let b = parse_osc_channel(parts.next()?)?;
    Some((r, g, b))
}

fn parse_osc_channel(hex: &str) -> Option<u8> {
    if hex.is_empty() || hex.len() > 4 {
        return None;
    }
    let val = u16::from_str_radix(hex, 16).ok()?;
    Some(match hex.len() {
        1 => (val * 17) as u8,
        2 => val as u8,
        3 => (val >> 4) as u8,
        4 => (val >> 8) as u8,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::parse_osc11_response;

    #[test]
    fn parses_osc11_bel_and_st_responses() {
        assert_eq!(
            parse_osc11_response(b"\x1b]11;rgb:1e1e/1e1e/2e2e\x07"),
            Some((0x1e, 0x1e, 0x2e))
        );
        assert_eq!(
            parse_osc11_response(b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\"),
            Some((0xff, 0xff, 0xff))
        );
        assert_eq!(
            parse_osc11_response(b"noise\x1b]11;rgb:28/2c/34\x07"),
            Some((0x28, 0x2c, 0x34))
        );
        assert_eq!(
            parse_osc11_response(b"\x1b]11;rgb:f/0/8\x07"),
            Some((0xff, 0x00, 0x88))
        );
        assert_eq!(parse_osc11_response(b"not-osc"), None);
    }
}
