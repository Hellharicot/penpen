use crate::config::settings::{DisplaySettings, Shared, ToolSettings};
use crate::utils::{ensure_newline_if_needed, tool_call_text};

use std::io::Write;

/// Troncature des sorties d'outils au plafond configuré
/// (`Conversation::max_tool_output_chars`, défaut 12 000 caractères).
pub fn truncate_tool_output_with(output: String, max_chars: usize) -> String {
    match output.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => {
            let omitted = output.chars().count() - max_chars;
            format!(
                "{}\n\n[TRUNCATED: {} characters omitted (limit: {}). Narrow your query or use line ranges.]",
                &output[..byte_idx],
                omitted,
                max_chars
            )
        }
        None => output,
    }
}

pub fn truncate_tool_output(output: String, tools: &Shared<ToolSettings>) -> String {
    let max_chars = tools.read().max_tool_output_chars;
    truncate_tool_output_with(output, max_chars)
}

/// Affiche `>> tool <name> <args>` dans le REPL avec la couleur configurée
/// (`DisplaySettings::tool_color`, dimmed par défaut), args tronqués à 120 caractères.
pub fn print_tool_call(display: &Shared<DisplaySettings>, name: &str, args: &serde_json::Value) {
    let raw = args.to_string();
    let chars: Vec<char> = raw.chars().collect();
    let args_preview = if chars.len() > 120 {
        format!("{}…", chars[..120].iter().collect::<String>())
    } else {
        raw
    };
    // Toujours à la ligne : si le curseur n'est pas en colonne 0 (ex. texte
    // streamé sans retour chariot final), on force un retour à la ligne.
    print!("{}", ensure_newline_if_needed());
    println!(
        "{}",
        tool_call_text(
            &format!(">> tool {name} {args_preview}"),
            display.read().tool_color.as_deref()
        )
    );
    // C96/C99 : ligne vide inconditionnelle après le tool call affiché —
    // `cursor::position()` ne suffit pas (stdout bufferisé / non-TTY /
    // curseur mal rapporté), le bloc suivant (ex. `<think>`) restait
    // collé au `>> tool ...`. Flush explicite avant le saut pour vider
    // tout buffer stdout.
    let _ = std::io::stdout().flush();
    println!();
}
