//! The symbols of the interface, so that they mean the same everywhere. From Nerd Fonts, which
//! the terminal must use: https://www.nerdfonts.com

pub const OK: char = '\u{f00c}';
pub const FAILED: char = '\u{f00d}';
pub const WARNING: char = '\u{f071}';
pub const PAUSED: char = '\u{f04c}';
/// What is going to happen.
pub const NEXT: char = '\u{f061}';
/// What takes some time.
pub const WORKING: char = '\u{f013}';
/// Waiting or in-progress timer (nf-fa-hourglass_half).
pub const HOURGLASS: char = '\u{f252}';
/// Elapsed duration (nf-fa-clock_o).
pub const CLOCK: char = '\u{f017}';
/// Compressed / archived history (nf-fa-archive).
pub const ARCHIVE: char = '\u{f187}';
/// Attached file / paperclip (nf-fa-paperclip).
pub const ATTACH: char = '\u{f0c6}';

pub const CURRENT: char = '\u{f111}';
pub const AVAILABLE: char = '\u{f10c}';

/// What a model can do. `TOOLS` is also for a tool that is used.
pub const IMAGES: char = '\u{f06e}';
pub const REASONING: char = '\u{f0eb}';
pub const TOOLS: char = '\u{f0ad}';

/// Of the menus.
pub const ACCEPT: char = OK;
pub const REFUSE: char = FAILED;
pub const COMMENT: char = '\u{f075}';
pub const DIFF: char = '\u{f440}';
pub const COMMIT: char = '\u{f417}';
pub const MERGE: char = '\u{f419}';
pub const READ: char = '\u{f02d}';
pub const DELETE: char = '\u{f1f8}';
pub const EDIT: char = '\u{f040}';
pub const PRIVACY: char = '\u{f023}';
