//! Pure scope rules shared between outline checks and the tester sandbox.

const ALWAYS_IN_SCOPE: [&str; 12] = [
    ".gitignore",
    "Cargo.lock",
    "Gemfile.lock",
    "bun.lock",
    "composer.lock",
    "flake.lock",
    "go.sum",
    "package-lock.json",
    "pnpm-lock.yaml",
    "poetry.lock",
    "uv.lock",
    "yarn.lock",
];

/// Returns `true` for lockfiles and `.gitignore` that tooling may update regardless of outline scope.
pub fn is_always_in_scope(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or_default();
    ALWAYS_IN_SCOPE.contains(&name)
}
