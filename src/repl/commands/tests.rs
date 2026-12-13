
#[tokio::test]
async fn test_code_command_enters_code_mode() {
    use crate::chat::{AppContext, StateFlags};
    use crate::config::WorkingMode;

    // Create a minimal config
    let mut config = AppContext::default();
    config.conversation.write().working_mode = WorkingMode::Repl;
    
    let invocation = Invocation {
        config: config.clone(),
        abort_signal: crate::utils::AbortSignal::default(),
        name: ":code".to_string(),
        args: None,
    };
    
    // Execute the :code command
    let flow = dev::dev(invocation).await;
    assert!(flow.is_ok(), "dev command should execute successfully");
    
    // Verify that working mode is now Dev
    let working_mode = config.conversation.read().working_mode;
    assert_eq!(working_mode, WorkingMode::Dev, "working mode should be Dev after :code command");
}

#[test]
fn test_dev_command_is_unknown() {
    use super::find_command;
    
    // Verify that :dev is not found in the command table
    assert!(find_command(":dev", None).is_none(), ":dev must be an unknown command");
}

#[test]
fn test_code_command_is_registered() {
    use super::find;
    
    // Verify that :code command exists
    let code_cmd = find(":code");
    assert_eq!(code_cmd.name, ":code");
    assert!(matches!(code_cmd.handler, Handler::Async(_)));
}

#[test]
fn test_chat_command_in_code_mode() {
    use crate::chat::{AppContext, StateFlags};
    use crate::config::WorkingMode;
    
    let mut config = AppContext::default();
    config.conversation.write().working_mode = WorkingMode::Dev;
    
    let invocation = Invocation {
        config: config.clone(),
        abort_signal: crate::utils::AbortSignal::default(),
        name: ":chat".to_string(),
        args: None,
    };
    
    // Execute the :chat command
    let result = dev::chat(&invocation);
    assert!(result.is_ok(), ":chat command should execute successfully");
    
    // Verify that working mode is now Repl
    let working_mode = config.conversation.read().working_mode;
    assert_eq!(working_mode, WorkingMode::Repl, "working mode should be Repl after :chat command");
}
