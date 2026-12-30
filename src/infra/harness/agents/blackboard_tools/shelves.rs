//! Where the explorations are. Each lane writes on its own shelf and reads those of the
//! others, so that nothing is searched twice.
use crate::infra::harness::board::folders::{
    DELIVERABLES_DIR, explorations_dir, pinned_explorations_dir, plan_explorations_dir,
};
use crate::infra::harness::lane::Actor;
use crate::infra::harness::workspace::citations::{Anchors, Code};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use std::path::{Path, PathBuf};

/// Absences and uniqueness cannot be hashed.
const CODE_MOVED_ON: &str = "> The code changed since this was written. Line numbers next to \
     paths are updated. Check again what it says is absent, missing or the only one.\n\n";
/// Beside the notes, out of their listings.
const CITATIONS_DIR: &str = ".citations";
const PREFIXES: [&str; 3] = ["pinned", "spec", "plan"];

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Written {
    commit: String,
    anchors: Anchors,
}

pub(super) struct Shelf {
    pub path: PathBuf,
    /// In names and labels. Empty for that of the reader.
    pub prefix: &'static str,
    pub durable: bool,
}

impl Shelf {
    pub fn label(&self, file_name: &str) -> String {
        match self.prefix {
            "" => file_name.to_string(),
            prefix => format!("{prefix}/{file_name}"),
        }
    }
}

fn named_dir(dir: &Path, prefix: &str) -> PathBuf {
    match prefix {
        "pinned" => pinned_explorations_dir(dir),
        "plan" => plan_explorations_dir(dir),
        _ => dir.join("explorations"),
    }
}

/// That of the reader first, then by how long they are meant to hold.
pub(super) fn shelves(actor: &Actor, dir: &Path) -> Vec<Shelf> {
    let own = explorations_dir(actor, dir);
    let mut shelves = vec![Shelf {
        path: own.clone(),
        prefix: "",
        durable: false,
    }];
    for prefix in PREFIXES {
        let path = named_dir(dir, prefix);
        if path != own {
            shelves.push(Shelf {
                path,
                prefix,
                durable: prefix == "pinned",
            });
        }
    }
    shelves
}

/// `plan/explorations-2` as its shelf and its name, whatever the lane of the reader.
pub(super) fn split_prefix(dir: &Path, name: &str) -> Option<(Shelf, String)> {
    let (prefix, rest) = name.split_once('/')?;
    let prefix = PREFIXES.into_iter().find(|v| *v == prefix)?;
    let shelf = Shelf {
        path: named_dir(dir, prefix),
        prefix,
        durable: prefix == "pinned",
    };
    Some((shelf, rest.to_string()))
}

/// Unique on the whole board, as a reader sees several shelves at once.
pub(super) fn next_file_name(dir: &Path) -> String {
    let mut folders: Vec<PathBuf> = PREFIXES.iter().map(|v| named_dir(dir, v)).collect();
    let deliverables = std::fs::read_dir(dir.join(DELIVERABLES_DIR));
    for deliverable in deliverables.into_iter().flatten().flatten() {
        folders.push(deliverable.path().join("explorations"));
    }
    let mut max = 0usize;
    for folder in folders {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let number = name
                .strip_prefix("explorations-")
                .and_then(|v| v.strip_suffix(".md"))
                .and_then(|v| v.parse().ok());
            max = max.max(number.unwrap_or_default());
        }
    }
    format!("explorations-{}.md", max + 1)
}

pub(super) fn write_note(path: &Path, project: &Path, body: &str) -> Result<()> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        bail!("`{}` is no file", path.display());
    };
    let citations = folder.join(CITATIONS_DIR);
    std::fs::create_dir_all(&citations)
        .with_context(|| format!("Unable to create `{}`", citations.display()))?;
    let written = Written {
        commit: head_of(project),
        anchors: Code::new(project).anchors(body),
    };
    let written = serde_json::to_string_pretty(&written)?;
    let sidecar = citations.join(format!("{}.json", name.to_string_lossy()));
    crate::infra::harness::board::lock::write_whole(&sidecar, &written)?;
    crate::infra::harness::board::lock::write_whole(path, body)
}

/// With the line numbers of the code as it is now. One written by hand is as it is.
pub(super) fn read_note(path: &Path, project: &Path) -> Result<String> {
    let body = std::fs::read_to_string(path)
        .with_context(|| format!("Unable to read `{}`", path.display()))?;
    let sidecar = path.parent().zip(path.file_name()).map(|(folder, name)| {
        folder
            .join(CITATIONS_DIR)
            .join(format!("{}.json", name.to_string_lossy()))
    });
    let saved = sidecar.and_then(|v| std::fs::read_to_string(v).ok());
    let Some(written) = saved.and_then(|v| serde_json::from_str::<Written>(&v).ok()) else {
        return Ok(body);
    };
    let anchors = &written.anchors;
    // Research of the web does not age with the code.
    if anchors.is_empty() {
        return Ok(body);
    }
    let mut code = Code::new(project);
    let has_moved_on = written.commit != head_of(project) || !code.is_unchanged(anchors);
    let mut refreshed = match has_moved_on {
        true => CODE_MOVED_ON.to_string(),
        false => String::new(),
    };
    for line in body.split_inclusive('\n') {
        refreshed += &code.refresh(anchors, line);
    }
    Ok(refreshed)
}

fn head_of(project: &Path) -> String {
    match crate::infra::sys::git_in_folder(project, &["rev-parse", "-q", "--verify", "HEAD"]) {
        Ok((true, commit)) => commit.trim().to_string(),
        _ => String::new(),
    }
}
