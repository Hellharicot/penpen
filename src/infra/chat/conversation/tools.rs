use crate::domain::client::FunctionDeclaration;
use crate::domain::conversation::role::{Role, RoleLike};
use crate::infra::chat::Conversation;

impl Conversation {
    /// What the role asks for, among what is installed and built in.
    pub fn select_functions(&self, role: &Role) -> Vec<FunctionDeclaration> {
        let Some(use_tools) = role.use_tools() else {
            return vec![];
        };
        let tools = self.tool_registry.read();
        let mut functions = tools.select(&use_tools);
        self.tool_runtime.describe_builtin_tools(
            &mut functions,
            &|name| tools.functions.is_own(name),
            &self.settings.search.read(),
        );
        functions
    }
}
