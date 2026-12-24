use std::collections::VecDeque;
use std::io::{PipeReader, Read};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

/// Reads while the command runs: it would block once the pipe is full.
pub(super) fn collect_output(
    mut reader: PipeReader,
    max_chars: usize,
) -> (Arc<Mutex<Output>>, mpsc::Receiver<()>) {
    let output = Arc::new(Mutex::new(Output::new(max_chars)));
    let (done, output_done) = mpsc::channel();
    let shared = output.clone();
    thread::spawn(move || {
        let mut buffer = [0; 8192];
        while let Ok(len @ 1..) = reader.read(&mut buffer) {
            shared.lock().unwrap().push(&buffer[..len]);
        }
        let _ = done.send(());
    });
    (output, output_done)
}

/// The start and the end of the output: test runners print their summary last.
pub(super) struct Output {
    start: Vec<u8>,
    end: VecDeque<u8>,
    omitted: usize,
    half: usize,
}

impl Output {
    fn new(max: usize) -> Self {
        Self {
            start: vec![],
            end: VecDeque::new(),
            omitted: 0,
            half: max.div_ceil(2),
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let free = self.half - self.start.len();
        let (start, rest) = bytes.split_at(free.min(bytes.len()));
        self.start.extend(start);
        self.end.extend(rest);
        let excess = self.end.len().saturating_sub(self.half);
        self.end.drain(..excess);
        self.omitted += excess;
    }

    pub(super) fn text(&self) -> String {
        let end: Vec<u8> = self.end.iter().copied().collect();
        if self.omitted == 0 {
            return String::from_utf8_lossy(&[&self.start[..], &end].concat()).into_owned();
        }
        format!(
            "{}\n\n[TRUNCATED: {} bytes omitted here]\n\n{}",
            String::from_utf8_lossy(&self.start),
            self.omitted,
            String::from_utf8_lossy(&end)
        )
    }
}
