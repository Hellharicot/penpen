//! Choosing a model in a list: the current one, the active ones, then the others.
use crate::chat::{ModelChoice, ModelStatus};
use crate::utils::fuzzy_filter;

use anstyle::{AnsiColor, Color, Style};
use anyhow::{Result, bail};
use inquire::Select;

use std::fmt::{Display, Formatter};

const PAGE_SIZE: usize = 15;

struct MenuItem(ModelChoice);

impl Display for MenuItem {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let Self(choice) = self;
        let (mark, style) = match choice.status {
            ModelStatus::Current => {
                let green = Color::Ansi(AnsiColor::Green);
                ("●", Style::new().bold().fg_color(Some(green)))
            }
            ModelStatus::Active => ("○", Style::new()),
            ModelStatus::Available => (" ", Style::new().dimmed()),
        };
        let ModelChoice {
            id, description, ..
        } = choice;
        write!(f, "{style}{mark} {id:<44} {description}{style:#}")
    }
}

/// `None` when the user changes their mind.
pub fn select_model(choices: Vec<ModelChoice>) -> Result<Option<String>> {
    if choices.is_empty() {
        bail!("No model: run `penpen --sync-models`");
    }
    let current = choices
        .iter()
        .position(|v| v.status == ModelStatus::Current);
    let items = choices.into_iter().map(MenuItem).collect();
    // On the name alone, as the items have colors and prices.
    let matches = |typed: &str, item: &MenuItem, _: &str, _: usize| {
        let is_match = !fuzzy_filter(vec![item.0.id.as_str()], |v| v, typed).is_empty();
        // All alike, so the active ones stay first.
        is_match.then_some(0)
    };
    let choice = Select::new("Model:", items)
        .with_help_message("● current  ○ active  the others are available; type to filter")
        .with_page_size(PAGE_SIZE)
        .with_starting_cursor(current.unwrap_or_default())
        .with_scorer(&matches)
        .with_formatter(&|item| item.value.0.id.clone())
        .prompt_skippable()?;
    Ok(choice.map(|v| v.0.id))
}
