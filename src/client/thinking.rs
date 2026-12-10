//! Renders a model's reasoning as a `<think>` block ahead of its answer.
use anyhow::Result;

const OPEN: &str = "<think>\n";
const CLOSE: &str = "\n</think>\n\n";

pub type Sink<'a> = &'a mut dyn FnMut(&str) -> Result<()>;

/// Opens and closes the block as reasoning and answer text arrive in pieces.
#[derive(Debug, Default)]
pub struct ThinkingBlock {
    is_open: bool,
}

impl ThinkingBlock {
    pub fn thinking(&mut self, text: &str, out: Sink) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        if !self.is_open {
            out(OPEN)?;
            self.is_open = true;
        }
        out(text)
    }

    pub fn text(&mut self, text: &str, out: Sink) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.close(out)?;
        out(text)
    }

    pub fn close(&mut self, out: Sink) -> Result<()> {
        if self.is_open {
            out(CLOSE)?;
            self.is_open = false;
        }
        Ok(())
    }
}

pub fn with_thinking(thinking: Option<&str>, text: &str) -> String {
    match thinking {
        Some(thinking) => format!("{OPEN}{thinking}{CLOSE}{text}"),
        None => text.to_string(),
    }
}
