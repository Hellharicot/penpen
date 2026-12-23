use crate::chat::{Conversation, Role, RoleLike};
use crate::domain::client::FunctionDeclaration;
use crate::infra::tools::web_search::{WEB_SEARCH, describe_web_search};

impl Conversation {
    /// What the role asks for, among what is installed and built in.
    pub fn select_functions(&self, role: &Role) -> Vec<FunctionDeclaration> {
        let Some(use_tools) = role.use_tools() else {
            return vec![];
        };
        let tools = self.tool_registry.read();
        let mut functions = tools.select(&use_tools);
        if !tools.functions.is_own(WEB_SEARCH) {
            describe_web_search(&mut functions, &self.settings.search.read());
        }
        functions
    }
}
