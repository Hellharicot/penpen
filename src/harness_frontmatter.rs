//! Frontmatter du Blackboard & déduction de phase (backlog partie F, étapes 19-21).
//!
//! - Parsing **manuel** (sans crate YAML générique) du bloc `--- ... ---` en
//!   tête des 4 fichiers du Blackboard, sur le vocabulaire fermé du harnais
//!   (spec penpenspecs.md) : clés `status`, `base_branch`, `verdict`, `gate` ;
//! - Déduction de la phase courante (Phase 1..5 + fin de pipeline) à partir
//!   des frontmatters uniquement (aucun `state.json`) ;
//! - Écriture par le harnais seul : `write_body` ne touche qu'au corps
//!   Markdown (les agents n'écrivent jamais de `---`), `write_frontmatter`
//!   réécrit le bloc `---` en préservant le corps.

use anyhow::{bail, Context, Result};
use std::fs::{create_dir_all, read_to_string, write};
use std::path::Path;

// --- Vocabulaire fermé ---

/// Valeurs possibles de `status` (specs.md, plan.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Draft,
    Locked,
    Approved,
}

impl Status {
    pub fn parse(v: &str) -> Result<Status> {
        match v {
            "DRAFT" => Ok(Status::Draft),
            "LOCKED" => Ok(Status::Locked),
            "APPROVED" => Ok(Status::Approved),
            other => bail!("Invalid `status` value `{other}` (expected DRAFT | LOCKED | APPROVED)"),
        }
    }

    // API volontaire : sérialisation frontmatter / affichage (réservée aux étapes ultérieures).
    #[allow(dead_code)]
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Draft => "DRAFT",
            Status::Locked => "LOCKED",
            Status::Approved => "APPROVED",
        }
    }
}

/// Valeurs possibles de `verdict` (audit.md, review.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pending,
    Go,
    Blocked,
    Approved,
    ChangesRequested,
}

impl Verdict {
    pub fn parse(v: &str) -> Result<Verdict> {
        match v {
            "PENDING" => Ok(Verdict::Pending),
            "GO" => Ok(Verdict::Go),
            "BLOCKED" => Ok(Verdict::Blocked),
            "APPROVED" => Ok(Verdict::Approved),
            "CHANGES_REQUESTED" => Ok(Verdict::ChangesRequested),
            other => bail!(
                "Invalid `verdict` value `{other}` (expected PENDING | GO | BLOCKED | APPROVED | CHANGES_REQUESTED)"
            ),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Verdict::Pending => "PENDING",
            Verdict::Go => "GO",
            Verdict::Blocked => "BLOCKED",
            Verdict::Approved => "APPROVED",
            Verdict::ChangesRequested => "CHANGES_REQUESTED",
        }
    }
}

/// Valeurs possibles de `gate` (audit.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Pending,
    Approved,
}

impl Gate {
    pub fn parse(v: &str) -> Result<Gate> {
        match v {
            "PENDING" => Ok(Gate::Pending),
            "APPROVED" => Ok(Gate::Approved),
            other => bail!("Invalid `gate` value `{other}` (expected PENDING | APPROVED)"),
        }
    }

    // API volontaire : sérialisation frontmatter / affichage (réservée aux étapes ultérieures).
    #[allow(dead_code)]
    pub fn as_str(&self) -> &'static str {
        match self {
            Gate::Pending => "PENDING",
            Gate::Approved => "APPROVED",
        }
    }
}

// --- Structures typées par fichier ---

/// Frontmatter de `specs.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecFrontmatter {
    pub status: Status,
    pub base_branch: String,
}

/// Frontmatter de `audit.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditFrontmatter {
    pub verdict: Verdict,
    pub gate: Gate,
}

/// Frontmatter de `plan.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanFrontmatter {
    pub status: Status,
}

/// Frontmatter de `review.md` (vocabulaire spec : `verdict` seul).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewFrontmatter {
    pub verdict: Verdict,
}

/// Noms des 8 fichiers du Blackboard (C57a : ajout de `architecture.md`).
/// C57b : `backlog.yaml` (tâches) vit à côté de `state.yaml`, hors de cette
/// liste des fichiers Markdown.
pub const BLACKBOARD_FILES: [&str; 8] = [
    "specs.md",
    "audit.md",
    "plan.md",
    "review.md",
    "exploration.md",
    "test_report.md",
    "fix.md",
    "architecture.md",
];

// --- Étape 19 : parser manuel ---

/// Extrait le bloc frontmatter `--\n...\n---` en tête de `text` et parse les
/// lignes `clé: valeur` (les commentaires après `#` sont ignorés).
///
/// Erreurs : frontmatter absent, `---` mal formé, clé inconnue, valeur
/// invalide pour le vocabulaire fermé.
pub fn parse_frontmatter(text: &str) -> Result<Vec<(String, String)>> {
    let trimmed = text.trim_start_matches('\u{feff}');
    let rest = trimmed
        .strip_prefix("---")
        .ok_or_else(|| anyhow::anyhow!("Missing frontmatter: file must start with `---`"))?;
    // La ligne d'ouverture doit être exactement `---` (pas `--- foo`).
    let rest = rest
        .strip_prefix('\n')
        .or_else(|| rest.strip_prefix("\r\n"))
        .ok_or_else(|| anyhow::anyhow!("Malformed frontmatter: opening `---` must be alone on its line"))?;
    let end = rest
        .find("\n---")
        .ok_or_else(|| anyhow::anyhow!("Malformed frontmatter: missing closing `---`"))?;
    let head = &rest[..end];
    let mut out = Vec::new();
    for line in head.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let (k, v) = line
            .split_once(':')
            .ok_or_else(|| anyhow::anyhow!("Malformed frontmatter line `{line}` (expected `key: value`)"))?;
        let key = k.trim();
        // Ignore les commentaires après `#`.
        let value = v.split('#').next().unwrap_or("").trim();
        match key {
            "status" | "base_branch" | "verdict" | "gate" => {
                out.push((key.to_string(), value.to_string()));
            }
            other => bail!("Unknown frontmatter key `{other}` (vocabulary: status, base_branch, verdict, gate)"),
        }
    }
    Ok(out)
}

/// Parse le frontmatter de `specs.md`.
pub fn parse_spec_frontmatter(text: &str) -> Result<SpecFrontmatter> {
    let pairs = parse_frontmatter(text)?;
    let mut status = None;
    let mut base_branch = None;
    for (k, v) in &pairs {
        match k.as_str() {
            "status" => status = Some(Status::parse(v)?),
            "base_branch" => base_branch = Some(v.clone()),
            _ => {}
        }
    }
    Ok(SpecFrontmatter {
        status: status.ok_or_else(|| anyhow::anyhow!("Missing `status` in specs.md frontmatter"))?,
        base_branch: base_branch
            .ok_or_else(|| anyhow::anyhow!("Missing `base_branch` in specs.md frontmatter"))?,
    })
}

/// Parse le frontmatter de `audit.md`.
pub fn parse_audit_frontmatter(text: &str) -> Result<AuditFrontmatter> {
    let pairs = parse_frontmatter(text)?;
    let mut verdict = None;
    let mut gate = None;
    for (k, v) in &pairs {
        match k.as_str() {
            "verdict" => verdict = Some(Verdict::parse(v)?),
            "gate" => gate = Some(Gate::parse(v)?),
            _ => {}
        }
    }
    Ok(AuditFrontmatter {
        verdict: verdict.ok_or_else(|| anyhow::anyhow!("Missing `verdict` in audit.md frontmatter"))?,
        gate: gate.ok_or_else(|| anyhow::anyhow!("Missing `gate` in audit.md frontmatter"))?,
    })
}

/// Parse le frontmatter de `plan.md`.
pub fn parse_plan_frontmatter(text: &str) -> Result<PlanFrontmatter> {
    let pairs = parse_frontmatter(text)?;
    let mut status = None;
    for (k, v) in &pairs {
        if k == "status" {
            status = Some(Status::parse(v)?);
        }
    }
    Ok(PlanFrontmatter {
        status: status.ok_or_else(|| anyhow::anyhow!("Missing `status` in plan.md frontmatter"))?,
    })
}

/// Parse le frontmatter de `review.md`.
pub fn parse_review_frontmatter(text: &str) -> Result<ReviewFrontmatter> {
    let pairs = parse_frontmatter(text)?;
    let mut verdict = None;
    for (k, v) in &pairs {
        if k == "verdict" {
            verdict = Some(Verdict::parse(v)?);
        }
    }
    Ok(ReviewFrontmatter {
        verdict: verdict.ok_or_else(|| anyhow::anyhow!("Missing `verdict` in review.md frontmatter"))?,
    })
}

/// Lit et parse le frontmatter d'un fichier du Blackboard depuis le disque.
pub fn read_frontmatter_file(path: &Path) -> Result<Vec<(String, String)>> {
    let text = read_to_string(path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    parse_frontmatter(&text)
}

// --- Étape 20 : déduction de phase ---

/// Les 5 phases du pipeline + fin de pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Phase1Spec,
    Phase2Audit,
    Phase3Plan,
    Phase4Exec,
    Phase5Review,
    EndOfPipeline,
}

impl Phase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Phase::Phase1Spec => "Phase 1 (Spec)",
            Phase::Phase2Audit => "Phase 2 (Audit)",
            Phase::Phase3Plan => "Phase 3 (Plan)",
            Phase::Phase4Exec => "Phase 4 (Exec)",
            Phase::Phase5Review => "Phase 5 (Review)",
            Phase::EndOfPipeline => "Fin de pipeline",
        }
    }

    /// Pilote actif de la phase (spec section 2).
    pub fn pilot(&self) -> &'static str {
        match self {
            Phase::Phase1Spec => "%specifier%",
            Phase::Phase2Audit => "%auditor%",
            Phase::Phase3Plan => "%planner%",
            Phase::Phase4Exec => "%lead%",
            Phase::Phase5Review => "%reviewer%",
            Phase::EndOfPipeline => "",
        }
    }
}

/// Déduit la phase courante uniquement des frontmatters des 4 fichiers
/// (table de vérité de la spec section 2).
pub fn deduce_phase(
    spec: &SpecFrontmatter,
    audit: &AuditFrontmatter,
    plan: &PlanFrontmatter,
    review: &ReviewFrontmatter,
) -> Phase {
    if review.verdict == Verdict::Approved {
        return Phase::EndOfPipeline;
    }
    match spec.status {
        Status::Draft => Phase::Phase1Spec,
        Status::Locked => match audit.gate {
            Gate::Pending => Phase::Phase2Audit,
            Gate::Approved => match plan.status {
                Status::Draft => Phase::Phase3Plan,
                Status::Approved => match review.verdict {
                    // C56 : CHANGES_REQUESTED -> retour Phase 1 (specifier).
                    Verdict::Pending => Phase::Phase4Exec,
                    Verdict::ChangesRequested => Phase::Phase1Spec,
                    _ => Phase::Phase5Review,
                },
                Status::Locked => Phase::Phase3Plan,
            },
        },
        Status::Approved => Phase::Phase1Spec,
    }
}

/// Déduit la phase courante depuis le dossier Blackboard `dir`.
///
/// `dir` doit contenir les 4 fichiers ; sinon erreur explicite.
pub fn current_phase(dir: &Path) -> Result<Phase> {
    let read = |name: &str| -> Result<String> {
        let p = dir.join(name);
        read_to_string(&p).with_context(|| format!("Unable to read `{}`", p.display()))
    };
    let spec = parse_spec_frontmatter(&read("specs.md")?)?;
    let audit = parse_audit_frontmatter(&read("audit.md")?)?;
    let plan = parse_plan_frontmatter(&read("plan.md")?)?;
    let review = parse_review_frontmatter(&read("review.md")?)?;
    Ok(deduce_phase(&spec, &audit, &plan, &review))
}

/// Phase courante du projet courant (dossier harness du cwd).
/// API volontaire pour tests (le REPL passe par `current_phase`, étape 41).
#[allow(dead_code)]
pub fn current_project_phase() -> Result<Phase> {
    let dir = crate::harness::project_harness_dir()?;
    current_phase(&dir)
}

// --- Étape 21 : écriture par le harnais seul ---

/// Sépare un fichier Blackboard en (frontmatter brut, corps Markdown).
fn split_frontmatter_body(text: &str) -> Result<(String, String)> {
    let trimmed = text.trim_start_matches('\u{feff}');
    let rest = trimmed
        .strip_prefix("---")
        .ok_or_else(|| anyhow::anyhow!("Missing frontmatter: file must start with `---`"))?;
    let rest = rest
        .strip_prefix('\n')
        .or_else(|| rest.strip_prefix("\r\n"))
        .ok_or_else(|| anyhow::anyhow!("Malformed frontmatter: opening `---` must be alone on its line"))?;
    let end = rest
        .find("\n---")
        .ok_or_else(|| anyhow::anyhow!("Malformed frontmatter: missing closing `---`"))?;
    let head = rest[..end].to_string();
    let body = rest[end + 4..].to_string();
    Ok((head, body))
}

/// Réassemble frontmatter + corps.
fn join_frontmatter_body(frontmatter: &str, body: &str) -> String {
    format!("---\n{}\n---{}", frontmatter.trim_end_matches('\n'), body)
}

/// **Écriture agent** : remplace uniquement le corps Markdown du fichier,
/// en préservant intégralement le frontmatter existant. Les agents n'écrivent
/// jamais de `---`.
pub fn write_body(dir: &Path, file: &str, body: &str) -> Result<()> {
    let path = dir.join(file);
    let text = read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let (fm, _) = split_frontmatter_body(&text)?;
    let content = join_frontmatter_body(&fm, body.trim_start_matches('\n'));
    write(&path, content).with_context(|| format!("Unable to write `{}`", path.display()))?;
    Ok(())
}

/// **Écriture harnais seul** : réécrit le bloc frontmatter `---` (clés
/// `clé: valeur`) en préservant le corps Markdown existant.
/// API volontaire pour tests (le harnais passe par `update_frontmatter_typed`).
#[allow(dead_code)]
pub fn write_frontmatter(dir: &Path, file: &str, frontmatter: &str) -> Result<()> {
    let path = dir.join(file);
    let text = read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let (_, body) = split_frontmatter_body(&text)?;
    let content = join_frontmatter_body(frontmatter, &body);
    write(&path, content).with_context(|| format!("Unable to write `{}`", path.display()))?;
    Ok(())
}

/// Met à jour des clés du frontmatter en préservant les autres clés et le
/// corps (écriture harnais seul).
pub fn update_frontmatter_typed(dir: &Path, file: &str, updates: &[(&str, &str)]) -> Result<()> {
    let path = dir.join(file);
    let text = read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let (head, body) = split_frontmatter_body(&text)?;
    let mut lines: Vec<String> = head.lines().map(|l| l.to_string()).collect();
    for (key, value) in updates {
        let new_line = format!("{key}: {value}");
        if let Some(existing) = lines.iter_mut().find(|l| {
            l.split_once(':').map(|(k, _)| k.trim() == *key).unwrap_or(false)
        }) {
            *existing = new_line;
        } else {
            lines.push(new_line);
        }
    }
    let content = join_frontmatter_body(&lines.join("\n"), &body);
    write(&path, content).with_context(|| format!("Unable to write `{}`", path.display()))?;
    Ok(())
}

/// Crée un fichier Blackboard complet (frontmatter + corps) — utilisé par
/// l'initialisation. API volontaire pour tests unitaires.
#[allow(dead_code)]
pub fn write_blackboard_file(dir: &Path, file: &str, frontmatter: &str, body: &str) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let content = join_frontmatter_body(frontmatter, body.trim_start_matches('\n'));
    write(dir.join(file), content)
        .with_context(|| format!("Unable to write `{}`", dir.join(file).display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = env::temp_dir().join(format!("penpen-fm-{tag}-{}-{}", std::process::id(), crate::harness::timestamp()));
        let _ = std::fs::remove_dir_all(&d);
        create_dir_all(&d).unwrap();
        d
    }

    // --- Étape 19 : parser ---

    #[test]
    fn parse_valid_spec_frontmatter() {
        let fm = parse_spec_frontmatter("---\nstatus: DRAFT\nbase_branch: main\n---\n\n# Corps\n").unwrap();
        assert_eq!(fm.status, Status::Draft);
        assert_eq!(fm.base_branch, "main");
    }

    #[test]
    fn parse_ignores_comments_after_hash() {
        let text = "---\nverdict: GO # GO | BLOCKED\ngate: PENDING # PENDING | APPROVED\n---\n";
        let fm = parse_audit_frontmatter(text).unwrap();
        assert_eq!(fm.verdict, Verdict::Go);
        assert_eq!(fm.gate, Gate::Pending);
    }

    #[test]
    fn parse_missing_frontmatter_is_error() {
        assert!(parse_frontmatter("# Sans frontmatter\n").is_err());
    }

    #[test]
    fn parse_malformed_frontmatter_is_error() {
        // `---` ouvrant non seul sur sa ligne.
        assert!(parse_frontmatter("--- status: DRAFT\n---\n").is_err());
        // Pas de `---` fermant.
        assert!(parse_frontmatter("---\nstatus: DRAFT\n").is_err());
    }

    #[test]
    fn parse_unknown_key_is_error() {
        assert!(parse_frontmatter("---\nfoo: bar\n---\n").is_err());
    }

    #[test]
    fn parse_invalid_values_are_errors() {
        assert!(parse_spec_frontmatter("---\nstatus: WIP\nbase_branch: main\n---\n").is_err());
        assert!(parse_audit_frontmatter("---\nverdict: MAYBE\ngate: PENDING\n---\n").is_err());
        assert!(parse_audit_frontmatter("---\nverdict: GO\ngate: MAYBE\n---\n").is_err());
        assert!(parse_review_frontmatter("---\nverdict: MAYBE\n---\n").is_err());
    }

    #[test]
    fn parse_missing_required_key_is_error() {
        assert!(parse_spec_frontmatter("---\nstatus: DRAFT\n---\n").is_err());
        assert!(parse_plan_frontmatter("---\nbase_branch: main\n---\n").is_err());
    }

    #[test]
    fn parse_all_verdict_and_status_values() {
        for (v, _) in [("PENDING", Verdict::Pending), ("GO", Verdict::Go), ("BLOCKED", Verdict::Blocked), ("APPROVED", Verdict::Approved), ("CHANGES_REQUESTED", Verdict::ChangesRequested)] {
            assert!(Verdict::parse(v).is_ok(), "verdict {v}");
        }
        for (v, _) in [("DRAFT", Status::Draft), ("LOCKED", Status::Locked), ("APPROVED", Status::Approved)] {
            assert!(Status::parse(v).is_ok(), "status {v}");
        }
    }

    // --- Étape 20 : table de vérité des phases ---

    fn spec(status: Status) -> SpecFrontmatter {
        SpecFrontmatter { status, base_branch: "main".into() }
    }
    fn audit(verdict: Verdict, gate: Gate) -> AuditFrontmatter {
        AuditFrontmatter { verdict, gate }
    }
    fn plan(status: Status) -> PlanFrontmatter {
        PlanFrontmatter { status }
    }
    fn review(verdict: Verdict) -> ReviewFrontmatter {
        ReviewFrontmatter { verdict }
    }

    #[test]
    fn phase_truth_table() {
        // Phase 1 : specs DRAFT.
        assert_eq!(
            deduce_phase(&spec(Status::Draft), &audit(Verdict::Pending, Gate::Pending), &plan(Status::Draft), &review(Verdict::Pending)),
            Phase::Phase1Spec
        );
        // Phase 2 : specs LOCKED + audit gate PENDING.
        assert_eq!(
            deduce_phase(&spec(Status::Locked), &audit(Verdict::Pending, Gate::Pending), &plan(Status::Draft), &review(Verdict::Pending)),
            Phase::Phase2Audit
        );
        // Phase 3 : audit gate APPROVED + plan DRAFT.
        assert_eq!(
            deduce_phase(&spec(Status::Locked), &audit(Verdict::Go, Gate::Approved), &plan(Status::Draft), &review(Verdict::Pending)),
            Phase::Phase3Plan
        );
        // Phase 4 : plan APPROVED + review PENDING.
        assert_eq!(
            deduce_phase(&spec(Status::Locked), &audit(Verdict::Go, Gate::Approved), &plan(Status::Approved), &review(Verdict::Pending)),
            Phase::Phase4Exec
        );
        // Phase 4 aussi avec review CHANGES_REQUESTED.
        assert_eq!(
            deduce_phase(&spec(Status::Locked), &audit(Verdict::Go, Gate::Approved), &plan(Status::Approved), &review(Verdict::ChangesRequested)),
            Phase::Phase4Exec
        );
        // Phase 5 : plan APPROVED + review verdict autre (ex. GO en reprise).
        assert_eq!(
            deduce_phase(&spec(Status::Locked), &audit(Verdict::Go, Gate::Approved), &plan(Status::Approved), &review(Verdict::Go)),
            Phase::Phase5Review
        );
        // Fin de pipeline : review APPROVED (prioritaire sur tout).
        assert_eq!(
            deduce_phase(&spec(Status::Draft), &audit(Verdict::Pending, Gate::Pending), &plan(Status::Draft), &review(Verdict::Approved)),
            Phase::EndOfPipeline
        );
    }

    #[test]
    fn current_phase_reads_dir() {
        let dir = tmp_dir("phase");
        write_blackboard_file(&dir, "specs.md", "status: DRAFT\nbase_branch: main", "# spec").unwrap();
        write_blackboard_file(&dir, "audit.md", "verdict: PENDING\ngate: PENDING", "# audit").unwrap();
        write_blackboard_file(&dir, "plan.md", "status: DRAFT", "# plan").unwrap();
        write_blackboard_file(&dir, "review.md", "verdict: PENDING", "# review").unwrap();
        assert_eq!(current_phase(&dir).unwrap(), Phase::Phase1Spec);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn review_frontmatter_accepts_verdict_only() {
        // Vocabulaire spec : `pass` n'existe pas dans review.md.
        let fm = parse_review_frontmatter("---\nverdict: PENDING\n---\n\n# review\n").unwrap();
        assert_eq!(fm.verdict, Verdict::Pending);
        assert!(parse_frontmatter("---\nverdict: PENDING\npass: 1\n---\n").is_err());
    }

    #[test]
    fn phase_labels_and_pilots() {
        assert_eq!(Phase::Phase1Spec.pilot(), "%specifier%");
        assert_eq!(Phase::Phase5Review.pilot(), "%reviewer%");
        assert!(!Phase::Phase4Exec.as_str().is_empty());
    }

    // --- Étape 21 : écriture corps vs frontmatter ---

    #[test]
    fn write_body_preserves_frontmatter() {
        let dir = tmp_dir("body");
        write_blackboard_file(&dir, "specs.md", "status: DRAFT\nbase_branch: main", "# old body").unwrap();
        write_body(&dir, "specs.md", "# Nouveau corps\n\ntexte agent\n").unwrap();
        let content = read_to_string(dir.join("specs.md")).unwrap();
        assert!(content.starts_with("---\nstatus: DRAFT\nbase_branch: main\n---"), "fm preserved: {content}");
        assert!(content.contains("# Nouveau corps\n\ntexte agent\n"));
        assert!(!content.contains("# old body"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_frontmatter_preserves_body() {
        let dir = tmp_dir("fm");
        write_blackboard_file(&dir, "audit.md", "verdict: PENDING\ngate: PENDING", "# Corps audit\n\n- point\n").unwrap();
        write_frontmatter(&dir, "audit.md", "verdict: GO\ngate: APPROVED").unwrap();
        let content = read_to_string(dir.join("audit.md")).unwrap();
        assert!(content.starts_with("---\nverdict: GO\ngate: APPROVED\n---"), "fm rewritten: {content}");
        assert!(content.contains("# Corps audit\n\n- point\n"), "body preserved: {content}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_frontmatter_typed_preserves_other_keys_and_body() {
        let dir = tmp_dir("upd");
        write_blackboard_file(&dir, "review.md", "verdict: PENDING", "# review body").unwrap();
        update_frontmatter_typed(&dir, "review.md", &[("verdict", "APPROVED")]).unwrap();
        let content = read_to_string(dir.join("review.md")).unwrap();
        assert!(content.contains("verdict: APPROVED"));
        assert!(content.contains("# review body"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_body_requires_existing_frontmatter() {
        let dir = tmp_dir("nofm");
        write(dir.join("specs.md"), "# pas de frontmatter\n").unwrap();
        assert!(write_body(&dir, "specs.md", "# x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
