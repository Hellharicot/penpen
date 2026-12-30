//! The agent a session talks with.
use super::state::Session;
use crate::base::convert_option_string;
use crate::domain::client::Model;
use crate::domain::conversation::role::{Role, RoleLike};

impl Session {
    pub fn set_role(&mut self, role: Role) {
        self.model_id = role.model().id();
        self.temperature = role.temperature();
        self.top_p = role.top_p();
        self.use_tools = role.use_tools();
        self.compress_threshold = role.compress_threshold();
        self.compress_keep_last = role.compress_keep_last();
        self.compress_merge = role.compress_merge();
        self.model = role.model().clone();
        self.role_name = convert_option_string(role.name());
        self.role_prompt = role.prompt().to_string();
        self.dirty = true;
        self.update_tokens();
    }

    pub fn clear_role(&mut self) {
        self.role_name = None;
        self.role_prompt.clear();
        self.compress_threshold = None;
        self.compress_keep_last = None;
        self.compress_merge = None;
    }
}

impl RoleLike for Session {
    /// Builds a `Role` from the session's stored `role_prompt` (which is `#[serde(skip)]`)
    /// without re-interpolating variables; `Role::parse` still trims surrounding whitespace.
    fn to_role(&self) -> Role {
        let role_name = self.role_name.as_deref().unwrap_or_default();
        let mut role = Role::parse(role_name, &self.role_prompt);
        role.sync(self);
        role.set_compress_threshold(self.compress_threshold);
        role.set_compress_keep_last(self.compress_keep_last);
        role.set_compress_merge(self.compress_merge);
        role
    }

    fn model(&self) -> &Model {
        &self.model
    }

    fn temperature(&self) -> Option<f64> {
        self.temperature
    }

    fn top_p(&self) -> Option<f64> {
        self.top_p
    }

    fn use_tools(&self) -> Option<String> {
        self.use_tools.clone()
    }

    fn set_model(&mut self, model: Model) {
        // `:set reasoning` changes a clone of the model, whose id stays the same.
        if self.model().id() != model.id() || self.model().reasoning() != model.reasoning() {
            self.model_id = model.id();
            self.model = model;
            self.dirty = true;
            self.update_tokens();
        }
    }

    fn set_temperature(&mut self, value: Option<f64>) {
        if self.temperature != value {
            self.temperature = value;
            self.dirty = true;
        }
    }

    fn set_top_p(&mut self, value: Option<f64>) {
        if self.top_p != value {
            self.top_p = value;
            self.dirty = true;
        }
    }

    fn set_use_tools(&mut self, value: Option<String>) {
        if self.use_tools != value {
            self.use_tools = value;
            self.dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Session;
    use crate::domain::conversation::role::RoleLike;

    #[test]
    fn role_prompt_is_skipped_on_load_and_not_reinterpolated_by_to_role() {
        let saved = r#"{"model": "openai:gpt-4o", "agent": "legacy", "role_prompt": "cwd={{__cwd__}} now={{__now__}}", "messages": []}"#;
        let mut session: Session = serde_json::from_str(saved).unwrap();
        assert_eq!(session.role_prompt, "");

        session.role_prompt = "  literal {{__cwd__}} {{__now__}}  ".into();
        let role = session.to_role();
        assert_eq!(role.name(), "legacy");
        assert_eq!(role.prompt(), "literal {{__cwd__}} {{__now__}}");
    }
}
