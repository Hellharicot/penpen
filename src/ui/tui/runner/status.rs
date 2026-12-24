use super::super::app::{StatusSnapshot, TuiApp};
use super::super::terminal::TuiTerminal;
use super::types::{TabRegistry, TuiServices};
use crate::base::{NO_COLOR, temp_file};
use crate::domain::tui_host::{TuiContext, TuiHarness};

fn compact_attachment_names(sources: &[String]) -> Vec<String> {
    if sources.is_empty() {
        return Vec::new();
    }
    let cwd = std::env::current_dir().ok();
    sources
        .iter()
        .map(|src| {
            if let Some(cwd) = &cwd
                && let Ok(rel) = std::path::Path::new(src).strip_prefix(cwd)
            {
                return rel.display().to_string();
            }
            src.clone()
        })
        .collect()
}

pub(super) fn read_status_snapshot(
    registry: &TabRegistry,
    harness: &dyn TuiHarness,
) -> StatusSnapshot {
    let config = registry.active_config();
    let fields = config.status_fields();
    let settings = config.settings();
    let tui = settings.tui.read();
    let display = settings.display.read();
    let harness_cfg = settings.harness.read();
    let is_dev = registry.is_dev;
    let lane_status = harness.status_snapshot(is_dev);
    StatusSnapshot {
        segments: fields.segments,
        style: tui.status_style.clone(),
        separator: tui.status_separator.clone(),
        palette: display.palette.clone(),
        color: display.highlight && !*NO_COLOR,
        flags: fields.flags,
        is_dev,
        plan_running: lane_status.plan_running,
        build_running: lane_status.build_running,
        review_running: lane_status.review_running,
        reviews_enabled: harness_cfg.reviews_enabled(),
        code_split: harness_cfg.split.clone(),
        progress: lane_status.progress,
        auto_mode: settings.auto_mode(),
        auto_modes: tui.auto_modes.clone(),
        mascot_speech_chance: display.mascot_speech_chance,
        attachments: compact_attachment_names(&fields.attachment_sources),
        chat_tab_titles: registry.chat_tab_titles(),
    }
}

pub(super) fn try_read_status_snapshot(
    registry: &TabRegistry,
    harness: &dyn TuiHarness,
) -> Option<StatusSnapshot> {
    let config = registry.active_config();
    let fields = config.try_status_fields()?;
    let settings = config.settings();
    let tui = settings.tui.try_read()?;
    let display = settings.display.try_read()?;
    let auto_mode = settings.run.try_read()?.auto_mode;
    let harness_cfg = settings.harness.try_read()?;
    let is_dev = registry.is_dev;
    let lane_status = harness.status_snapshot(is_dev);
    Some(StatusSnapshot {
        segments: fields.segments,
        style: tui.status_style.clone(),
        separator: tui.status_separator.clone(),
        palette: display.palette.clone(),
        color: display.highlight && !*NO_COLOR,
        flags: fields.flags,
        is_dev,
        plan_running: lane_status.plan_running,
        build_running: lane_status.build_running,
        review_running: lane_status.review_running,
        reviews_enabled: harness_cfg.reviews_enabled(),
        code_split: harness_cfg.split.clone(),
        progress: lane_status.progress,
        auto_mode,
        auto_modes: tui.auto_modes.clone(),
        mascot_speech_chance: display.mascot_speech_chance,
        attachments: compact_attachment_names(&fields.attachment_sources),
        chat_tab_titles: registry.chat_tab_titles(),
    })
}

pub(super) fn refresh_settings_into_status(
    config: &dyn TuiContext,
    harness: &dyn TuiHarness,
    status: &mut StatusSnapshot,
) {
    let settings = config.settings();
    if let Some(display) = settings.display.try_read() {
        status.palette = display.palette.clone();
        status.color = display.highlight && !*NO_COLOR;
        status.mascot_speech_chance = display.mascot_speech_chance;
    }
    if let Some(tui) = settings.tui.try_read() {
        status.style = tui.status_style.clone();
        status.separator = tui.status_separator.clone();
        status.auto_modes = tui.auto_modes.clone();
    }
    if let Some(run) = settings.run.try_read() {
        status.auto_mode = run.auto_mode;
    }
    if let Some(harness_cfg) = settings.harness.try_read() {
        status.reviews_enabled = harness_cfg.reviews_enabled();
        status.code_split = harness_cfg.split.clone();
    }
    let lane_status = harness.status_snapshot(status.is_dev);
    status.plan_running = lane_status.plan_running;
    status.build_running = lane_status.build_running;
    status.review_running = lane_status.review_running;
    status.progress = lane_status.progress;
}

pub(super) fn open_input_in_editor(
    config: &dyn TuiContext,
    services: &TuiServices,
    terminal: &mut TuiTerminal,
    app: &mut TuiApp,
) {
    let editor = match (services.find_editor)(&config.settings().tui.read()) {
        Ok(cmd) => cmd,
        Err(err) => {
            app.set_notice(format!("Editor unavailable: {err}"));
            return;
        }
    };
    let path = temp_file("-tui-input-", ".md");
    if let Err(err) = std::fs::write(&path, app.input.text()) {
        app.set_notice(format!("Failed to write temp file: {err}"));
        return;
    }
    if let Err(err) = terminal.suspend() {
        let _ = std::fs::remove_file(&path);
        app.set_notice(format!("Failed to suspend TUI: {err}"));
        return;
    }
    let status = std::process::Command::new(&editor).arg(&path).status();
    let _ = terminal.resume();

    match status {
        Ok(st) if st.success() => {
            if let Ok(mut edited) = std::fs::read_to_string(&path) {
                trim_trailing_editor_newline(&mut edited);
                app.input.load_text(&edited);
                app.set_notice("Loaded buffer from editor");
            }
        }
        Ok(st) => {
            app.set_notice(format!("Editor exited with status {st}"));
        }
        Err(err) => {
            app.set_notice(format!("Failed to launch {editor}: {err}"));
        }
    }
    let _ = std::fs::remove_file(&path);
}

pub(super) fn trim_trailing_editor_newline(text: &mut String) {
    if text.ends_with("\r\n") {
        text.truncate(text.len() - 2);
    } else if text.ends_with('\n') {
        text.pop();
    }
}
