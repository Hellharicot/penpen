use crate::config::paths;
use crate::config::settings::DisplaySettings;
use crate::render::{MarkdownRender, RenderOptions};
use crate::utils::{IS_STDOUT_TERMINAL, decode_bin, strip_think_tag};

use anyhow::{Context, Result};
use syntect::highlighting::ThemeSet;

use std::borrow::Cow;
use std::env;

/// Monokai Extended
const DARK_THEME: &[u8] = include_bytes!("../../assets/monokai-extended.theme.bin");

const LIGHT_THEME: &[u8] = include_bytes!("../../assets/monokai-extended-light.theme.bin");

pub fn render_options(settings: &DisplaySettings) -> Result<RenderOptions> {
    let theme = if settings.highlight {
        let theme_mode = if settings.light_theme() {
            "light"
        } else {
            "dark"
        };
        let theme_filename = format!("{theme_mode}.tmTheme");
        let theme_path = paths::local_path(&theme_filename);
        if theme_path.exists() {
            let theme = ThemeSet::get_theme(&theme_path)
                .with_context(|| format!("Invalid theme at '{}'", theme_path.display()))?;
            Some(theme)
        } else {
            let theme = if settings.light_theme() {
                decode_bin(LIGHT_THEME).context("Invalid builtin light theme")?
            } else {
                decode_bin(DARK_THEME).context("Invalid builtin dark theme")?
            };
            Some(theme)
        }
    } else {
        None
    };
    let wrap = if *IS_STDOUT_TERMINAL {
        settings.wrap.clone()
    } else {
        None
    };
    let truecolor = matches!(
        env::var("COLORTERM").as_ref().map(|v| v.as_str()),
        Ok("truecolor")
    );
    Ok(RenderOptions::new(
        theme,
        wrap,
        settings.wrap_code,
        truecolor,
    ))
}

pub fn print_markdown(settings: &DisplaySettings, text: &str) -> Result<()> {
    let text = if settings.show_thinking {
        Cow::Borrowed(text)
    } else {
        strip_think_tag(text)
    };
    // Paragraphe à part : si le curseur n'est pas en colonne 0 (ex. texte
    // streamé sans retour chariot final), on force un retour à la ligne.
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
