//! Telling the reasoning of a reply from its answer while it arrives.
use super::stream_handler::SseEvent;

const OPEN: &str = "<think>";
const CLOSE: &str = "</think>";

/// Gives as `Thinking`, without tags, what providers send as reasoning and the `<think>` block
/// that some models start their answer with, however it is cut into pieces.
#[derive(Debug, Default)]
pub struct SplitThinking {
    part: Part,
    /// What cannot be told yet.
    held: String,
}

#[derive(Debug, Default, Clone, Copy)]
enum Part {
    /// It may still open with a block.
    #[default]
    Start,
    Block,
    /// The blank lines after a block go with it.
    AfterBlock,
    Answer,
}

impl SplitThinking {
    pub fn split(&mut self, event: SseEvent) -> Vec<SseEvent> {
        let mut events = vec![];
        match event {
            // The tags come as pieces of their own.
            SseEvent::Thinking(text) if [OPEN, CLOSE].contains(&text.trim()) => {}
            SseEvent::Thinking(text) => events.push(SseEvent::Thinking(text)),
            SseEvent::Text(text) => self.text(&text, &mut events),
            SseEvent::Done => {
                let held = std::mem::take(&mut self.held);
                if !held.is_empty() {
                    events.push(match self.part {
                        // A block that never closed, as when the reply was stopped.
                        Part::Block => SseEvent::Thinking(held),
                        _ => SseEvent::Text(held),
                    });
                }
                events.push(SseEvent::Done);
            }
        }
        events
    }

    fn text(&mut self, piece: &str, events: &mut Vec<SseEvent>) {
        let mut text = std::mem::take(&mut self.held) + piece;
        loop {
            let next = match self.part {
                Part::Start => self.step_start(text),
                Part::Block => self.step_block(text, events),
                Part::AfterBlock => self.step_after_block(text),
                Part::Answer if !text.is_empty() => {
                    events.push(SseEvent::Text(text));
                    None
                }
                Part::Answer => None,
            };
            let Some(rest) = next else { return };
            text = rest;
        }
    }

    fn step_start(&mut self, text: String) -> Option<String> {
        let start = text.trim_start();
        if let Some(rest) = start.strip_prefix(OPEN) {
            self.part = Part::Block;
            return Some(rest.to_string());
        }
        if OPEN.starts_with(start) {
            self.held = text;
            return None;
        }
        self.part = Part::Answer;
        Some(text)
    }

    fn step_block(&mut self, text: String, events: &mut Vec<SseEvent>) -> Option<String> {
        let (thought, rest) = match text.split_once(CLOSE) {
            Some((thought, rest)) => (thought, Some(rest)),
            None => {
                // The end may be the start of `</think>`.
                let mut ends = (1..CLOSE.len()).rev().map(|len| &CLOSE[..len]);
                let end = ends.find(|v| text.ends_with(v)).unwrap_or_default();
                self.held = end.to_string();
                (&text[..text.len() - end.len()], None)
            }
        };
        if !thought.is_empty() {
            events.push(SseEvent::Thinking(thought.to_string()));
        }
        let rest = rest?;
        self.part = Part::AfterBlock;
        Some(rest.to_string())
    }

    fn step_after_block(&mut self, text: String) -> Option<String> {
        let trimmed = text.trim_start().to_string();
        if trimmed.is_empty() {
            return None;
        }
        self.part = Part::Answer;
        Some(trimmed)
    }
}

#[cfg(test)]
mod tests {
    use super::super::stream_handler::SseEvent;
    use super::SplitThinking;

    /// The answer, then the reasoning.
    fn parts(events: Vec<SseEvent>) -> (String, String) {
        let mut split = SplitThinking::default();
        let (mut answer, mut thought) = (String::new(), String::new());
        for event in events.into_iter().chain([SseEvent::Done]) {
            record_events(split.split(event), &mut answer, &mut thought);
        }
        (answer, thought)
    }

    fn record_events(events: Vec<SseEvent>, answer: &mut String, thought: &mut String) {
        for event in events {
            match event {
                SseEvent::Text(v) => *answer += &v,
                SseEvent::Thinking(v) => *thought += &v,
                SseEvent::Done => {}
            }
        }
    }

    #[test]
    fn a_block_is_told_wherever_it_is_cut() {
        for (reply, answer, thought) in [
            (
                "<think>\nsecret\n</think>\n\nanswer",
                "answer",
                "\nsecret\n",
            ),
            (" \n<think>é </thin </think>réponse", "réponse", "é </thin "),
            ("<think>never closed </thi", "", "never closed </thi"),
            ("<think></think>a <think> b", "a <think> b", ""),
            ("Use <think> tags", "Use <think> tags", ""),
            ("  indented", "  indented", ""),
            ("<thinking> is a word", "<thinking> is a word", ""),
            ("<thi", "<thi", ""),
            ("", "", ""),
        ] {
            let chars: Vec<char> = reply.chars().collect();
            for size in 1..=chars.len().max(1) {
                let pieces = chars
                    .chunks(size)
                    .map(|v| SseEvent::Text(v.iter().collect()));
                let found = parts(pieces.collect());
                assert_eq!(
                    found,
                    (answer.into(), thought.into()),
                    "{reply:?} by {size}"
                );
            }
        }
    }

    #[test]
    fn reasoning_of_the_provider_is_told_also_after_text() {
        let events = vec![
            SseEvent::Thinking("<think>\n".into()),
            SseEvent::Thinking("first".into()),
            SseEvent::Thinking("\n</think>\n\n".into()),
            SseEvent::Text("one ".into()),
            SseEvent::Thinking("second".into()),
            SseEvent::Text("two".into()),
        ];
        assert_eq!(parts(events), ("one two".into(), "firstsecond".into()));
    }
}
