//! What the tests of CODE mode share.

/// Shared by every test that changes the cwd, which belongs to the whole process.
pub static CWD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
