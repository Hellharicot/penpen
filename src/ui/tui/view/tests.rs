use super::layout::draw;
use super::mascot_view::mascot_body_role;
use super::status::strip_inline_mascot_head;
use crate::ui::tui::app::{MascotPose, TuiApp};
use crate::ui::tui::event::{CircuitId, PromptRequest, StreamChunk, TuiEvent};
use crate::ui::tui::input::EditStyle;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::sync::mpsc::sync_channel;

#[test]
fn renders_single_split_and_modal_layouts_without_panicking() {
    let mut app = TuiApp::new(EditStyle::Vi, true, true);
    app.apply_event(TuiEvent::UserMessage {
        circuit: CircuitId::Design,
        text: "Hello PenPen".into(),
    });
    app.apply_event(TuiEvent::StreamStart {
        circuit: CircuitId::Design,
    });
    app.status.attachments = vec!["Cargo.toml".into(), "src/main.rs".into()];
    app.apply_event(TuiEvent::StreamChunk {
        circuit: CircuitId::Design,
        chunk: StreamChunk::Thinking("pondering...".into()),
    });
    app.apply_event(TuiEvent::StreamChunk {
        circuit: CircuitId::Design,
        chunk: StreamChunk::Text("Hi there!".into()),
    });
    app.apply_event(TuiEvent::StreamEnd {
        circuit: CircuitId::Design,
    });
    let (tx, _rx) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Build,
        request: PromptRequest::Confirm {
            prompt: "Commit T-1?".into(),
            default_yes: true,
            reply: tx,
        },
        global: false,
    });

    for (w, h, split) in [(100, 30, false), (100, 30, true), (40, 12, false)] {
        app.split = split;
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
    }
    app.apply_event(TuiEvent::Spinner {
        circuit: CircuitId::Design,
        message: Some("Generating".into()),
    });
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();

    app.open_next_prompt(Some(CircuitId::Build));
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();

    // Diff preview window alongside inline choice menu
    app.apply_event(TuiEvent::DiffPreview {
        preview: Some((
            "Proposed change".into(),
            vec!["diff src/main.rs".into(), "-old".into(), "+new".into()],
        )),
    });
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();

    // Full interactive Diff modal window
    let (tx_d, _rx_d) = sync_channel(1);
    app.active_modal = None;
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Design,
        request: PromptRequest::Diff {
            title: "Feature diff".into(),
            lines: vec!["@@ -1,2 +1,2 @@".into(), "-a".into(), "+b".into()],
            reply: tx_d,
        },
        global: false,
    });
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
}

#[test]
fn renders_auto_mode_badge_left_of_vi_badge_and_colors_input_border() {
    use crate::domain::config::settings::AutoMode;
    use ratatui::style::Color as RatColor;

    let mut app = TuiApp::new(EditStyle::Vi, true, true);
    app.input.vi_mode = crate::ui::tui::input::ViMode::Normal;

    for (mode, expected_badge, expected_fg) in [
        (AutoMode::Normal, "NORMAL", RatColor::Reset),
        (AutoMode::Test, "YES TEST", RatColor::Blue),
        (AutoMode::YesMan, "YES MAN", RatColor::Magenta),
        (AutoMode::Yolo, "YOLO", RatColor::Red),
    ] {
        app.status.auto_mode = mode;
        let mut term = Terminal::new(TestBackend::new(110, 24)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        let bottom_border_y = 22u16; // row above the 1-line metrics bar
        let row_text: String = (0..110)
            .map(|x| buf[(x, bottom_border_y)].symbol())
            .collect();
        let badge_pos = row_text
            .find(expected_badge)
            .unwrap_or_else(|| panic!("missing {expected_badge} in {row_text:?}"));
        let vi_pos = row_text
            .find("VI:NOR")
            .unwrap_or_else(|| panic!("missing VI:NOR in {row_text:?}"));
        assert!(
            badge_pos < vi_pos,
            "{expected_badge} must be to the left of VI:NOR in {row_text:?}"
        );
        // Input box top-right corner cell carries the border color.
        let corner_fg = buf[(109, 18)].fg;
        assert_eq!(corner_fg, expected_fg, "mode={mode:?}");
        // VI badge shares the active auto-mode color for visual consistency.
        let vi_col = row_text[..vi_pos].chars().count() as u16;
        assert_eq!(
            buf[(vi_col, bottom_border_y)].fg,
            expected_fg,
            "VI badge mode={mode:?}"
        );
        // Main response pane border defaults to white/Reset (not forced blue).
        assert_eq!(buf[(0, 1)].fg, RatColor::Reset);
    }
}

#[test]
fn mode_notice_stays_right_of_status_bar_without_overlapping() {
    use crate::domain::config::settings::StatusSegment;

    let mut app = TuiApp::new(EditStyle::Vi, true, true);
    app.status.style = "plain".into();
    app.status.segments = vec![(
        "CHAT | mistral-large | main-session".into(),
        StatusSegment {
            fields: vec!["mode".into(), "model".into(), "session".into()],
            background: None,
            text: None,
        },
    )];
    app.set_notice("YES MAN — a very long mode description that must not overlap status");

    let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    let top_border_y = 14u16;
    let row_text: String = (0..80).map(|x| buf[(x, top_border_y)].symbol()).collect();
    assert!(
        row_text.contains("CHAT | mistral-large | main-session"),
        "status bar was overwritten by notice: {row_text:?}"
    );
}

#[test]
fn scrollbar_renders_only_thumb_without_track() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let body = (0..60)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let chat = CircuitId::Chat(crate::ui::tui::event::FIRST_CHAT_TAB);
    app.apply_event(TuiEvent::StreamStart { circuit: chat });
    app.apply_event(TuiEvent::StreamChunk {
        circuit: chat,
        chunk: StreamChunk::Text(body),
    });
    app.apply_event(TuiEvent::StreamEnd { circuit: chat });

    let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();

    // Main pane inner area sits inside the 1-cell border; scrollbar is at the rightmost inner column.
    let pane = app.regions.chat_pane_rect;
    let sb_x = pane.x + pane.width - 2;
    let sb_cells: Vec<&str> = ((pane.y + 1)..(pane.y + pane.height - 1))
        .map(|y| buf[(sb_x, y)].symbol())
        .collect();

    assert!(
        sb_cells.contains(&"█"),
        "expected thumb block in scrollbar column, got: {sb_cells:?}"
    );
    assert!(
        !sb_cells.iter().any(|s| matches!(*s, "│" | "↑" | "↓")),
        "scrollbar must not draw track or arrow symbols: {sb_cells:?}"
    );
}

#[test]
fn input_box_soft_wraps_long_text_and_tracks_cursor() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let long_msg = "Bonjour PenPen, ceci est une très longue phrase sans retour à la ligne qui doit revenir à la ligne automatiquement quand elle touche le bord droit de la zone de saisie";
    app.input.load_text(long_msg);

    let mut term = Terminal::new(TestBackend::new(70, 24)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();

    let cursor = term.get_cursor_position().unwrap();
    let buf = term.backend().buffer();

    // Collect rendered input rows (between the top and bottom borders of the input box).
    let rendered: String = (0..24)
        .map(|y| (0..70).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        rendered.contains("Bonjour PenPen"),
        "missing start of wrapped input in:\n{rendered}"
    );
    assert!(
        rendered.contains("zone de saisie"),
        "missing tail of wrapped input (clipped overflow!) in:\n{rendered}"
    );

    // Locate the row displaying the prompt "❯ " and verify the cursor moved to a wrapped row below it.
    let prompt_y = (0..24u16)
        .find(|&y| {
            let row: String = (0..70).map(|x| buf[(x, y)].symbol()).collect();
            row.contains("❯ Bonjour")
        })
        .expect("prompt line not found");
    assert!(
        cursor.y > prompt_y,
        "cursor should wrap onto a lower visual row: prompt_y={prompt_y}, cursor={cursor:?}"
    );
    assert!(
        cursor.x < 69,
        "cursor must stay inside the right border: cursor={cursor:?}"
    );
}

#[test]
fn input_box_scrolls_vertically_when_wrapped_lines_exceed_max_height() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    let mut huge = String::new();
    for i in 0..40 {
        huge.push_str(&format!("segment{i:02} "));
    }
    huge.push_str("FIN_VISIBLE");
    app.input.load_text(&huge);

    let mut term = Terminal::new(TestBackend::new(60, 24)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();

    let rendered: String = (0..24)
        .map(|y| (0..60).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("FIN_VISIBLE"),
        "tail of deeply wrapped input must stay scrolled into view:\n{rendered}"
    );
    assert!(
        app.input.scroll_top > 0,
        "expected input box to scroll down"
    );
}

#[test]
fn renders_three_circuit_tabs_plan_banner_and_three_way_split_on_wide_terminal() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.is_dev = true;
    app.status.plan_running = true;
    let (tx, _rx) = std::sync::mpsc::sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Plan,
        request: PromptRequest::Confirm {
            prompt: "Audit verdict (I-1): GO?".into(),
            default_yes: true,
            reply: tx,
        },
        global: false,
    });
    app.split = true;

    let mut term = Terminal::new(TestBackend::new(130, 30)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();

    // All 4 tabs are shown by default, and the 3 default split panes have non-zero widths.
    for circuit in CircuitId::ALL {
        assert!(
            app.regions.code_tabs[circuit.index()].width > 0,
            "tab {circuit:?} should be shown when reviews are enabled"
        );
    }
    for circuit in [CircuitId::Design, CircuitId::Plan, CircuitId::Build] {
        assert!(
            app.regions.pane_rects[circuit.index()].width > 0,
            "pane {circuit:?} should be drawn in default 3-way split"
        );
    }
    assert_eq!(app.regions.pane_rects[CircuitId::Review.index()].width, 0);

    // Banner says "! Plan asks: ..."
    let buf = term.backend().buffer();
    let banner_y = app.regions.prompt_banner.y;
    let banner_text: String = (0..130).map(|x| buf[(x, banner_y)].symbol()).collect();
    assert!(
        banner_text.contains("! Plan asks: Audit verdict (I-1): GO?"),
        "unexpected banner: {banner_text:?}"
    );

    // On a narrower terminal (< 120 cols), split shows Design + Plan (since Plan is running).
    let mut narrow = Terminal::new(TestBackend::new(90, 30)).unwrap();
    narrow.draw(|f| draw(f, &mut app)).unwrap();
    assert!(app.regions.pane_rects[CircuitId::Design.index()].width > 0);
    assert!(app.regions.pane_rects[CircuitId::Plan.index()].width > 0);
    assert_eq!(app.regions.pane_rects[CircuitId::Build.index()].width, 0);
}

#[test]
fn code_mode_hides_review_tab_when_disabled_and_respects_custom_split() {
    use crate::domain::config::settings::CodePane;

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.is_dev = true;
    app.status.reviews_enabled = false;
    app.status.code_split = vec![CodePane::Plan, CodePane::Build];
    app.split = true;

    let mut term = Terminal::new(TestBackend::new(120, 28)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    let top_row: String = (0..120).map(|x| buf[(x, 0)].symbol()).collect();

    // Tab bar shows Spec, Plan, Build (not Review) — unaffected by `code.split`.
    assert!(top_row.contains("[1] Spec"), "{top_row:?}");
    assert!(top_row.contains("[2] Plan"), "{top_row:?}");
    assert!(top_row.contains("[3] Build"), "{top_row:?}");
    assert!(
        !top_row.contains("Review"),
        "Review tab must be hidden: {top_row:?}"
    );
    assert_eq!(app.regions.code_tabs[CircuitId::Review.index()].width, 0);

    // Split view renders ONLY the configured [plan, build] panes side by side.
    assert_eq!(app.regions.pane_rects[CircuitId::Design.index()].width, 0);
    assert!(app.regions.pane_rects[CircuitId::Plan.index()].width > 0);
    assert!(app.regions.pane_rects[CircuitId::Build.index()].width > 0);
    assert_eq!(app.regions.pane_rects[CircuitId::Review.index()].width, 0);
}

#[test]
fn chat_mode_renders_only_chat_tab_and_no_progress_sidebar() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.is_dev = false;

    let mut term = Terminal::new(TestBackend::new(110, 24)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    let top_row: String = (0..110).map(|x| buf[(x, 0)].symbol()).collect();
    assert!(
        top_row.contains("[1] Chat"),
        "expected [1] Chat tab in {top_row:?}"
    );
    assert!(
        top_row.contains("[+]"),
        "expected [+] new tab button in {top_row:?}"
    );
    assert!(
        !top_row.contains("Plan"),
        "unexpected Plan tab in CHAT mode: {top_row:?}"
    );
    assert!(
        !top_row.contains("Build"),
        "unexpected Build tab in CHAT mode: {top_row:?}"
    );
    assert!(
        !top_row.contains("Review"),
        "unexpected Review tab in CHAT mode: {top_row:?}"
    );
    assert!(
        !top_row.contains("Split"),
        "unexpected Split button in CHAT mode: {top_row:?}"
    );
    assert_eq!(app.regions.code_tabs[CircuitId::Plan.index()].width, 0);
    assert_eq!(app.regions.code_tabs[CircuitId::Build.index()].width, 0);
    assert_eq!(app.regions.code_tabs[CircuitId::Review.index()].width, 0);
    assert_eq!(app.regions.chat_tabs.len(), 1);
    assert!(app.regions.btn_new_tab.width > 0);
}

#[test]
fn chat_mode_renders_multiple_tabs_badges_banner_and_handles_narrow_overflow() {
    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.apply_event(TuiEvent::AddChatTab {
        id: 2,
        title: "work".into(),
        select: false,
    });
    app.apply_event(TuiEvent::AddChatTab {
        id: 3,
        title: "@coder".into(),
        select: false,
    });
    app.apply_event(TuiEvent::Show {
        circuit: CircuitId::Chat(2),
        message: crate::domain::ui_port::Message::Text("background reply".into()),
    });
    let (tx, _rx) = sync_channel(1);
    app.apply_event(TuiEvent::Prompt {
        circuit: CircuitId::Chat(3),
        request: PromptRequest::Confirm {
            prompt: "Run tests?".into(),
            default_yes: true,
            reply: tx,
        },
        global: false,
    });

    let mut term = Terminal::new(TestBackend::new(120, 24)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    let top_row: String = (0..120).map(|x| buf[(x, 0)].symbol()).collect();
    assert!(top_row.contains("[1] Chat"), "{top_row:?}");
    assert!(top_row.contains("[2] work"), "{top_row:?}");
    assert!(
        top_row.contains("(1)"),
        "expected unread badge in {top_row:?}"
    );
    assert!(top_row.contains("[3] @coder"), "{top_row:?}");
    assert!(
        top_row.contains("[1!]"),
        "expected prompt badge in {top_row:?}"
    );
    assert!(top_row.contains("[+]"), "{top_row:?}");
    assert_eq!(app.regions.chat_tabs.len(), 3);

    let banner_row: String = (0..120).map(|x| buf[(x, 1)].symbol()).collect();
    assert!(
        banner_row.contains("! @coder asks: Run tests?"),
        "unexpected chat prompt banner: {banner_row:?}"
    );

    // Narrow terminal with 6 tabs keeps active tab visible with overflow indicators and right controls.
    for id in 4..=6 {
        app.apply_event(TuiEvent::AddChatTab {
            id,
            title: format!("session-{id}"),
            select: id == 4,
        });
    }
    let mut narrow = Terminal::new(TestBackend::new(82, 24)).unwrap();
    narrow.draw(|f| draw(f, &mut app)).unwrap();
    let nbuf = narrow.backend().buffer();
    let narrow_top: String = (0..82).map(|x| nbuf[(x, 0)].symbol()).collect();
    assert!(narrow_top.contains("[4] session-4"), "{narrow_top:?}");
    assert!(narrow_top.contains("[Mouse:ON]"), "{narrow_top:?}");
    assert!(
        narrow_top.contains('◀') || narrow_top.contains('▶'),
        "expected overflow arrow in {narrow_top:?}"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn code_mode_renders_macro_progress_sidebar_for_plan_and_build() {
    use crate::domain::harness::progress::{
        DeliverableProgress, DeliverableStage, FinalReviewStage, HarnessProgress,
        IncrementProgress, IncrementStage, ObjectiveProgress, ObjectiveStage, StoryProgress,
        TaskProgress, TaskStage,
    };

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.is_dev = true;
    app.status.plan_running = true;
    app.status.build_running = true;
    app.status.progress = Some(HarnessProgress {
        specs_objectives: 2,
        specs_locked: true,
        stories: vec![
            StoryProgress {
                id: "US-1".into(),
                title: "Welcome flow".into(),
                summary: "Greet users clearly".into(),
                objectives: vec!["OBJ-1".into()],
                stage: ObjectiveStage::Done,
            },
            StoryProgress {
                id: "US-2".into(),
                title: "Custom flag".into(),
                summary: "Accept a name flag".into(),
                objectives: vec!["OBJ-2".into()],
                stage: ObjectiveStage::InProgress,
            },
        ],
        objectives: vec![
            ObjectiveProgress {
                id: "OBJ-1".into(),
                title: "Greet user".into(),
                stage: ObjectiveStage::Done,
                ..Default::default()
            },
            ObjectiveProgress {
                id: "OBJ-2".into(),
                title: "Accept name".into(),
                stage: ObjectiveStage::InProgress,
                ..Default::default()
            },
        ],
        increments: vec![
            IncrementProgress {
                id: "I-1".into(),
                stage: IncrementStage::Planned,
                objectives_count: 1,
                ..Default::default()
            },
            IncrementProgress {
                id: "I-2".into(),
                stage: IncrementStage::Planning,
                objectives_count: 1,
                ..Default::default()
            },
        ],
        deliverables: vec![
            DeliverableProgress {
                id: "D-1".into(),
                title: "Hello world".into(),
                covers: vec!["OBJ-1".into()],
                stage: DeliverableStage::Reviewed,
                tasks_done: 1,
                tasks_total: 1,
                tasks: vec![TaskProgress {
                    id: "T-1".into(),
                    title: "Print greeting".into(),
                    stage: TaskStage::Done,
                    ..Default::default()
                }],
                ..Default::default()
            },
            DeliverableProgress {
                id: "D-2".into(),
                title: "Name argument".into(),
                covers: vec!["OBJ-2".into()],
                stage: DeliverableStage::Building,
                tasks_done: 1,
                tasks_total: 2,
                tasks: vec![
                    TaskProgress {
                        id: "T-2".into(),
                        title: "Parse CLI flag".into(),
                        stage: TaskStage::Done,
                        ..Default::default()
                    },
                    TaskProgress {
                        id: "T-3".into(),
                        title: "Format output".into(),
                        stage: TaskStage::InProgress,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        ],
        final_review: FinalReviewStage::Pending,
    });

    let mut term = Terminal::new(TestBackend::new(140, 34)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    let rendered: String = (0..34)
        .map(|y| (0..140).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Plan & Backlog"), "{rendered}");
    assert!(rendered.contains("STORIES"), "{rendered}");
    assert!(rendered.contains("US-1"), "{rendered}");
    assert!(rendered.contains("Welcome flow"), "{rendered}");
    assert!(rendered.contains("OBJECTIVES"), "{rendered}");
    assert!(rendered.contains("OBJ-1"), "{rendered}");
    assert!(rendered.contains("Greet user"), "{rendered}");
    assert!(rendered.contains("PLAN"), "{rendered}");
    assert!(rendered.contains("Increment I-1"), "{rendered}");
    assert!(rendered.contains("BUILD"), "{rendered}");
    assert!(rendered.contains("D-1"), "{rendered}");
    assert!(rendered.contains("Hello world"), "{rendered}");
    assert!(rendered.contains("T-2"), "{rendered}");
    assert!(rendered.contains("Parse CLI flag"), "{rendered}");
    assert!(rendered.contains("build 1/2"), "{rendered}");
    assert!(rendered.contains("Final review"), "{rendered}");
}

#[test]
fn mascot_only_turns_red_on_error_and_stays_normal_when_celebrating_or_happy() {
    use crate::base::style::Role;
    use crate::ui::mascot::Eye;
    use std::time::Duration;

    assert_eq!(
        mascot_body_role(
            MascotPose::Celebrate(Duration::from_millis(200)),
            Eye::Happy
        ),
        Role::Text,
        "celebrating jump must not turn green"
    );
    assert_eq!(
        mascot_body_role(MascotPose::Still(Eye::Happy), Eye::Happy),
        Role::Text,
        "happy rest must not turn green"
    );
    assert_eq!(
        mascot_body_role(MascotPose::Still(Eye::Surprised), Eye::Surprised),
        Role::Text,
        "surprised rest must stay normal color"
    );
    assert_eq!(
        mascot_body_role(MascotPose::Still(Eye::Open), Eye::Open),
        Role::Text
    );
    assert_eq!(
        mascot_body_role(MascotPose::Still(Eye::KnockedOut), Eye::KnockedOut),
        Role::Error,
        "knocked out error state may turn red"
    );
}

#[test]
fn plan_overlay_renders_full_untruncated_objectives_deliverables_and_tasks() {
    use crate::domain::harness::progress::{
        DeliverableProgress, DeliverableStage, FinalReviewStage, HarnessProgress,
        IncrementProgress, IncrementStage, ObjectiveProgress, ObjectiveStage, StoryProgress,
        TaskProgress, TaskStage,
    };

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.is_dev = true;
    app.plan_overlay_open = true;
    app.status.progress = Some(HarnessProgress {
        specs_objectives: 1,
        specs_locked: true,
        stories: vec![StoryProgress {
            id: "US-1".into(),
            title: "Plan overlay story".into(),
            summary: "See the whole backlog without truncation.".into(),
            objectives: vec!["OBJ-1".into()],
            stage: ObjectiveStage::InProgress,
        }],
        objectives: vec![ObjectiveProgress {
            id: "OBJ-1".into(),
            title:
                "A very long objective title that would normally be truncated in the narrow sidebar"
                    .into(),
            given: "An initialized workspace".into(),
            when: "The user opens the full plan view".into(),
            then: "Every word of every specification is visible without ellipsis".into(),
            examples: vec!["Alt+P opens full view".into()],
            stage: ObjectiveStage::InProgress,
            ..Default::default()
        }],
        increments: vec![IncrementProgress {
            id: "I-1".into(),
            added: vec!["OBJ-1".into()],
            stage: IncrementStage::Planned,
            objectives_count: 1,
            ..Default::default()
        }],
        deliverables: vec![DeliverableProgress {
            id: "D-1".into(),
            title: "Full untruncated deliverable title with complete acceptance command".into(),
            story: "US-1".into(),
            increment: "I-1".into(),
            description: "Renders the full plan overlay with word wrapping.".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "cargo test plan_overlay_renders_full".into(),
            commit_type: "feat".into(),
            scope: "tui".into(),
            stage: DeliverableStage::Building,
            tasks_done: 0,
            tasks_total: 1,
            tasks: vec![TaskProgress {
                id: "T-1".into(),
                title: "Render wrapped deliverable and task details cleanly".into(),
                description: "Ensure zero truncation for titles, oracles and notes.".into(),
                oracle: "cargo test --lib tui::view".into(),
                notes: "Keep the synthetic sidebar alongside.".into(),
                stage: TaskStage::InProgress,
                ..Default::default()
            }],
            ..Default::default()
        }],
        final_review: FinalReviewStage::Pending,
    });

    let mut term = Terminal::new(TestBackend::new(110, 42)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    let rendered: String = (0..42)
        .map(|y| (0..110).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");

    for needle in [
        "Plan & Backlog (Full",
        "STORIES",
        "US-1 — Plan overlay story",
        "See the whole backlog without truncation.",
        "Objectives: OBJ-1",
        "Story: US-1",
        "narrow sidebar",
        "Given: An initialized workspace",
        "Alt+P opens full view",
        "complete acceptance command",
        "cargo test plan_overlay_renders_full",
        "cargo test --lib tui::view",
        "Keep the synthetic sidebar alongside.",
    ] {
        assert!(rendered.contains(needle), "{needle} missing:\n{rendered}");
    }
    assert!(app.regions.plan_window.width > 60);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn default_status_bar_omits_penpen_inverts_mode_and_colors_separators_with_auto_mode() {
    use crate::domain::config::settings::{AutoMode, StatusSegment, TuiSettings};
    use crate::ui::mascot;
    use ratatui::style::{Color as RatColor, Modifier};

    let seg = |fields: &[&str], text: Option<&str>| StatusSegment {
        fields: fields.iter().map(|s| (*s).into()).collect(),
        background: None,
        text: text.map(str::to_string),
    };

    let defaults = TuiSettings::default();
    assert_eq!(defaults.status[0].fields, ["mode"]);
    assert!(
        !defaults
            .status
            .iter()
            .any(|s| s.fields.iter().any(|f| f == "penpen")),
        "default status bar must not include penpen head: {:?}",
        defaults.status
    );

    let mut app = TuiApp::new(EditStyle::Emacs, true, true);
    app.status.style = "blocks".into();
    app.status.separator = "·".into();
    app.status.segments = vec![
        ("CHAT".into(), seg(&["mode"], None)),
        ("claude · high".into(), seg(&["model", "reasoning"], None)),
        ("coder".into(), seg(&["agent"], Some("yellow"))),
        ("1.2k tok · $0.05".into(), seg(&["tokens", "cost"], None)),
    ];

    for (mode, expected_fg) in [
        (AutoMode::Normal, RatColor::Reset),
        (AutoMode::Test, RatColor::Blue),
        (AutoMode::YesMan, RatColor::Magenta),
        (AutoMode::Yolo, RatColor::Red),
    ] {
        app.status.auto_mode = mode;
        let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();

        let top_border_y = 18u16;
        let row_text: String = (0..100).map(|x| buf[(x, top_border_y)].symbol()).collect();
        assert!(
            row_text.contains("░▒▓ CHAT ▓▒░ claude · high · coder ▓▒░"),
            "unexpected status layout for {mode:?}: {row_text:?}"
        );

        let open_col = row_text[..row_text.find("░▒▓").unwrap()].chars().count() as u16;
        let chat_col = row_text[..row_text.find("CHAT").unwrap()].chars().count() as u16;
        let mid_col = row_text[..row_text.find("▓▒░ claude").unwrap()]
            .chars()
            .count() as u16;

        assert_eq!(
            buf[(open_col, top_border_y)].fg,
            expected_fg,
            "open edge mode={mode:?}"
        );
        assert_eq!(
            buf[(mid_col, top_border_y)].fg,
            expected_fg,
            "mid edge mode={mode:?}"
        );
        assert!(
            buf[(chat_col, top_border_y)]
                .modifier
                .contains(Modifier::BOLD),
            "CHAT must be bold for {mode:?}"
        );
        if mode == AutoMode::Normal {
            assert!(
                buf[(chat_col, top_border_y)]
                    .modifier
                    .contains(Modifier::REVERSED),
                "CHAT must invert terminal colors in Normal mode"
            );
        } else {
            assert_eq!(
                buf[(chat_col, top_border_y)].bg,
                expected_fg,
                "CHAT bg must match auto mode color for {mode:?}"
            );
            assert_ne!(
                buf[(chat_col, top_border_y)].fg,
                expected_fg,
                "CHAT text must contrast against bg for {mode:?}"
            );
        }

        // Every `·` separator in the top status bar (both intra- and inter-segment) uses auto_color.
        let dot_cols: Vec<u16> = (0..100u16)
            .filter(|&x| buf[(x, top_border_y)].symbol() == "·")
            .collect();
        assert_eq!(dot_cols.len(), 2, "expected 2 status dots in {row_text:?}");
        for x in dot_cols {
            assert_eq!(
                buf[(x, top_border_y)].fg,
                expected_fg,
                "status dot at col {x} must match auto mode color for {mode:?}"
            );
        }

        // Metrics bar separator (`1.2k tok · $0.05`) also uses auto_color.
        let metrics_y = 23u16;
        let metrics_dot = (0..100u16)
            .find(|&x| buf[(x, metrics_y)].symbol() == "·")
            .expect("expected metrics separator dot");
        assert_eq!(
            buf[(metrics_dot, metrics_y)].fg,
            expected_fg,
            "metrics dot must match auto mode color for {mode:?}"
        );
    }

    // Inline mascot head is stripped regardless of position when mascot is shown.
    let head = mascot::head();
    assert_eq!(
        strip_inline_mascot_head(&format!("{head} claude"), "·"),
        "claude"
    );
    assert_eq!(
        strip_inline_mascot_head(&format!("CHAT · {head} claude"), "·"),
        "CHAT · claude"
    );
    assert_eq!(
        strip_inline_mascot_head(&format!("CHAT · {head}"), "·"),
        "CHAT"
    );
}
