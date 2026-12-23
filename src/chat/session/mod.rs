//! A conversation kept across messages: its messages, role, usage, and how it is saved.
//! Each file adds one concern to `Session`.

mod compress;
mod display;
mod messages;
mod role;
mod state;
mod storage;
mod usage;

pub use self::messages::Exchange;
pub use self::state::Session;

pub(in crate::chat) use self::compress::{
    SESSION_STATE_CLOSE_TAG, SESSION_STATE_OPEN_TAG, extract_session_state_block,
};
pub(crate) use self::messages::mask_old_tool_outputs;
pub(crate) use self::storage::{QuitAction, QuitKind, SessionQuitPlan};
pub(in crate::chat) use self::storage::{check_session_name, dated_name};
pub(in crate::chat) use self::usage::SOME_WITHOUT_PRICE;
