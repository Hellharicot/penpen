use super::super::event::{ChatTabId, CircuitId};
use super::types::{MascotPose, TuiApp};
use crate::ui::mascot;

use std::time::{Duration, Instant};

impl TuiApp {
    pub fn is_mascot_walking(&self) -> bool {
        if self.status.is_dev {
            self.buffer(CircuitId::Design).is_active()
                || self.buffer(CircuitId::Plan).spinner.is_some()
                || self.buffer(CircuitId::Build).spinner.is_some()
                || self.buffer(CircuitId::Review).spinner.is_some()
                || self.status.plan_running
                || self.status.build_running
                || self.status.review_running
        } else {
            self.chat_tabs.iter().any(|t| t.buffer.is_active())
        }
    }

    pub fn is_mascot_asking(&self) -> bool {
        let fg_active = self.buffer(self.submit_target()).is_active();
        self.active_modal.is_some()
            || (!self.queued_prompts.is_empty() && !fg_active)
            || (!self.is_mascot_walking() && mascot::mood() == mascot::Eye::Surprised)
    }

    pub fn note_activity(&mut self, now: Instant) {
        let was_idle =
            now.saturating_duration_since(self.last_activity) >= mascot::IDLE_FIRST_DELAY;
        self.last_activity = now;
        self.next_idle_quip_at = None;
        self.idle.reset_at(self.mascot_offset);
        if was_idle {
            // Waking up from idle triggers PenPen's hop and resets any lingering mood to normal.
            mascot::set_mood(mascot::Eye::Open);
            self.wakeup_since = Some(now);
        }
    }

    pub fn trigger_mascot_speech(&mut self, trigger: mascot::SpeechTrigger, now: Instant) {
        if let Some(text) = mascot::maybe_pick_speech(trigger, self.status.mascot_speech_chance) {
            self.speech = Some(mascot::SpeechBubble::new(text, now));
        }
    }

    pub fn update_mascot_state(&mut self, now: Instant) -> MascotPose {
        if self.speech.as_ref().is_some_and(|s| s.is_expired(now)) {
            self.speech = None;
        }
        if self.is_mascot_asking() {
            self.celebrate_since = None;
            self.wakeup_since = None;
            let eye = self.blink.eye_at(now, mascot::Eye::Open);
            return MascotPose::Asking(eye);
        }
        if self.is_mascot_walking() {
            self.celebrate_since = None;
            self.wakeup_since = None;
            let started_walking = self.walking_since.is_none();
            let since = *self.walking_since.get_or_insert(now);
            if started_walking {
                self.walk.reset_at(now, self.mascot_offset);
                self.trigger_mascot_speech(mascot::SpeechTrigger::Thinking, now);
            }
            let walk_eye = match mascot::mood() {
                mascot::Eye::PokerFace => mascot::Eye::PokerFace,
                _ => self.blink.eye_at(now, mascot::Eye::Open),
            };
            let walked = now.saturating_duration_since(since);
            let frame = self.walk.frame_at(now, walked, walk_eye);
            self.mascot_offset = frame.pos_offset();
            return MascotPose::Walking(frame);
        }
        if let Some(since) = self.walking_since.take() {
            let walked = now.saturating_duration_since(since);
            let mood = mascot::mood();
            if walked >= Duration::from_millis(150)
                && !matches!(
                    mood,
                    mascot::Eye::KnockedOut | mascot::Eye::PokerFace | mascot::Eye::Annoyed
                )
            {
                self.celebrate_style = mascot::CelebrateStyle::random();
                self.celebrate_since = Some(now);
                self.trigger_mascot_speech(mascot::SpeechTrigger::Celebrate, now);
            }
        }
        if let Some(since) = self.celebrate_since {
            let elapsed = now.saturating_duration_since(since);
            if elapsed < mascot::CELEBRATE_DURATION {
                return MascotPose::Celebrate(elapsed);
            }
            self.celebrate_since = None;
        }
        if let Some(since) = self.wakeup_since {
            let elapsed = now.saturating_duration_since(since);
            if elapsed < mascot::WAKEUP_DURATION {
                return MascotPose::WakeUp(elapsed);
            }
            self.wakeup_since = None;
        }
        let idle_elapsed = now.saturating_duration_since(self.last_activity);
        if idle_elapsed >= mascot::IDLE_FIRST_DELAY {
            // Once PenPen settles into idle, clear any prior rest tint so waking returns to normal.
            if mascot::mood() != mascot::Eye::Open {
                mascot::set_mood(mascot::Eye::Open);
            }
            self.idle.sync_offset(self.mascot_offset);
            let blink_eye = self.blink.eye_at(now, mascot::Eye::Open);
            let frame = self.idle.frame_at(now, idle_elapsed, blink_eye);
            self.mascot_offset = frame.pos_offset;
            if frame.action == mascot::IdleAction::Sleep {
                self.speech = None;
                return MascotPose::Idle(frame);
            }
            let due_quip =
                self.speech.is_none() && self.next_idle_quip_at.is_none_or(|due| now >= due);
            if due_quip {
                self.next_idle_quip_at = Some(now + mascot::random_idle_quip_delay());
                self.trigger_mascot_speech(mascot::SpeechTrigger::Idle, now);
            }
            return MascotPose::Idle(frame);
        }
        let mood = mascot::mood();
        let eye = self.blink.eye_at(now, mood);
        MascotPose::Still(eye)
    }

    pub(super) fn record_submitted_entry(&mut self, target: CircuitId, line: &str) {
        self.speech = None;
        if !line.trim_start().starts_with(':') {
            mascot::set_mood(mascot::Eye::Open);
        }
        if self.status.is_dev && target == CircuitId::Design {
            self.active = CircuitId::Design;
        }
        if line.trim_start().starts_with(':') {
            self.buffer_mut(target).push_command(line.to_string());
        } else {
            self.buffer_mut(target).push_user(line.to_string());
        }
    }

    /// Dispatches any queued prompt on the active foreground target once its turn finishes.
    pub fn take_ready_pending_input(&mut self) -> Option<String> {
        let target = self.submit_target();
        if self.buffer(target).is_active() {
            return None;
        }
        let line = self.take_active_pending_input()?;
        self.record_submitted_entry(target, &line);
        self.buffer_mut(target).busy = true;
        Some(line)
    }

    /// Dispatches queued prompts for any idle circuit or chat tab (including background chat tabs).
    pub fn take_ready_pending_inputs(&mut self) -> Vec<(CircuitId, String)> {
        let mut ready = Vec::new();
        if !self.buffers[CircuitId::Design.index()].is_active()
            && let Some(line) = self.pending_input.take()
        {
            self.pending_interrupt_requested = false;
            self.record_submitted_entry(CircuitId::Design, &line);
            self.buffers[CircuitId::Design.index()].busy = true;
            ready.push((CircuitId::Design, line));
        }
        let chat_ready: Vec<(ChatTabId, String)> = self
            .chat_tabs
            .iter_mut()
            .filter_map(|tab| {
                if tab.buffer.is_active() {
                    return None;
                }
                let line = tab.pending_input.take()?;
                tab.pending_interrupt_requested = false;
                Some((tab.id, line))
            })
            .collect();
        for (id, line) in chat_ready {
            let target = CircuitId::Chat(id);
            self.record_submitted_entry(target, &line);
            self.buffer_mut(target).busy = true;
            ready.push((target, line));
        }
        ready
    }
}
