//! Reads what a step prints for its test summaries, on its way to where it goes: a filter
//! such as `| tail`, or `>/dev/null`, would hide them.
use super::test_count::{Lines, TestCount};

use anyhow::{Context, Result};

use std::io::{ErrorKind, PipeReader, PipeWriter, Read, Write, pipe};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

pub(super) struct Watch {
    count: Arc<Mutex<TestCount>>,
    /// One for each stream. Says whether it was read to its end.
    streams: Vec<mpsc::Receiver<bool>>,
}

impl Watch {
    /// `is_chain`: see [`TestCount`].
    pub(super) fn new(is_chain: bool) -> Self {
        Self {
            count: Arc::new(Mutex::new(TestCount::new(is_chain))),
            streams: vec![],
        }
    }

    /// Returns where the step writes, for what then goes to `destination`, if anywhere.
    pub(super) fn stream(&mut self, destination: Option<PipeWriter>) -> Result<PipeWriter> {
        let (reader, writer) = pipe().context("Unable to create a pipe")?;
        let (done, stream_done) = mpsc::channel();
        let count = self.count.clone();
        thread::spawn(move || {
            let _ = done.send(pass_on(reader, destination, &count));
        });
        self.streams.push(stream_done);
        Ok(writer)
    }

    /// Whether tests were to run and none did, once the step has exited. Not judged when
    /// something still holds its output after `grace`.
    pub(super) fn has_no_test(self, grace: Duration) -> bool {
        let mut is_whole = true;
        for stream in &self.streams {
            is_whole &= stream.recv_timeout(grace) == Ok(true);
        }
        is_whole
            && self
                .count
                .lock()
                .unwrap_or_else(|v| v.into_inner())
                .has_no_test()
    }
}

/// Returns whether all was read. It stops when `destination` is closed, as the step would
/// then fail to write too.
fn pass_on(
    mut reader: PipeReader,
    mut destination: Option<PipeWriter>,
    count: &Mutex<TestCount>,
) -> bool {
    let mut lines = Lines::default();
    let add = |seen| count.lock().unwrap_or_else(|v| v.into_inner()).add(seen);
    let mut buffer = [0; 8192];
    loop {
        let len = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(len) => len,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return false,
        };
        lines.push(&buffer[..len], add);
        if let Some(to) = &mut destination
            && to.write_all(&buffer[..len]).is_err()
        {
            return false;
        }
    }
    lines.end(add);
    true
}
