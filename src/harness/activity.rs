//! Log d'activité des agents dans le blackboard (backlog C58) : fichier
//! `activity.csv` à la racine du dossier harness du projet.
//!
//! - Format CSV parsable (Google Sheets), quoting RFC4180 ;
//! - colonnes : `timestamp,phase,role,event,tool,detail,model,input_tokens,cached_tokens,output_tokens,total_tokens,cost_usd` ;
//! - append sérialisé (Mutex global), header idempotent ;
//! - cap ~50k lignes avec rotation `activity.csv.1` ;
//! - archivé avec le blackboard (`archive_blackboard`) et restauré au `:reload`.
//!
//! Aucun appel LLM dans ce module.
use crate::config::settings::{HarnessSettings, Shared};

use anyhow::{Context, Result};

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Nom du fichier d'activité à la racine du blackboard.
pub const ACTIVITY_FILE: &str = "activity.csv";

/// Cap par défaut du nombre de lignes de `activity.csv` (rotation au-delà).
pub const DEFAULT_ACTIVITY_LOG_MAX_LINES: usize = 50_000;

/// Cap dur du nombre de lignes retournées par `read_activity`.
pub const READ_ACTIVITY_MAX_LINES: usize = 200;

/// Header CSV (idempotent : réécrit uniquement si le fichier est vide).
pub const ACTIVITY_HEADER: &str = "timestamp,phase,role,event,tool,detail,model,input_tokens,cached_tokens,output_tokens,total_tokens,cost_usd";

/// Mutex global sérialisant tous les appends (process-wide).
static ACTIVITY_LOCK: Mutex<()> = Mutex::new(());

/// Échappement RFC4180 d'un champ CSV : quoting si le champ contient
/// `,` `"` `\n` ou `\r`, avec doublement des `"` internes.
pub fn csv_escape(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') || field.contains('\r') {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// Sérialise une ligne d'activité en CSV (12 colonnes).
#[allow(clippy::too_many_arguments)]
pub fn activity_row(
    timestamp: &str,
    phase: &str,
    role: &str,
    event: &str,
    tool: &str,
    detail: &str,
    model: &str,
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    total_tokens: u64,
    cost_usd: f64,
) -> String {
    let fields = [timestamp, phase, role, event, tool, detail, model];
    let mut row = fields
        .iter()
        .map(|f| csv_escape(f))
        .collect::<Vec<_>>()
        .join(",");
    row.push_str(&format!(
        ",{input_tokens},{cached_tokens},{output_tokens},{total_tokens},{cost_usd:.6}"
    ));
    row
}

/// Chemin du fichier d'activité dans le dossier blackboard `dir`.
pub fn activity_path(dir: &Path) -> PathBuf {
    dir.join(ACTIVITY_FILE)
}

/// Compte les lignes du fichier (0 si absent).
fn count_lines(path: &Path) -> Result<usize> {
    if !path.exists() {
        return Ok(0);
    }
    let file = File::open(path).with_context(|| format!("Unable to open `{}`", path.display()))?;
    Ok(BufReader::new(file).lines().count())
}

/// Ajoute une ligne à `activity.csv` dans `dir` (header idempotent + rotation
/// `activity.csv.1` au-delà de `max_lines`). Sérialisé par Mutex global.
#[allow(clippy::too_many_arguments)]
pub fn append_activity(
    dir: &Path,
    max_lines: usize,
    phase: &str,
    role: &str,
    event: &str,
    tool: &str,
    detail: &str,
    model: &str,
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    total_tokens: u64,
    cost_usd: f64,
) -> Result<()> {
    let _guard = ACTIVITY_LOCK.lock().unwrap();
    let path = activity_path(dir);
    // Rotation : au-delà du cap, `activity.csv` -> `activity.csv.1`.
    if path.exists() && count_lines(&path)? >= max_lines.max(1) {
        let rotated = dir.join(format!("{ACTIVITY_FILE}.1"));
        let _ = std::fs::remove_file(&rotated);
        std::fs::rename(&path, &rotated)
            .with_context(|| format!("Unable to rotate `{}`", path.display()))?;
    }
    let needs_header = !path.exists() || count_lines(&path)? == 0;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("Unable to open `{}` for append", path.display()))?;
    if needs_header {
        writeln!(file, "{ACTIVITY_HEADER}").context("Unable to write activity header")?;
    }
    let ts = crate::harness::timestamp();
    let row = activity_row(
        &ts,
        phase,
        role,
        event,
        tool,
        detail,
        model,
        input_tokens,
        cached_tokens,
        output_tokens,
        total_tokens,
        cost_usd,
    );
    writeln!(file, "{row}").context("Unable to append activity row")?;
    Ok(())
}

/// Phase courante déduite de `state.yaml` (best-effort, `""` si indisponible).
pub fn current_phase_str(dir: &Path) -> String {
    crate::harness::state::current_phase(dir)
        .map(|p| p.as_str().to_string())
        .unwrap_or_default()
}

/// Lit les `n` dernières lignes de `activity.csv` (header inclus), avec un
/// cap dur de [`READ_ACTIVITY_MAX_LINES`] lignes. Retourne une chaîne vide si
/// le fichier n'existe pas.
pub fn read_activity_tail(dir: &Path, n: usize) -> Result<String> {
    let path = activity_path(dir);
    if !path.exists() {
        return Ok(String::new());
    }
    let cap = n.clamp(1, READ_ACTIVITY_MAX_LINES);
    let file = File::open(&path).with_context(|| format!("Unable to open `{}`", path.display()))?;
    let lines: Vec<String> = BufReader::new(file)
        .lines()
        .collect::<std::io::Result<_>>()?;
    let start = lines.len().saturating_sub(cap);
    Ok(lines[start..].join("\n"))
}

/// `true` si le log d'activité est activé (`harness.activity_log`, défaut true).
pub fn activity_log_enabled(harness: &Shared<HarnessSettings>) -> bool {
    harness.read().activity_log
}

/// Cap de lignes configuré (`harness.activity_log_max_lines`, défaut 50k).
pub fn activity_log_max_lines(harness: &Shared<HarnessSettings>) -> usize {
    harness.read().activity_log_max_lines
}

/// Log best-effort d'un événement d'activité (jamais d'erreur propagée :
/// un échec de log ne doit pas casser le harnais).
#[allow(clippy::too_many_arguments)]
pub fn log_event(
    harness: &Shared<HarnessSettings>,
    role: &str,
    event: &str,
    tool: &str,
    detail: &str,
    model: &str,
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    cost_usd: f64,
) {
    if !activity_log_enabled(harness) {
        return;
    }
    let Ok(dir) = crate::harness::project_harness_dir() else {
        return;
    };
    let phase = current_phase_str(&dir);
    let total = input_tokens
        .saturating_add(cached_tokens)
        .saturating_add(output_tokens);
    let _ = append_activity(
        &dir,
        activity_log_max_lines(harness),
        &phase,
        role,
        event,
        tool,
        detail,
        model,
        input_tokens,
        cached_tokens,
        output_tokens,
        total,
        cost_usd,
    );
}

#[cfg(test)]
mod tests {
    use super::{
        ACTIVITY_HEADER, activity_path, activity_row, append_activity, csv_escape,
        read_activity_tail,
    };
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-activity-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn csv_escape_quotes_rfc4180() {
        assert_eq!(csv_escape("plain"), "plain");
        assert_eq!(csv_escape("a,b"), "\"a,b\"");
        assert_eq!(csv_escape("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_escape("line\nbreak"), "\"line\nbreak\"");
        assert_eq!(csv_escape("cr\r"), "\"cr\r\"");
    }

    #[test]
    fn activity_row_has_12_columns() {
        let row = activity_row(
            "2024-01-01T00-00-00",
            "Phase 1",
            "%lead%",
            "llm_round",
            "",
            "d,etail",
            "m1",
            1,
            2,
            3,
            6,
            0.5,
        );
        // 7 champs texte + 5 numériques = 12 colonnes (le détail contient
        // une virgule mais est quoté, donc ne compte pas comme séparateur).
        assert_eq!(row.matches(',').count(), 12);
        assert!(row.starts_with(
            "2024-01-01T00-00-00,Phase 1,%lead%,llm_round,,\"d,etail\",m1,1,2,3,6,0.500000"
        ));
    }

    #[test]
    fn append_writes_idempotent_header() {
        let dir = temp_dir("header");
        append_activity(
            &dir, 100, "Phase 1", "%lead%", "close", "", "", "", 0, 0, 0, 0, 0.0,
        )
        .unwrap();
        append_activity(
            &dir, 100, "Phase 1", "%lead%", "reload", "", "", "", 0, 0, 0, 0, 0.0,
        )
        .unwrap();
        let content = fs::read_to_string(activity_path(&dir)).unwrap();
        let header_count = content.matches(ACTIVITY_HEADER).count();
        assert_eq!(header_count, 1, "header idempotent: {content}");
        assert_eq!(content.lines().count(), 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_creates_activity_csv_1() {
        let dir = temp_dir("rotation");
        for i in 0..5 {
            append_activity(&dir, 5, "p", "r", "e", "", "", "", i, 0, 0, i, 0.0).unwrap();
        }
        // 5 lignes (header + 4) atteinte au 5e append -> le 5e déclenche la rotation.
        append_activity(&dir, 5, "p", "r", "e", "", "", "", 99, 0, 0, 99, 0.0).unwrap();
        let rotated = dir.join("activity.csv.1");
        assert!(
            rotated.exists(),
            "activity.csv.1 doit exister après rotation"
        );
        let current = fs::read_to_string(activity_path(&dir)).unwrap();
        assert!(
            current.starts_with(ACTIVITY_HEADER),
            "header réécrit après rotation"
        );
        assert!(
            current.contains("99"),
            "la ligne post-rotation est dans le fichier courant"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_tail_returns_last_n_lines_with_cap() {
        let dir = temp_dir("tail");
        for i in 0..10 {
            append_activity(&dir, 1000, "p", "r", "e", "", "", "", i, 0, 0, i, 0.0).unwrap();
        }
        let tail = read_activity_tail(&dir, 3).unwrap();
        let lines: Vec<&str> = tail.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[2].contains(",9,"));
        // Cap dur 200.
        let capped = read_activity_tail(&dir, 500).unwrap();
        assert_eq!(capped.lines().count(), 11, "cap 200 > 11 lignes présentes");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_tail_missing_file_is_empty() {
        let dir = temp_dir("missing");
        assert_eq!(read_activity_tail(&dir, 10).unwrap(), "");
        let _ = fs::remove_dir_all(&dir);
    }
}
