use super::types::{EditStyle, InputAction, InputBox, ViMode};
use crate::domain::commands::completion::CompletionCandidate;
use crate::domain::conversation::state_flags::StateFlags;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

#[test]
fn emacs_editing_history_and_submit() {
    let mut input = InputBox::new(EditStyle::Emacs);
    for c in "hello world".chars() {
        input.handle_key(key(KeyCode::Char(c)), StateFlags::empty());
    }
    input.handle_key(ctrl('w'), StateFlags::empty());
    assert_eq!(input.text(), "hello ");
    let action = input.handle_key(key(KeyCode::Enter), StateFlags::empty());
    assert_eq!(action, InputAction::Submit("hello ".into()));
    assert!(input.is_empty());

    // History recall
    input.handle_key(key(KeyCode::Up), StateFlags::empty());
    assert_eq!(input.text(), "hello ");
    assert_eq!(
        input.handle_key(ctrl('d'), StateFlags::empty()),
        InputAction::None
    );
    input.clear();
    assert_eq!(
        input.handle_key(ctrl('d'), StateFlags::empty()),
        InputAction::Quit
    );
}

#[test]
fn vi_normal_and_insert_modes() {
    let mut input = InputBox::new(EditStyle::Vi);
    assert_eq!(input.vi_mode, ViMode::Insert);
    for c in "abc def".chars() {
        input.handle_key(key(KeyCode::Char(c)), StateFlags::empty());
    }
    input.handle_key(key(KeyCode::Esc), StateFlags::empty());
    assert_eq!(input.vi_mode, ViMode::Normal);
    input.handle_key(key(KeyCode::Char('0')), StateFlags::empty());
    input.handle_key(key(KeyCode::Char('D')), StateFlags::empty());
    assert_eq!(input.text(), "");
    input.handle_key(key(KeyCode::Char('u')), StateFlags::empty());
    assert_eq!(input.text(), "abc def");
}

#[test]
fn completes_colon_commands_and_arguments() {
    let mut input = InputBox::new(EditStyle::Emacs);
    for c in ":st".chars() {
        input.handle_key(key(KeyCode::Char(c)), StateFlags::empty());
    }
    assert_eq!(
        input.handle_key(key(KeyCode::Tab), StateFlags::empty()),
        InputAction::RequestCompletion
    );
    let items = input.fallback_completions(
        StateFlags::empty(),
        &crate::infra::commands::complete_inline_path,
    );
    input.set_completions(items);
    assert_eq!(input.text(), ":stats ");

    // Span-preserving argument replacement (e.g. `:set r` -> `:set reasoning `)
    input.load_text(":set r");
    input.set_completions(vec![CompletionCandidate {
        display: "reasoning".into(),
        value: "reasoning ".into(),
        description: "effort".into(),
        span_start: 5,
        span_end: 6,
        append_whitespace: false,
    }]);
    assert_eq!(input.text(), ":set reasoning ");
}

#[test]
fn ctrl_o_requests_external_editor_in_all_modes() {
    for style in [EditStyle::Emacs, EditStyle::Vi] {
        let mut input = InputBox::new(style);
        assert_eq!(
            input.handle_key(ctrl('o'), StateFlags::empty()),
            InputAction::OpenEditor
        );
        if style == EditStyle::Vi {
            input.handle_key(key(KeyCode::Esc), StateFlags::empty());
            assert_eq!(input.vi_mode, ViMode::Normal);
            assert_eq!(
                input.handle_key(ctrl('o'), StateFlags::empty()),
                InputAction::OpenEditor
            );
        }
    }
}

#[test]
fn persists_multiline_history_across_instances() {
    let path = std::env::temp_dir().join(format!(
        "penpen-tui-history-test-{}.txt",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);

    let mut first = InputBox::new(EditStyle::Emacs);
    first.set_history_file(path.clone());
    first.paste("line one\nline two");
    assert_eq!(
        first.handle_key(key(KeyCode::Enter), StateFlags::empty()),
        InputAction::Submit("line one\nline two".into())
    );
    first.paste("second prompt");
    assert_eq!(
        first.handle_key(key(KeyCode::Enter), StateFlags::empty()),
        InputAction::Submit("second prompt".into())
    );

    let mut second = InputBox::new(EditStyle::Emacs);
    second.set_history_file(path.clone());
    second.handle_key(key(KeyCode::Up), StateFlags::empty());
    assert_eq!(second.text(), "second prompt");
    second.handle_key(key(KeyCode::Up), StateFlags::empty());
    assert_eq!(second.text(), "line one\nline two");

    let _ = std::fs::remove_file(&path);
}

#[test]
fn wraps_long_lines_at_words_and_hard_breaks_long_tokens() {
    let mut input = InputBox::new(EditStyle::Emacs);
    input.load_text("hello world again");
    let vlines = input.visual_lines(10);
    let texts: Vec<&str> = vlines.iter().map(|v| v.text.as_str()).collect();
    assert_eq!(texts, vec!["hello ", "world ", "again"]);
    assert_eq!(input.cursor_visual_pos(&vlines), (2, 5));

    // Cursor at boundary char_start of second wrapped segment displays at (1, 0).
    input.col = 6;
    assert_eq!(input.cursor_visual_pos(&vlines), (1, 0));

    // Long unbroken word falls back to character wrapping.
    input.load_text("abcdefghijklmno");
    let vlines = input.visual_lines(10);
    let texts: Vec<&str> = vlines.iter().map(|v| v.text.as_str()).collect();
    assert_eq!(texts, vec!["abcdefghij", "klmno"]);
    assert_eq!(input.cursor_visual_pos(&vlines), (1, 5));

    // Accented French text and wide emoji wrap by display cell width.
    input.load_text("écrire très longtemps");
    let vlines = input.visual_lines(12);
    let texts: Vec<&str> = vlines.iter().map(|v| v.text.as_str()).collect();
    assert_eq!(texts, vec!["écrire très ", "longtemps"]);
    assert_eq!(input.cursor_visual_pos(&vlines), (1, 9));
}

#[test]
fn up_and_down_navigate_visual_lines_before_history() {
    let mut input = InputBox::new(EditStyle::Emacs);
    input.paste("older entry");
    assert_eq!(
        input.handle_key(key(KeyCode::Enter), StateFlags::empty()),
        InputAction::Submit("older entry".into())
    );

    input.set_wrap_width(10);
    input.load_text("hello world again");
    // Starts at end of visual line 2 ("again", col 17 -> vrow 2, vcol 5).
    let vlines = input.visual_lines(10);
    assert_eq!(input.cursor_visual_pos(&vlines), (2, 5));

    // Up moves to visual line 1 ("world "), not history.
    input.handle_key(key(KeyCode::Up), StateFlags::empty());
    assert_eq!(input.text(), "hello world again");
    let (vr, _) = input.cursor_visual_pos(&vlines);
    assert_eq!(vr, 1);

    // Up again moves to visual line 0 ("hello ").
    input.handle_key(key(KeyCode::Up), StateFlags::empty());
    assert_eq!(input.text(), "hello world again");
    let (vr, _) = input.cursor_visual_pos(&vlines);
    assert_eq!(vr, 0);

    // Down returns to visual line 1.
    input.handle_key(key(KeyCode::Down), StateFlags::empty());
    let (vr, _) = input.cursor_visual_pos(&vlines);
    assert_eq!(vr, 1);

    // Back to visual line 0, then one more Up recalls history.
    input.handle_key(key(KeyCode::Up), StateFlags::empty());
    input.handle_key(key(KeyCode::Up), StateFlags::empty());
    assert_eq!(input.text(), "older entry");
}

#[test]
fn ctrl_backspace_and_ctrl_arrows_work_in_both_emacs_and_vi_insert() {
    for style in [EditStyle::Emacs, EditStyle::Vi] {
        let mut input = InputBox::new(style);
        input.load_text("one two three");
        // Ctrl+Left moves one word back ("three").
        input.handle_key(
            KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL),
            StateFlags::empty(),
        );
        assert_eq!(input.col, 8, "style={style:?}");
        // Ctrl+Left again moves to "two".
        input.handle_key(
            KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL),
            StateFlags::empty(),
        );
        assert_eq!(input.col, 4, "style={style:?}");
        // Ctrl+Right moves forward to "three".
        input.handle_key(
            KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL),
            StateFlags::empty(),
        );
        assert_eq!(input.col, 8, "style={style:?}");

        // Ctrl+Backspace deletes previous word ("two ").
        input.handle_key(
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL),
            StateFlags::empty(),
        );
        assert_eq!(input.text(), "one three", "style={style:?}");
        assert_eq!(input.col, 4, "style={style:?}");

        // Ctrl+H (what many terminals send for Ctrl+Backspace) also deletes previous word.
        input.handle_key(
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL),
            StateFlags::empty(),
        );
        assert_eq!(input.text(), "three", "style={style:?}");
    }
}

#[test]
fn tab_triggers_inline_path_completion_on_any_line() {
    let mut input = InputBox::new(EditStyle::Vi);
    input.load_text("First line\nCheck src/mai");
    assert_eq!(
        input.handle_key(key(KeyCode::Tab), StateFlags::empty()),
        InputAction::RequestCompletion
    );
    let cands = input.fallback_completions(
        StateFlags::empty(),
        &crate::infra::commands::complete_inline_path,
    );
    assert_eq!(cands.len(), 1);
    input.set_completions(cands);
    assert_eq!(input.text(), "First line\nCheck src/main.rs ");
    assert_eq!(input.row, 1);
}

#[test]
fn vi_normal_colon_runs_command_without_losing_draft() {
    let mut input = InputBox::new(EditStyle::Vi);
    input.load_text("my draft message");
    // Enter VI:NOR
    input.handle_key(key(KeyCode::Esc), StateFlags::empty());
    assert_eq!(input.vi_mode, ViMode::Normal);
    assert_eq!(input.mode_badge(), "VI:NOR");

    // Press `:` -> enters VI:CMD without modifying draft
    assert_eq!(
        input.handle_key(key(KeyCode::Char(':')), StateFlags::empty()),
        InputAction::None
    );
    assert_eq!(input.vi_mode, ViMode::Command);
    assert_eq!(input.mode_badge(), "VI:CMD");
    assert_eq!(input.cmd_line, ":");
    assert_eq!(input.text(), "my draft message");

    // Type `w my-session` and submit
    for ch in "w my-session".chars() {
        input.handle_key(key(KeyCode::Char(ch)), StateFlags::empty());
    }
    assert_eq!(input.cmd_line, ":w my-session");
    let action = input.handle_key(key(KeyCode::Enter), StateFlags::empty());
    assert_eq!(action, InputAction::Submit(":w my-session".to_string()));
    assert_eq!(input.vi_mode, ViMode::Normal);
    assert!(input.cmd_line.is_empty());
    // Draft is completely preserved!
    assert_eq!(input.text(), "my draft message");

    // Backspace past `:` cancels back to VI:NOR with draft preserved
    input.handle_key(key(KeyCode::Char(':')), StateFlags::empty());
    assert_eq!(input.vi_mode, ViMode::Command);
    input.handle_key(key(KeyCode::Backspace), StateFlags::empty());
    assert_eq!(input.vi_mode, ViMode::Normal);
    assert_eq!(input.text(), "my draft message");
}

#[test]
fn typing_at_mention_triggers_live_fuzzy_completion() {
    let mut input = InputBox::new(EditStyle::Emacs);
    input.load_text("Explain ");
    let action = input.handle_key(key(KeyCode::Char('@')), StateFlags::empty());
    assert_eq!(action, InputAction::LiveComplete);
    assert!(input.has_active_at_mention());

    let action = input.handle_key(key(KeyCode::Char('m')), StateFlags::empty());
    assert_eq!(action, InputAction::LiveComplete);
    assert_eq!(input.text(), "Explain @m");

    // Live completion does not auto-replace a single match until Tab/Enter
    let cands = input.fallback_completions(
        StateFlags::empty(),
        &crate::infra::commands::complete_inline_path,
    );
    assert!(!cands.is_empty());
    input.set_completions_live(vec![cands[0].clone()]);
    assert!(input.completion.is_some());
    assert_eq!(input.text(), "Explain @m");
}

#[test]
fn at_mention_tab_funnels_step_by_step_like_zsh() {
    let mut input = InputBox::new(EditStyle::Emacs);
    let refresh = |input: &mut InputBox| {
        let cands = input.fallback_completions(
            StateFlags::empty(),
            &crate::infra::commands::complete_inline_path,
        );
        input.set_completions_live(cands);
    };

    // Type `@as` -> only `assets/` matches
    for ch in "@as".chars() {
        let action = input.handle_key(key(KeyCode::Char(ch)), StateFlags::empty());
        assert_eq!(action, InputAction::LiveComplete);
        refresh(&mut input);
    }
    assert_eq!(input.text(), "@as");
    assert_eq!(input.completion.as_ref().unwrap().items.len(), 1);
    assert_eq!(
        input.completion.as_ref().unwrap().items[0].display,
        "assets/"
    );

    // Tab accepts `@assets/` without space and requests live refresh for children
    let action = input.handle_key(key(KeyCode::Tab), StateFlags::empty());
    assert_eq!(action, InputAction::LiveComplete);
    assert_eq!(input.text(), "@assets/");
    refresh(&mut input);
    assert!(
        input
            .completion
            .as_ref()
            .unwrap()
            .items
            .iter()
            .any(|c| c.display == "search/")
    );

    // Type `s` -> `search/` is #0 (dir before file `syntaxes.bin`)
    let action = input.handle_key(key(KeyCode::Char('s')), StateFlags::empty());
    assert_eq!(action, InputAction::LiveComplete);
    refresh(&mut input);
    assert_eq!(
        input.completion.as_ref().unwrap().items[0].display,
        "search/"
    );

    // Tab accepts `@assets/search/` and requests live refresh for children
    let action = input.handle_key(key(KeyCode::Tab), StateFlags::empty());
    assert_eq!(action, InputAction::LiveComplete);
    assert_eq!(input.text(), "@assets/search/");
    refresh(&mut input);
    assert!(
        input
            .completion
            .as_ref()
            .unwrap()
            .items
            .iter()
            .any(|c| c.display == "tavily.yaml")
    );

    // Type `t` -> `tavily.yaml`, Tab finishes with trailing space and closes popup
    let action = input.handle_key(key(KeyCode::Char('t')), StateFlags::empty());
    assert_eq!(action, InputAction::LiveComplete);
    refresh(&mut input);
    let action = input.handle_key(key(KeyCode::Tab), StateFlags::empty());
    assert_eq!(action, InputAction::None);
    assert_eq!(input.text(), "@assets/search/tavily.yaml ");
    assert!(input.completion.is_none());
}

#[test]
fn at_mention_tab_extends_longest_common_prefix_before_picking() {
    let mut input = InputBox::new(EditStyle::Emacs);
    for ch in "@Car".chars() {
        assert_eq!(
            input.handle_key(key(KeyCode::Char(ch)), StateFlags::empty()),
            InputAction::LiveComplete
        );
        let cands = input.fallback_completions(
            StateFlags::empty(),
            &crate::infra::commands::complete_inline_path,
        );
        input.set_completions_live(cands);
    }
    // `Cargo.lock` and `Cargo.toml` share `@Cargo.` -> first Tab extends to `@Cargo.`
    let action = input.handle_key(key(KeyCode::Tab), StateFlags::empty());
    assert_eq!(action, InputAction::LiveComplete);
    assert_eq!(input.text(), "@Cargo.");
    let cands = input.fallback_completions(
        StateFlags::empty(),
        &crate::infra::commands::complete_inline_path,
    );
    input.set_completions_live(cands);

    // Typing `t` narrows to `Cargo.toml`, then Tab inserts `@Cargo.toml `
    assert_eq!(
        input.handle_key(key(KeyCode::Char('t')), StateFlags::empty()),
        InputAction::LiveComplete
    );
    let cands = input.fallback_completions(
        StateFlags::empty(),
        &crate::infra::commands::complete_inline_path,
    );
    input.set_completions_live(cands);
    assert_eq!(
        input.handle_key(key(KeyCode::Tab), StateFlags::empty()),
        InputAction::None
    );
    assert_eq!(input.text(), "@Cargo.toml ");
}
