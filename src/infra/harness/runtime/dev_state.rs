//! What the harness remembers in DEV mode, kept in the conversation through
//! `chat::DevMode`. Only meaningful in `WorkingMode::Dev`; its aggregate usage is persisted.
use crate::domain::conversation::dev_mode::DevMode;
use crate::domain::conversation::usage::TokenUsage;
use crate::domain::session::state::Session;
use crate::infra::chat::{AppContext, Conversation};
use crate::infra::harness::board::state::phase_session_name;
use crate::infra::harness::board::state::pilot_phase;
use crate::infra::harness::sandbox::tester::TesterCopy;

use anyhow::Result;
use parking_lot::{Mutex, MutexGuard};

use std::any::Any;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

/// Serializes usage writes with feature retirement, so a close can roll back on error.
static USAGE_WRITE: Mutex<()> = Mutex::new(());

/// Keeps old lane clones retired until the close succeeds. Dropping it on error reactivates them.
pub struct UsageRetirement {
    generation: Arc<AtomicU64>,
    _write: MutexGuard<'static, ()>,
    committed: bool,
}

impl UsageRetirement {
    pub fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for UsageRetirement {
    fn drop(&mut self) {
        if !self.committed {
            self.generation.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DevState {
    /// Active pilot of the current phase (e.g. `_specifier`), exposed to the prompt.
    pub pilot: Option<String>,
    /// API parameters of the active pilot, from `code.agents` in `config.yaml`.
    pub pilot_model: Option<String>,
    pub pilot_reasoning: Option<serde_json::Value>,
    pub pilot_temperature: Option<f64>,
    pub pilot_top_p: Option<f64>,
    /// Tokens, cost and requests across all agents of both lanes, reset with a new blackboard.
    pub usage: Arc<Mutex<TokenUsage>>,
    /// Where the aggregate is saved, independently of the optional debug activity log.
    pub usage_dir: Option<PathBuf>,
    /// Clones from an older feature must not add their late requests to a reset total.
    usage_generation: Arc<AtomicU64>,
    generation: u64,
    /// Persistent session of the current phase's pilot. `save_session` is forced to
    /// `false`, so it never reaches `sessions/` and stays invisible to `:session`.
    pub pilot_session: Option<Session>,

    /// Only during the turn of `_tester`.
    pub tester_copy: Option<Arc<TesterCopy>>,
    /// The pilot that `pilot_session` belongs to.
    pub pilot_session_owner: Option<String>,
    /// Sessions of the sub-agents of the current phase, by role, and by task for those that
    /// work on one. Stored in `pilot_sessions/<phase>/`, never in `sessions/`.
    pub subagent_sessions: HashMap<String, Session>,
}

impl DevState {
    /// Snapshot of the feature's cumulative token usage across both lanes.
    pub fn usage_snapshot(&self) -> TokenUsage {
        self.usage.lock().clone()
    }

    /// Stops every clone of this feature from writing, without clearing its archived total.
    fn retire_usage(&self) -> UsageRetirement {
        let write = USAGE_WRITE.lock();
        let _usage = self.usage.lock();
        self.usage_generation.fetch_add(1, Ordering::AcqRel);
        UsageRetirement {
            generation: Arc::clone(&self.usage_generation),
            _write: write,
            committed: false,
        }
    }

    /// Resets the cumulative usage to zero (shared across both lanes).
    pub fn reset_usage(&mut self) -> Result<()> {
        let _write = USAGE_WRITE.lock();
        let mut usage = self.usage.lock();
        if let Some(dir) = self.usage_dir.as_deref() {
            crate::infra::harness::workspace::usage::clear(dir)?;
        }
        *usage = TokenUsage::default();
        self.generation = self.usage_generation.fetch_add(1, Ordering::AcqRel) + 1;
        Ok(())
    }

    /// No pilot API parameters apply outside its turn.
    pub fn clear_pilot(&mut self) {
        self.pilot = None;
        self.pilot_model = None;
        self.pilot_reasoning = None;
        self.pilot_temperature = None;
        self.pilot_top_p = None;
    }

    /// Another pilot would go on as the one whose system prompt the session holds.
    pub fn forget_session_of_other_pilots(&mut self, pilot: &str) {
        if self.pilot_session_owner.as_deref() != Some(pilot) {
            self.pilot_session = None;
            self.pilot_session_owner = Some(pilot.to_string());
        }
    }
}

impl DevMode for DevState {
    fn prompt_variables(&self) -> Vec<(&'static str, String)> {
        let mut variables = vec![("round", self.usage.lock().requests.to_string())];
        if let Some(pilot) = self.pilot.clone() {
            // Prompts show the tokens next to the session: here, that of the pilot.
            let session = pilot_phase(&pilot).and_then(phase_session_name);
            variables.push(("code_pilot", pilot));
            variables.extend(session.map(|v| ("session", v.to_string())));
        }
        variables
    }

    fn model_id(&self) -> Option<&str> {
        self.pilot_model.as_deref()
    }

    fn reasoning(&self) -> Option<&serde_json::Value> {
        self.pilot_reasoning.as_ref()
    }

    fn usage(&self) -> TokenUsage {
        self.usage_snapshot()
    }

    fn rounds(&self) -> u64 {
        self.usage.lock().requests
    }

    fn record_usage(&mut self, spent: &TokenUsage) {
        let _write = USAGE_WRITE.lock();
        let mut usage = self.usage.lock();
        if self.generation != self.usage_generation.load(Ordering::Acquire) {
            return;
        }
        usage.add(spent);
        if let Some(dir) = self.usage_dir.as_deref()
            && let Err(err) = crate::infra::harness::workspace::usage::save(dir, &usage)
        {
            log::warn!("Could not save CODE usage: {err:#}");
        }
    }

    /// The caps and approvals of a pilot are those of CODE mode. The totals stay.
    fn leave(&mut self) {
        self.clear_pilot();
    }

    fn clone_box(&self) -> Box<dyn DevMode> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

static NO_STATE: LazyLock<DevState> = LazyLock::new(DevState::default);

/// The harness's state in this conversation; empty if the harness never wrote any.
pub fn dev_state(conversation: &Conversation) -> &DevState {
    let state = conversation.dev.as_ref();
    let state = state.and_then(|v| v.as_any().downcast_ref::<DevState>());
    state.unwrap_or(&NO_STATE)
}

/// Invalidates all lane clones before their feature is archived and a new blackboard is created.
pub fn retire_usage(config: &AppContext) -> UsageRetirement {
    dev_state(&config.conversation.read()).retire_usage()
}

/// The harness's state in this conversation, created on first use.
pub fn dev_state_mut(conversation: &mut Conversation) -> &mut DevState {
    let is_ours = conversation
        .dev
        .as_ref()
        .is_some_and(|v| v.as_any().is::<DevState>());
    if !is_ours {
        conversation.dev = Some(Box::new(DevState::default()));
    }
    let state = conversation.dev.as_mut().unwrap().as_any_mut();
    state.downcast_mut::<DevState>().unwrap()
}

#[cfg(test)]
mod tests {
    use super::{DevMode, DevState, Session};

    #[test]
    fn the_prompt_shows_the_session_of_the_pilot() {
        let mut state = DevState::default();
        state.usage.lock().requests = 3;
        let variables = state.prompt_variables();
        assert!(variables.contains(&("round", "3".to_string())));
        state.pilot = Some("_lead".to_string());
        let variables = state.prompt_variables();
        assert!(variables.contains(&("session", "exec".to_string())));
    }

    #[test]
    fn a_chat_after_code_mode_has_no_pilot() {
        let mut conversation = crate::infra::chat::Conversation::default();
        conversation.working_mode = crate::domain::config::WorkingMode::Dev;
        super::dev_state_mut(&mut conversation).pilot = Some("_specifier".to_string());
        conversation
            .set_working_mode(crate::domain::config::WorkingMode::Repl)
            .unwrap();
        assert_eq!(super::dev_state(&conversation).pilot, None);
    }

    #[test]
    fn a_pilot_never_takes_over_the_session_of_another() {
        let mut state = DevState::default();
        state.forget_session_of_other_pilots("_reviewer");
        state.pilot_session = Some(Session::default());
        state.forget_session_of_other_pilots("_reviewer");
        assert!(state.pilot_session.is_some());
        state.forget_session_of_other_pilots("_specifier");
        assert!(state.pilot_session.is_none());
    }

    fn usage_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-dev-usage-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn spent() -> crate::domain::conversation::usage::TokenUsage {
        crate::domain::conversation::usage::TokenUsage {
            input_tokens: 10,
            output_tokens: 2,
            cached_tokens: 4,
            cost_usd: 0.25,
            requests: 1,
            has_unknown_cost: false,
        }
    }

    #[test]
    fn usage_is_saved_without_an_activity_log_and_reset_clears_it() {
        let dir = usage_dir("round-trip");
        let mut state = DevState {
            usage_dir: Some(dir.clone()),
            ..DevState::default()
        };
        state.record_usage(&spent());
        state.record_usage(&spent());
        assert_eq!(
            crate::infra::harness::workspace::usage::load(&dir).unwrap(),
            Some(state.usage_snapshot())
        );
        assert!(!dir.join("logs.csv").exists());

        state.reset_usage().unwrap();
        assert_eq!(state.usage_snapshot(), Default::default());
        assert_eq!(
            crate::infra::harness::workspace::usage::load(&dir).unwrap(),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_lanes_cannot_overwrite_a_newer_usage_snapshot() {
        let dir = usage_dir("concurrent");
        let mut state = DevState {
            usage_dir: Some(dir.clone()),
            ..DevState::default()
        };
        let mut other = state.clone();
        let handle = std::thread::spawn(move || {
            for _ in 0..10 {
                other.record_usage(&spent());
            }
        });
        for _ in 0..10 {
            state.record_usage(&spent());
        }
        handle.join().unwrap();
        assert_eq!(state.usage_snapshot().requests, 20);
        assert_eq!(
            crate::infra::harness::workspace::usage::load(&dir).unwrap(),
            Some(state.usage_snapshot())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_late_clone_from_an_old_feature_cannot_repopulate_usage() {
        let dir = usage_dir("generation");
        let mut state = DevState {
            usage_dir: Some(dir.clone()),
            ..DevState::default()
        };
        state.record_usage(&spent());
        let mut late = state.clone();
        state.reset_usage().unwrap();

        late.record_usage(&spent());
        assert_eq!(state.usage_snapshot(), Default::default());
        assert_eq!(
            crate::infra::harness::workspace::usage::load(&dir).unwrap(),
            None
        );

        state.record_usage(&spent());
        assert_eq!(state.usage_snapshot().requests, 1);
        assert_eq!(
            crate::infra::harness::workspace::usage::load(&dir).unwrap(),
            Some(state.usage_snapshot())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retiring_a_feature_waits_for_saves_and_rejects_late_clone_writes() {
        let dir = usage_dir("retire");
        let mut state = DevState {
            usage_dir: Some(dir.clone()),
            ..DevState::default()
        };
        state.record_usage(&spent());
        let saved = state.usage_snapshot();
        let mut late = state.clone();

        state.retire_usage().commit();
        late.record_usage(&spent());
        assert_eq!(state.usage_snapshot(), saved);
        assert_eq!(
            crate::infra::harness::workspace::usage::load(&dir).unwrap(),
            Some(saved)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_persistent_reset_keeps_the_memory_total_and_reports_the_error() {
        let dir = usage_dir("reset-error");
        let mut state = DevState {
            usage_dir: Some(dir.clone()),
            ..DevState::default()
        };
        state.usage.lock().add(&spent());
        std::fs::create_dir_all(dir.join(crate::infra::harness::workspace::usage::USAGE_FILE))
            .unwrap();
        assert!(state.reset_usage().is_err());
        assert_eq!(state.usage_snapshot().requests, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
