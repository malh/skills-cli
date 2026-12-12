use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::{Result, SkillsError};

const IGNORED_DIRS: &[&str] = &[".git", "__pycache__", "__pypackages__"];
const IGNORED_FILES: &[&str] = &["metadata.json"];

/// Per vercel-labs/skills v2 lockfile spec:
/// A text file contains no NUL byte; replace each CRLF (`\r\n`) with LF (`\n`).
/// Binary files (containing any `0x00`) are left untouched.
fn normalize_text_crlf(buf: &[u8]) -> Cow<'_, [u8]> {
    if buf.contains(&0x00) || !buf.contains(&0x0d) {
        return Cow::Borrowed(buf);
    }
    let mut out = Vec::with_capacity(buf.len());
    let mut i = 0;
    while i < buf.len() {
        if buf[i] == 0x0d && i + 1 < buf.len() && buf[i + 1] == 0x0a {
            i += 1;
            continue;
        }
        out.push(buf[i]);
        i += 1;
    }
    Cow::Owned(out)
}

struct CollectedFile {
    rel_path: String,
    abs_path: PathBuf,
}

fn relative_slash_path(root: &Path, path: &Path) -> Result<String> {
    let rel = path
        .strip_prefix(root)
        .map_err(|_| SkillsError::PathOutsideRoot {
            path: path.to_path_buf(),
            root: root.to_path_buf(),
        })?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        if let Component::Normal(s) = comp {
            let text = s.to_str().ok_or_else(|| SkillsError::NonUtf8Path {
                path: path.to_path_buf(),
            })?;
            parts.push(text);
        }
    }
    Ok(parts.join("/"))
}

fn collect_files(
    dir: &Path,
    root_real: &Path,
    limit_real: &Path,
    visited_dirs: &mut HashSet<PathBuf>,
    out: &mut Vec<CollectedFile>,
) -> Result<()> {
    let entries = fs::read_dir(dir)
        .map_err(|e| SkillsError::io(format!("reading directory {}", dir.display()), e))?;

    for entry in entries {
        let entry =
            entry.map_err(|e| SkillsError::io(format!("reading entry in {}", dir.display()), e))?;
        let file_name_os = entry.file_name();
        let Some(name) = file_name_os.to_str() else {
            return Err(SkillsError::NonUtf8Path { path: entry.path() });
        };
        let abs = entry.path();
        let meta = fs::symlink_metadata(&abs)
            .map_err(|e| SkillsError::io(format!("lstat {}", abs.display()), e))?;
        let ft = meta.file_type();

        if ft.is_dir() {
            if IGNORED_DIRS.contains(&name) {
                continue;
            }
            let real = fs::canonicalize(&abs)
                .map_err(|e| SkillsError::io(format!("realpath {}", abs.display()), e))?;
            if visited_dirs.insert(real) {
                collect_files(&abs, root_real, limit_real, visited_dirs, out)?;
            }
            continue;
        }

        if ft.is_symlink() {
            let Ok(real) = fs::canonicalize(&abs) else {
                // Broken symlink: skipped per spec.
                continue;
            };
            if !real.starts_with(limit_real) {
                continue;
            }
            if let Ok(rel_from_limit) = real.strip_prefix(limit_real)
                && rel_from_limit
                    .components()
                    .any(|c| matches!(c, Component::Normal(s) if s == ".git"))
            {
                continue;
            }
            let target_meta = fs::symlink_metadata(&real)
                .map_err(|e| SkillsError::io(format!("lstat {}", real.display()), e))?;
            if target_meta.is_dir() {
                if IGNORED_DIRS.contains(&name) {
                    continue;
                }
                if visited_dirs.insert(real) {
                    collect_files(&abs, root_real, limit_real, visited_dirs, out)?;
                }
            } else if target_meta.is_file() {
                if IGNORED_FILES.contains(&name) {
                    continue;
                }
                let rel_path = relative_slash_path(root_real, &abs)?;
                out.push(CollectedFile {
                    rel_path,
                    abs_path: real,
                });
            }
            continue;
        }

        if ft.is_file() {
            if IGNORED_FILES.contains(&name) {
                continue;
            }
            let rel_path = relative_slash_path(root_real, &abs)?;
            out.push(CollectedFile {
                rel_path,
                abs_path: abs,
            });
        }
    }
    Ok(())
}

/// Computes the deterministic SHA-256 content hash for a skill directory,
/// matching the `vercel-labs/skills` lockfile v2 `computedHash` specification.
pub fn compute_skill_hash(skill_dir: &Path) -> Result<String> {
    compute_skill_hash_with_limit(skill_dir, None)
}

pub(crate) fn compute_skill_hash_with_limit(
    skill_dir: &Path,
    symlink_limit_dir: Option<&Path>,
) -> Result<String> {
    let root_real = fs::canonicalize(skill_dir)
        .map_err(|e| SkillsError::io(format!("realpath {}", skill_dir.display()), e))?;
    let limit_real = match symlink_limit_dir {
        Some(limit) => fs::canonicalize(limit)
            .map_err(|e| SkillsError::io(format!("realpath {}", limit.display()), e))?,
        None => root_real.clone(),
    };

    let mut visited_dirs = HashSet::new();
    visited_dirs.insert(root_real.clone());
    let mut files = Vec::new();
    collect_files(
        &root_real,
        &root_real,
        &limit_real,
        &mut visited_dirs,
        &mut files,
    )?;

    // Sort by raw UTF-8 bytes of relative /-separated path.
    files.sort_by(|a, b| a.rel_path.as_bytes().cmp(b.rel_path.as_bytes()));

    let mut hasher = Sha256::new();
    for file in files {
        let raw = xx::file::read(&file.abs_path)?;
        let content = normalize_text_crlf(&raw);
        let len_ascii = content.len().to_string();

        hasher.update(file.rel_path.as_bytes());
        hasher.update([0u8]);
        hasher.update(len_ascii.as_bytes());
        hasher.update([0u8]);
        hasher.update(content.as_ref());
    }

    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn hash_official_vector_empty_dir() {
        let dir = TempDir::new().unwrap();
        assert_eq!(
            compute_skill_hash(dir.path()).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn hash_official_vector_single_skill_md() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("SKILL.md"), "# hi\n").unwrap();
        assert_eq!(
            compute_skill_hash(dir.path()).unwrap(),
            "93c36952d8843b33e68ae970ebabcc03e1687c9bb0dd1ecaf357060318952f55"
        );
    }

    #[test]
    fn hash_official_vector_nested_docs() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("SKILL.md"), "a\n").unwrap();
        fs::create_dir_all(dir.path().join("docs")).unwrap();
        fs::write(dir.path().join("docs/b.md"), "b\n").unwrap();
        assert_eq!(
            compute_skill_hash(dir.path()).unwrap(),
            "b22c4d22aa319d2924312fa18fcbfedc88fa89c74dbd8f298c683e1caf7b7f24"
        );
    }

    #[test]
    fn hash_normalizes_crlf_for_text_but_not_binary() {
        let dir_lf = TempDir::new().unwrap();
        let dir_crlf = TempDir::new().unwrap();
        fs::write(dir_lf.path().join("SKILL.md"), "# hi\nline2\n").unwrap();
        fs::write(dir_crlf.path().join("SKILL.md"), "# hi\r\nline2\r\n").unwrap();
        assert_eq!(
            compute_skill_hash(dir_crlf.path()).unwrap(),
            compute_skill_hash(dir_lf.path()).unwrap()
        );

        let bin_lf = TempDir::new().unwrap();
        let bin_crlf = TempDir::new().unwrap();
        fs::write(bin_lf.path().join("blob.bin"), [0x00, 0x0a, 0x01]).unwrap();
        fs::write(bin_crlf.path().join("blob.bin"), [0x00, 0x0d, 0x0a, 0x01]).unwrap();
        assert_ne!(
            compute_skill_hash(bin_crlf.path()).unwrap(),
            compute_skill_hash(bin_lf.path()).unwrap()
        );
    }

    #[test]
    fn hash_ignores_git_pycache_pypackages_and_metadata_json() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("SKILL.md"), "# hi\n").unwrap();
        fs::write(dir.path().join("metadata.json"), "{\"ignored\":true}\n").unwrap();
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::create_dir_all(dir.path().join("__pycache__")).unwrap();
        fs::write(dir.path().join("__pycache__/a.pyc"), [0x00, 0x01]).unwrap();
        fs::create_dir_all(dir.path().join("__pypackages__")).unwrap();
        fs::write(dir.path().join("__pypackages__/pkg.py"), "x = 1\n").unwrap();

        assert_eq!(
            compute_skill_hash(dir.path()).unwrap(),
            "93c36952d8843b33e68ae970ebabcc03e1687c9bb0dd1ecaf357060318952f55"
        );
    }
}
