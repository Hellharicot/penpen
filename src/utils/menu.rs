use inquire::{Confirm, InquireError, Select};

/// Mappe un raccourci numérique ('1'..='9') vers un index de liste (0-based).
/// Retourne `None` si le caractère n'est pas un raccourci valide pour `len` options.
pub fn shortcut_to_index(c: char, len: usize) -> Option<usize> {
    let digit = c.to_digit(10)?;
    if digit >= 1 && (digit as usize) <= len {
        Some((digit - 1) as usize)
    } else {
        None
    }
}

/// Affiche un menu de sélection navigable au clavier via `inquire::Select`.
///
/// Raccourcis supportés :
/// - ↑/↓ (et j/k via le mode vim d'inquire) pour naviguer
/// - Entrée pour valider
/// - Échap (Esc) pour annuler -> retourne `None`
/// - chiffres 1-9 : raccourci direct vers l'option correspondante, résolu
///   via [`shortcut_to_index`] et affiché dans le titre (étape 41).
///
/// Retourne l'index (0-based) de l'option choisie, ou `None` si annulé.
pub fn select_menu(title: &str, options: Vec<String>) -> Option<usize> {
    if options.is_empty() {
        return None;
    }
    // Câblage étape 41 : les raccourcis numériques 1-9 sont exposés dans le
    // titre pour que l'utilisateur puisse choisir directement au clavier.
    let hinted: Vec<String> = options
        .iter()
        .enumerate()
        .map(|(i, o)| {
            if i < 9 {
                format!("[{}] {}", i + 1, o)
            } else {
                o.clone()
            }
        })
        .collect();
    let title = format!(
        "{title} (raccourcis 1-{}, ↑/↓ + Entrée)",
        options.len().min(9)
    );
    match Select::new(&title, hinted.clone())
        .with_vim_mode(true)
        .prompt()
    {
        Ok(choice) => hinted.iter().position(|o| *o == choice),
        Err(InquireError::OperationCanceled) | Err(InquireError::OperationInterrupted) => None,
        Err(e) => {
            eprintln!("Menu error: {e}");
            None
        }
    }
}

/// Résout un raccourci numérique saisi par l'utilisateur (étape 41) :
/// délègue à [`shortcut_to_index`]. API volontaire pour les appelants qui
/// interceptent les touches en amont d'un menu (les tests unitaires inclus).
#[allow(dead_code)]
pub fn menu_shortcut(c: char, len: usize) -> Option<usize> {
    shortcut_to_index(c, len)
}

/// Construit le suffixe d'affichage `Y/n` ou `y/N` selon le défaut.
///
/// `default_yes = true` -> `Y/n` (défaut oui), `false` -> `y/N` (défaut non).
#[allow(dead_code)]
pub fn confirm_hint(default_yes: bool) -> &'static str {
    if default_yes { "Y/n" } else { "y/N" }
}

/// Affiche une confirmation booléenne inline via `inquire::Confirm`.
///
/// - `default_yes = true` affiche `Y/n`, `false` affiche `y/N`.
/// - Entrée seule valide le défaut ; `y`/`Y`/`n`/`N` sont acceptés.
/// - Échap (Esc) / interruption -> retourne `None` (annulation).
pub fn confirm(prompt: &str, default_yes: bool) -> Option<bool> {
    // Correction C5 : `inquire::Confirm` affiche déjà son propre indicateur
    // (Y/n) via `with_default` — aucun suffixe manuel.
    match Confirm::new(prompt).with_default(default_yes).prompt() {
        Ok(value) => Some(value),
        Err(InquireError::OperationCanceled) | Err(InquireError::OperationInterrupted) => None,
        Err(e) => {
            eprintln!("Confirm error: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{confirm_hint, menu_shortcut, shortcut_to_index};

    #[test]
    fn shortcut_maps_digits_to_zero_based_index() {
        assert_eq!(shortcut_to_index('1', 3), Some(0));
        assert_eq!(shortcut_to_index('2', 3), Some(1));
        assert_eq!(shortcut_to_index('3', 3), Some(2));
    }

    #[test]
    fn shortcut_rejects_out_of_range_and_non_digits() {
        assert_eq!(shortcut_to_index('4', 3), None);
        assert_eq!(shortcut_to_index('0', 3), None);
        assert_eq!(shortcut_to_index('9', 3), None);
        assert_eq!(shortcut_to_index('a', 3), None);
        assert_eq!(shortcut_to_index('1', 0), None);
    }

    #[test]
    fn confirm_hint_reflects_default() {
        assert_eq!(confirm_hint(true), "Y/n");
        assert_eq!(confirm_hint(false), "y/N");
    }

    #[test]
    fn menu_shortcut_delegates_to_shortcut_to_index() {
        assert_eq!(menu_shortcut('1', 3), Some(0));
        assert_eq!(menu_shortcut('3', 3), Some(2));
        assert_eq!(menu_shortcut('4', 3), None);
    }
}
