use std::path::{Path, PathBuf};
use std::process::Command;

use strum::{AsRefStr, Display, VariantArray};
use usage_rs::ValueEnum;

use crate::error::{Result, SkillsError};
use crate::fsutil::{reject_symlink, resolve_trusted_root, write_file_atomic};
use crate::types::{DEFAULT_LINK_DIR, DEFAULT_STORE_DIR, LOCK_FILE, MANIFEST_FILE};

const BEGIN_MARKER: &str = "# >>> skills >>>";
const END_MARKER: &str = "# <<< skills <<<";

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum, Display, AsRefStr, VariantArray,
)]
#[strum(serialize_all = "kebab-case")]
pub enum MiseIntegrationMode {
    /// Emit `[settings.skills]`, `[hooks]`, `[[watch_files]]`, and `[tasks."skills:*"]` (works on stock mise)
    #[default]
    Hooks,
    /// Emit `[settings.skills]`, `[deps.skills]` (requires `experimental = true`), and `[tasks."skills:*"]`
    Deps,
    /// Emit both `[deps.skills]` and `[hooks]`/`[[watch_files]]` alongside `[settings.skills]` and tasks
    All,
}

#[derive(Debug, Clone)]
pub struct RenderMiseConfigOptions<'a> {
    pub command: &'a str,
    pub store_dir: &'a str,
    pub link_dir: &'a str,
    pub mode: MiseIntegrationMode,
}

impl Default for RenderMiseConfigOptions<'_> {
    fn default() -> Self {
        Self {
            command: "skills",
            store_dir: DEFAULT_STORE_DIR,
            link_dir: DEFAULT_LINK_DIR,
            mode: MiseIntegrationMode::Hooks,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, AsRefStr)]
#[strum(serialize_all = "kebab-case")]
pub enum MiseUpsertStatus {
    Created,
    Updated,
    Appended,
}

#[derive(Debug, Clone)]
pub struct MiseUpsertResult {
    pub path: PathBuf,
    pub status: MiseUpsertStatus,
}

fn toml_quote(s: &str) -> String {
    toml_edit::Value::from(s).to_string()
}

/// Renders the idiomatic `mise.toml` snippet following the fnox/packslip pattern.
pub fn render_mise_snippet(options: &RenderMiseConfigOptions<'_>) -> String {
    let cmd = options.command;
    let store_dir = options.store_dir;
    let link_dir = options.link_dir;
    let mode = options.mode;

    let mut sections = vec![BEGIN_MARKER.to_string()];

    sections.push(format!(
        "[settings.skills]\ndir = {}\nauto_sync = true",
        toml_quote(link_dir)
    ));

    if matches!(mode, MiseIntegrationMode::Deps | MiseIntegrationMode::All) {
        sections.push(format!(
            "# Note: [deps] requires `mise settings experimental=true`\n[deps.skills]\nauto = true\nsources = [{}, {}]\noutputs = [{}]\nrun = {}",
            toml_quote(MANIFEST_FILE),
            toml_quote(LOCK_FILE),
            toml_quote(link_dir),
            toml_quote(&format!("{cmd} install --frozen"))
        ));
    }

    if matches!(mode, MiseIntegrationMode::Hooks | MiseIntegrationMode::All) {
        sections.push(format!(
            "[hooks]\npostinstall = {}\n\n[[watch_files]]\npatterns = [{}, {}]\nrun = {}",
            toml_quote(&format!("{cmd} install")),
            toml_quote(MANIFEST_FILE),
            toml_quote(LOCK_FILE),
            toml_quote(&format!("{cmd} install"))
        ));
    }

    let install_desc = format!(
        "Install locked skills into {store_dir}/<reponame>/<skill> and link into {link_dir}"
    );
    let link_desc = format!("Re-sync relative symlinks in {link_dir}");
    sections.push(format!(
        "[tasks.\"skills:install\"]\ndescription = {}\nrun = {}\n\n[tasks.\"skills:check\"]\ndescription = \"Verify skill integrity, links, and upstream updates (CI-ready)\"\nrun = {}\n\n[tasks.\"skills:update\"]\ndescription = \"Update skills from upstream repos and refresh links\"\nrun = {}\n\n[tasks.\"skills:link\"]\ndescription = {}\nrun = {}",
        toml_quote(&install_desc),
        toml_quote(&format!("{cmd} install")),
        toml_quote(&format!("{cmd} check")),
        toml_quote(&format!("{cmd} update")),
        toml_quote(&link_desc),
        toml_quote(&format!("{cmd} link")),
    ));

    sections.push(END_MARKER.to_string());
    format!("{}\n", sections.join("\n\n"))
}

/// Writes or idempotently updates the managed `# >>> skills >>>` block inside `mise.toml`.
pub fn upsert_mise_toml(
    cwd: &Path,
    options: &RenderMiseConfigOptions<'_>,
) -> Result<MiseUpsertResult> {
    let trusted_cwd = resolve_trusted_root(cwd)?;
    let mise_path = trusted_cwd.join("mise.toml");
    reject_symlink(&mise_path)?;
    let snippet = render_mise_snippet(options);

    if !mise_path.exists() {
        write_file_atomic(&mise_path, snippet.as_bytes())?;
        return Ok(MiseUpsertResult {
            path: mise_path,
            status: MiseUpsertStatus::Created,
        });
    }

    let existing = xx::file::read_to_string(&mise_path)?;

    let begin_idx = existing.find(BEGIN_MARKER);
    let end_idx = existing.find(END_MARKER);

    let (merged, status) = match (begin_idx, end_idx) {
        (Some(b), Some(e)) if e > b => {
            let before = &existing[..b];
            let after_raw = &existing[e + END_MARKER.len()..];
            let after = after_raw
                .strip_prefix("\r\n")
                .or_else(|| after_raw.strip_prefix('\n'))
                .unwrap_or(after_raw);
            (
                format!("{before}{snippet}{after}"),
                MiseUpsertStatus::Updated,
            )
        }
        (Some(_), _) | (_, Some(_)) => {
            return Err(SkillsError::MalformedMiseMarkers {
                path: mise_path,
                begin: BEGIN_MARKER,
                end: END_MARKER,
            });
        }
        (None, None) => {
            let sep = if existing.ends_with("\n\n") {
                ""
            } else if existing.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            (
                format!("{existing}{sep}{snippet}"),
                MiseUpsertStatus::Appended,
            )
        }
    };

    merged
        .parse::<toml_edit::DocumentMut>()
        .map_err(|source| SkillsError::MiseTomlMerge {
            path: mise_path.clone(),
            source,
        })?;

    write_file_atomic(&mise_path, merged.as_bytes())?;
    Ok(MiseUpsertResult {
        path: mise_path,
        status,
    })
}

/// Optionally invokes `mise skills sync --dir <link_dir>` so packslip-shipped tool skills
/// stay synchronized in the same `.agents/skills` directory.
pub(crate) fn run_mise_skills_sync(cwd: &Path, link_dir: &str) -> bool {
    Command::new("mise")
        .args(["skills", "sync", "--dir", link_dir])
        .current_dir(cwd)
        .output()
        .is_ok_and(|out| out.status.success())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn upsert_rejects_duplicate_hooks_and_malformed_markers() {
        let dir = TempDir::new().unwrap();
        let mise_path = dir.path().join("mise.toml");
        let original = "[hooks]\npostinstall = \"echo hi\"\n";
        fs::write(&mise_path, original).unwrap();

        let err = upsert_mise_toml(dir.path(), &RenderMiseConfigOptions::default()).unwrap_err();
        assert!(err.to_string().contains("invalid TOML"));
        // Original file must remain intact on failure.
        assert_eq!(fs::read_to_string(&mise_path).unwrap(), original);

        let broken = "# >>> skills >>>\n[settings.skills]\ndir = \".agents/skills\"\n";
        fs::write(&mise_path, broken).unwrap();
        let err2 = upsert_mise_toml(dir.path(), &RenderMiseConfigOptions::default()).unwrap_err();
        assert!(err2.to_string().contains("Malformed managed skills marker"));
    }

    #[test]
    fn render_snippet_uses_custom_store_and_link_dirs() {
        let snippet = render_mise_snippet(&RenderMiseConfigOptions {
            command: "skills",
            store_dir: ".custom-store",
            link_dir: ".custom/links",
            mode: MiseIntegrationMode::Hooks,
        });
        assert!(snippet.contains(".custom-store/<reponame>/<skill>"));
        assert!(snippet.contains("dir = \".custom/links\""));
        assert!(snippet.contains("Re-sync relative symlinks in .custom/links"));
    }

    #[cfg(unix)]
    #[test]
    fn upsert_mise_toml_rejects_existing_and_dangling_symlinks() {
        use std::os::unix::fs::symlink;

        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let fake_zshrc = outside.path().join(".zshrc");

        // Dangling symlink pointing to a non-existent outside shell rc file
        let mise_link = project.path().join("mise.toml");
        symlink(&fake_zshrc, &mise_link).unwrap();
        let err =
            upsert_mise_toml(project.path(), &RenderMiseConfigOptions::default()).unwrap_err();
        assert!(matches!(err, SkillsError::UnsafeSymlink { .. }));
        assert!(!fake_zshrc.exists());

        // Existing symlink pointing to an existing outside file
        fs::write(&fake_zshrc, "# user rc\n").unwrap();
        let err2 =
            upsert_mise_toml(project.path(), &RenderMiseConfigOptions::default()).unwrap_err();
        assert!(matches!(err2, SkillsError::UnsafeSymlink { .. }));
        assert_eq!(fs::read_to_string(&fake_zshrc).unwrap(), "# user rc\n");
    }
}
