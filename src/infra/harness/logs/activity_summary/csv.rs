use super::types::{EXPECTED_COLUMNS, MAX_FIELD_BYTES};
use std::collections::HashMap;
use std::io::BufRead;

pub(super) struct ColumnIndices {
    pub(super) timestamp: usize,
    pub(super) lane: usize,
    pub(super) phase: usize,
    pub(super) subject: usize,
    pub(super) role: usize,
    pub(super) event: usize,
    pub(super) tool: usize,
    pub(super) detail: usize,
    pub(super) model: usize,
    pub(super) input_tokens: usize,
    pub(super) cached_tokens: usize,
    pub(super) output_tokens: usize,
    pub(super) total_tokens: usize,
    pub(super) cost_usd: usize,
    pub(super) max_index: usize,
}

impl ColumnIndices {
    pub(super) fn from_map(map: &HashMap<&str, usize>) -> Option<Self> {
        let mut max_index = 0;
        let mut col = |name: &str| -> Option<usize> {
            let idx = *map.get(name)?;
            if idx > max_index {
                max_index = idx;
            }
            Some(idx)
        };
        let timestamp = col("timestamp")?;
        let lane = col("lane")?;
        let phase = col("phase")?;
        let subject = col("subject")?;
        let role = col("role")?;
        let event = col("event")?;
        let tool = col("tool")?;
        let detail = col("detail")?;
        let model = col("model")?;
        let input_tokens = col("input_tokens")?;
        let cached_tokens = col("cached_tokens")?;
        let output_tokens = col("output_tokens")?;
        let total_tokens = col("total_tokens")?;
        let cost_usd = col("cost_usd")?;
        debug_assert_eq!(EXPECTED_COLUMNS.len(), 14);
        Some(Self {
            timestamp,
            lane,
            phase,
            subject,
            role,
            event,
            tool,
            detail,
            model,
            input_tokens,
            cached_tokens,
            output_tokens,
            total_tokens,
            cost_usd,
            max_index,
        })
    }
}

/// Streaming RFC 4180 CSV parser supporting quoted multiline fields, `""` escapes,
/// and `\r\n`, `\n`, or `\r` line endings without buffering the entire file in memory.
pub(super) struct CsvRecords<R: BufRead> {
    reader: R,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl<R: BufRead> CsvRecords<R> {
    pub(super) fn new(reader: R) -> Self {
        Self {
            reader,
            buf: Vec::new(),
            pos: 0,
            eof: false,
        }
    }

    fn fill(&mut self) -> std::io::Result<bool> {
        if self.pos < self.buf.len() {
            return Ok(true);
        }
        if self.eof {
            return Ok(false);
        }
        self.buf.clear();
        self.pos = 0;
        let chunk = self.reader.fill_buf()?;
        if chunk.is_empty() {
            self.eof = true;
            return Ok(false);
        }
        self.buf.extend_from_slice(chunk);
        let len = chunk.len();
        self.reader.consume(len);
        Ok(true)
    }

    fn peek_byte(&mut self) -> std::io::Result<Option<u8>> {
        if self.fill()? {
            Ok(Some(self.buf[self.pos]))
        } else {
            Ok(None)
        }
    }

    fn next_byte(&mut self) -> std::io::Result<Option<u8>> {
        if self.fill()? {
            let b = self.buf[self.pos];
            self.pos += 1;
            Ok(Some(b))
        } else {
            Ok(None)
        }
    }

    fn read_quoted_field(&mut self) -> std::io::Result<(String, bool, bool)> {
        self.next_byte()?;
        let mut field = Vec::new();
        let mut closed = false;
        let mut malformed = false;
        while let Some(b) = self.next_byte()? {
            if b == b'"' && self.peek_byte()? == Some(b'"') {
                self.next_byte()?;
                push_field_byte(&mut field, b'"', &mut malformed);
                continue;
            }
            if b == b'"' {
                closed = true;
                break;
            }
            push_field_byte(&mut field, b, &mut malformed);
        }
        if !closed {
            malformed = true;
        }
        let value = String::from_utf8_lossy(&field).into_owned();
        let ended_row = match self.peek_byte()? {
            None => true,
            Some(b',') => {
                self.next_byte()?;
                false
            }
            Some(b'\r') => {
                self.next_byte()?;
                if self.peek_byte()? == Some(b'\n') {
                    self.next_byte()?;
                }
                true
            }
            Some(b'\n') => {
                self.next_byte()?;
                true
            }
            Some(_) => {
                malformed = true;
                self.skip_bad_trailing()?
            }
        };
        Ok((value, malformed, ended_row))
    }

    fn skip_bad_trailing(&mut self) -> std::io::Result<bool> {
        while let Some(b) = self.next_byte()? {
            match b {
                b',' => return Ok(false),
                b'\r' => {
                    self.consume_optional_lf()?;
                    return Ok(true);
                }
                b'\n' => return Ok(true),
                _ => {}
            }
        }
        Ok(true)
    }

    fn read_unquoted_field(&mut self) -> std::io::Result<(String, bool, bool)> {
        let mut field = Vec::new();
        let mut ended_row = false;
        let mut malformed = false;
        while let Some(b) = self.peek_byte()? {
            match b {
                b',' => {
                    self.next_byte()?;
                    break;
                }
                b'\r' => {
                    self.next_byte()?;
                    self.consume_optional_lf()?;
                    ended_row = true;
                    break;
                }
                b'\n' => {
                    self.next_byte()?;
                    ended_row = true;
                    break;
                }
                _ => {
                    self.next_byte()?;
                    push_field_byte(&mut field, b, &mut malformed);
                }
            }
        }
        let ended = ended_row || self.peek_byte()?.is_none();
        Ok((
            String::from_utf8_lossy(&field).into_owned(),
            malformed,
            ended,
        ))
    }

    fn consume_optional_lf(&mut self) -> std::io::Result<()> {
        if self.peek_byte()? == Some(b'\n') {
            self.next_byte()?;
        }
        Ok(())
    }

    pub(super) fn next_record(
        &mut self,
    ) -> std::io::Result<Option<std::result::Result<Vec<String>, ()>>> {
        if self.peek_byte()?.is_none() {
            return Ok(None);
        }
        let mut fields = Vec::new();
        let mut malformed = false;
        let mut first_field = true;
        let mut any_quoted = false;

        loop {
            if !first_field && self.peek_byte()?.is_none() {
                fields.push(String::new());
                break;
            }
            first_field = false;
            let (value, field_malformed, ended_row) = if self.peek_byte()? == Some(b'"') {
                any_quoted = true;
                self.read_quoted_field()?
            } else {
                self.read_unquoted_field()?
            };
            fields.push(value);
            malformed |= field_malformed;
            if ended_row {
                break;
            }
        }

        if malformed {
            return Ok(Some(Err(())));
        }
        // Only treat physically blank lines (unquoted single empty field) as empty.
        if !any_quoted && fields.len() == 1 && fields[0].is_empty() {
            return Ok(Some(Ok(Vec::new())));
        }
        Ok(Some(Ok(fields)))
    }
}

fn push_field_byte(field: &mut Vec<u8>, byte: u8, malformed: &mut bool) {
    if field.len() < MAX_FIELD_BYTES {
        field.push(byte);
    } else {
        *malformed = true;
    }
}
