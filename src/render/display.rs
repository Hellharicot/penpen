use crate::config::settings::DisplaySettings;
use crate::render::{MarkdownRender, RenderOptions};
use crate::utils::{IS_STDOUT_TERMINAL, NO_COLOR, strip_think_tag};

use anyhow::Result;

use std::borrow::Cow;

/// Colors only in a terminal, with `highlight`, and without `NO_COLOR`.
pub fn render_options(settings: &DisplaySettings) -> Result<RenderOptions> {
    let wrap = match *IS_STDOUT_TERMINAL {
        true => settings.wrap.clone(),
        false => None,
    };
    let color = settings.highlight && *IS_STDOUT_TERMINAL && !*NO_COLOR;
    let palette = settings.palette.clone();
    Ok(RenderOptions::new(palette, wrap, settings.wrap_code, color))
}

pub fn print_markdown(settings: &DisplaySettings, text: &str) -> Result<()> {
    let text = if settings.show_thinking {
        Cow::Borrowed(text)
    } else {
        strip_think_tag(text)
    };
    if crate::utils::ui::is_tui() {
        let options = RenderOptions::new(
            settings.palette.clone(),
            None,
            settings.wrap_code,
            settings.highlight && !*NO_COLOR,
        );
        let mut markdown_render = MarkdownRender::init(options)?;
        let lines = markdown_render.render_styled(&text);
        if crate::utils::ui::styled_lines(&lines) {
            return Ok(());
        }
    }
    print!("{}", crate::utils::ensure_newline_if_needed());
    if *IS_STDOUT_TERMINAL {
        let render_options = render_options(settings)?;
        let mut markdown_render = MarkdownRender::init(render_options)?;
        println!("{}", markdown_render.render(&text));
    } else {
        println!("{text}");
    }
    Ok(())
}
