//! The menu of completions, with the names of the columns above it when they have some.
use crossterm::terminal;
use nu_ansi_term::Style;
use reedline::{
    Color, ColumnarMenu, Completer, Editor, Menu, MenuBuilder, MenuEvent, MenuSettings, Painter,
    Suggestion,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Between the names and what describes them.
const PADDING: usize = 2;

pub struct CompletionMenu(ColumnarMenu);

/// Of the selected row, which is found by it.
fn selected_style() -> Style {
    Color::Green.bold().reverse()
}

impl CompletionMenu {
    pub fn new(name: &str) -> Self {
        Self(
            ColumnarMenu::default()
                .with_name(name)
                .with_column_padding(PADDING)
                .with_selected_text_style(selected_style()),
        )
    }

    /// Suggestions carry it, as they are all a menu gets.
    fn header(&self) -> Option<String> {
        let values = self.0.get_values();
        let [name, columns] = values.first()?.extra.as_ref()?.as_slice() else {
            return None;
        };
        let width = values.iter().map(|v| v.display_value().width()).max()? + PADDING;
        Some(format!("{name:<width$}{columns}"))
    }

    fn header_rows(&self) -> u16 {
        self.header().is_some().into()
    }
}

/// What a suggestion needs for its menu to have a header.
pub fn with_header(suggestion: Suggestion, name: &str, columns: &str) -> Suggestion {
    Suggestion {
        extra: Some(vec![name.to_string(), columns.to_string()]),
        ..suggestion
    }
}

/// The header, then the rows that fit under it. The selected one always does.
fn add_header(header: &str, rows: &str, selected: &str, available: usize) -> String {
    let mut rows: Vec<_> = rows.lines().collect();
    if rows.len() + 1 > available {
        let is_last_selected = rows.last().is_some_and(|v| v.contains(selected));
        match is_last_selected {
            true => drop(rows.remove(0)),
            false => drop(rows.pop()),
        }
    }
    let lines = [header].into_iter().chain(rows);
    lines.map(|v| format!("{v}\r\n")).collect()
}

fn cut(text: &str, width: usize) -> String {
    let mut used = 0;
    let chars = text.chars().take_while(|v| {
        used += v.width().unwrap_or_default();
        used <= width
    });
    chars.collect()
}

impl Menu for CompletionMenu {
    fn menu_string(&self, available_lines: u16, use_ansi_coloring: bool) -> String {
        let rows = self.0.menu_string(available_lines, use_ansi_coloring);
        let Some(header) = self.header().filter(|_| available_lines > 1) else {
            return rows;
        };
        let width = terminal::size().map_or(80, |v| v.0);
        let header = cut(&header, width.into());
        let (header, selected) = match use_ansi_coloring {
            true => {
                let header = Color::Default.dimmed().paint(header).to_string();
                (header, selected_style().prefix().to_string())
            }
            false => (header, ">".to_string()),
        };
        add_header(&header, &rows, &selected, available_lines.into())
    }

    fn menu_required_lines(&self, terminal_columns: u16) -> u16 {
        self.0.menu_required_lines(terminal_columns) + self.header_rows()
    }

    fn min_rows(&self) -> u16 {
        self.0.min_rows() + self.header_rows()
    }

    fn selection_at(
        &self,
        column: u16,
        menu_row: u16,
        terminal_columns: u16,
        available_lines: u16,
    ) -> Option<usize> {
        let row = menu_row.checked_sub(self.header_rows())?;
        self.0
            .selection_at(column, row, terminal_columns, available_lines)
    }

    // ---- As it is -----------------------------------------------------------------

    fn settings(&self) -> &MenuSettings {
        self.0.settings()
    }

    fn is_active(&self) -> bool {
        self.0.is_active()
    }

    fn set_active(&mut self, active: bool) {
        self.0.set_active(active);
    }

    fn clear_input(&mut self) {
        self.0.clear_input();
    }

    fn menu_event(&mut self, event: MenuEvent) {
        self.0.menu_event(event);
    }

    fn can_quick_complete(&self) -> bool {
        self.0.can_quick_complete()
    }

    fn can_partially_complete(
        &mut self,
        values_updated: bool,
        editor: &mut Editor,
        completer: &mut dyn Completer,
    ) -> bool {
        self.0
            .can_partially_complete(values_updated, editor, completer)
    }

    fn update_values(&mut self, editor: &mut Editor, completer: &mut dyn Completer) {
        self.0.update_values(editor, completer);
    }

    fn reset_position(&mut self) {
        self.0.reset_position();
    }

    fn update_working_details(
        &mut self,
        editor: &mut Editor,
        completer: &mut dyn Completer,
        painter: &Painter,
    ) {
        self.0.update_working_details(editor, completer, painter);
    }

    fn replace_in_buffer(&self, editor: &mut Editor) {
        self.0.replace_in_buffer(editor);
    }

    fn get_values(&self) -> &[Suggestion] {
        self.0.get_values()
    }

    fn results_are_provisional(&self) -> bool {
        self.0.results_are_provisional()
    }

    fn is_awaiting_first_answer(&self) -> bool {
        self.0.is_awaiting_first_answer()
    }

    fn set_selection(&mut self, index: usize) {
        self.0.set_selection(index);
    }
}

#[cfg(test)]
mod tests {
    use super::{add_header, cut};

    #[test]
    fn the_header_never_hides_the_selected_row() {
        let shown = |rows: &str, available| {
            let shown = add_header("name", rows, ">", available);
            shown.lines().collect::<Vec<_>>().join(" ")
        };
        assert_eq!(shown(">a\r\nb\r\nc\r\n", 9), "name >a b c");
        assert_eq!(shown(">a\r\nb\r\nc\r\n", 4), "name >a b c");
        assert_eq!(shown(">a\r\nb\r\nc\r\n", 3), "name >a b");
        assert_eq!(shown("a\r\nb\r\n>c\r\n", 3), "name b >c");
    }

    #[test]
    fn a_long_header_stays_on_its_line() {
        assert_eq!(cut("abcdef", 4), "abcd");
        assert_eq!(cut("👁👁a", 100), "👁👁a");
    }
}
