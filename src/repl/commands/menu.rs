//! Choosing in a list: what is used now, then what can be.
use crate::chat::{ModelChoice, ModelStatus};
use crate::utils::icons::{AVAILABLE, CURRENT, IMAGES, REASONING, TOOLS};
use crate::utils::{dimmed_text, fuzzy_filter};

use crate::utils::style::{Role, Style, paint_with};
use anyhow::{Result, bail};
use inquire::Select;

use std::fmt::{Display, Formatter};

const PAGE_SIZE: usize = 15;
/// A few names are very long: they go over the next column.
const MAX_NAME_WIDTH: usize = 50;

pub struct Choice {
    pub name: String,
    /// Before the name: of the same width for all.
    pub icons: String,
    pub description: String,
    pub status: ModelStatus,
}

impl Choice {
    pub fn new(name: &str, description: &str, is_current: bool) -> Self {
        Self {
            name: name.to_string(),
            icons: String::new(),
            description: description.to_string(),
            status: match is_current {
                true => ModelStatus::Current,
                false => ModelStatus::Active,
            },
        }
    }
}

struct MenuItem {
    choice: Choice,
    /// Of the column of the names.
    width: usize,
}

impl Display for MenuItem {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let Self { choice, width } = self;
        let (mark, style) = match choice.status {
            ModelStatus::Current => {
                let style = Style {
                    bold: true,
                    ..Style::role(Role::Success)
                };
                (CURRENT, style)
            }
            ModelStatus::Active => (AVAILABLE, Style::default()),
            ModelStatus::Available => (' ', Style::role(Role::Dim)),
        };
        let Choice {
            name,
            icons,
            description,
            ..
        } = choice;
        let gap = if icons.is_empty() { "" } else { "  " };
        let text = format!("{mark} {icons}{gap}{name:<width$} {description}");
        write!(f, "{}", paint_with(style, &text))
    }
}

/// `None` when the user changes their mind.
pub fn choose(title: &str, choices: Vec<Choice>) -> Result<Option<String>> {
    let help = format!("{CURRENT} current | type to filter, esc to cancel");
    show(title, None, &help, choices)
}

pub fn choose_model(choices: Vec<ModelChoice>) -> Result<Option<String>> {
    if choices.is_empty() {
        bail!("No model: run `penpen --sync-models`");
    }
    let choices = choices.into_iter().map(|v| Choice {
        name: v.id,
        icons: v.icons,
        description: v.description,
        status: v.status,
    });
    let help = format!(
        "{CURRENT} current  {AVAILABLE} active | tokens, shared: input and output together | \
         $ per million | {IMAGES} images  {REASONING} reasoning  {TOOLS} tools | type to filter"
    );
    show(
        "Model:",
        Some(ModelChoice::header()),
        &help,
        choices.collect(),
    )
}

fn show(
    title: &str,
    header: Option<String>,
    help: &str,
    choices: Vec<Choice>,
) -> Result<Option<String>> {
    let current = choices
        .iter()
        .position(|v| v.status == ModelStatus::Current);
    let width = choices.iter().map(|v| v.name.len()).max();
    let width = width.unwrap_or_default().min(MAX_NAME_WIDTH);
    let icons = choices.first().map_or(0, |v| v.icons.chars().count());
    let indent = if icons > 0 { icons + 2 } else { 0 };
    if let Some(header) = header {
        // Aligned with the items, which start with a cursor and a mark.
        let name = title.trim_end_matches(':').to_lowercase();
        println!(
            "{}",
            dimmed_text(&format!("    {:indent$}{name:<width$} {header}", ""))
        );
    }
    let items = choices.into_iter();
    let items = items.map(|choice| MenuItem { choice, width }).collect();
    // On the name alone, as the items have colors and descriptions.
    let matches = |typed: &str, item: &MenuItem, _: &str, _: usize| {
        let is_match = !fuzzy_filter(vec![item.choice.name.as_str()], |v| v, typed).is_empty();
        // All alike, so they stay in order.
        is_match.then_some(0)
    };
    let choice = Select::new(title, items)
        .with_help_message(help)
        .with_page_size(PAGE_SIZE)
        .with_starting_cursor(current.unwrap_or_default())
        .with_scorer(&matches)
        .with_formatter(&|item| item.value.choice.name.clone())
        .prompt_skippable()?;
    Ok(choice.map(|v| v.choice.name))
}
