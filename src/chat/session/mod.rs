//! A conversation kept across messages: its messages, role, usage, and how it is saved.
//! Each file adds one concern to `Session`.

mod display;

pub(crate) use crate::domain::session::compress::{
    SESSION_STATE_CLOSE_TAG, SESSION_STATE_OPEN_TAG, extract_session_state_block,
};
pub use crate::domain::session::messages::Exchange;
pub(crate) use crate::domain::session::messages::mask_old_tool_outputs;
pub use crate::domain::session::state::{QuitKind, Session};
pub(crate) use crate::domain::session::usage::SOME_WITHOUT_PRICE;
pub(crate) use crate::infra::storage::session::{
    QuitAction, SessionQuitPlan, check_session_name, dated_name,
};
