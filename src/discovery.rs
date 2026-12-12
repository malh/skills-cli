use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use log::warn;

use crate::error::{Result, SkillsError};
use crate::fsutil::{clear_dir_special_bits, copy_file_no_follow_sanitized, reject_symlink};

const SKIP_WALK_DIRS: &[&str] = &[".git", "node_modules", "target", ".agent", ".agents"];

#[derive(Debug, Clone)]
pub(crate) struct DiscoveredSkill {
    pub name: String,
    pub dir: PathBuf,
    /// Relative `/`-separated path from the repository root (None if skill is at repo root).
    pub source_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkillFrontmatter {
    pub name: String,
    pub description: String,
}

/// Extracts `name` and `description` from a `SKILL.md` YAML frontmatter block (`---` ... `---`).
pub(crate) fn parse_skill_frontmatter(raw: &str) -> Option<SkillFrontmatter> {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut lines = text.lines();
    let first = lines.next()?.trim_end_matches('\r');
    if first.trim() != "---" {
        return None;
    }

    let mut fm_lines = Vec::new();
    let mut closed = false;
    for line in lines {
        let stripped = line.trim_end_matches('\r');
        let trimmed = stripped.trim();
        if trimmed == "---" || trimmed == "..." {
            closed = true;
            break;
        }
        fm_lines.push(stripped);
    }
    if !closed {
        return None;
    }

    let mut name: Option<String> = None;
    let mut description: Option<String> = None;

    let mut i = 0;
    while i < fm_lines.len() {
        let line = fm_lines[i];
        let trimmed = line.trim_start();
        if !line.starts_with([' ', '\t'])
            && !trimmed.starts_with('#')
            && let Some((key, rest)) = line.split_once(':')
        {
            let key = key.trim();
            let val_raw = rest.trim();
            if key == "name" || key == "description" {
                let parsed = if is_yaml_block_scalar(val_raw) {
                    let mut block = Vec::new();
                    let mut j = i + 1;
                    while j < fm_lines.len() {
                        let next_line = fm_lines[j];
                        if next_line.trim().is_empty() || next_line.starts_with([' ', '\t']) {
                            block.push(next_line.trim());
                            j += 1;
                        } else {
                            break;
                        }
                    }
                    i = j.saturating_sub(1);
                    block
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ")
                } else {
                    unquote_yaml_scalar(val_raw)
                };
                if key == "name" {
                    name = Some(parsed);
                } else {
                    description = Some(parsed);
                }
            }
        }
        i += 1;
    }

    let name = name?.trim().to_string();
    let description = description?.trim().to_string();
    if name.is_empty() || description.is_empty() {
        return None;
    }
    Some(SkillFrontmatter { name, description })
}

fn is_yaml_block_scalar(val: &str) -> bool {
    let head = val.split('#').next().unwrap_or("").trim();
    let Some(rest) = head.strip_prefix('|').or_else(|| head.strip_prefix('>')) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let mut saw_chomp = false;
    let mut saw_indent = false;
    for ch in rest.chars() {
        if matches!(ch, '-' | '+') && !saw_chomp {
            saw_chomp = true;
        } else if matches!(ch, '1'..='9') && !saw_indent {
            saw_indent = true;
        } else {
            return false;
        }
    }
    true
}

fn unquote_yaml_scalar(val: &str) -> String {
    let v = val.trim();
    if let Some(rest) = v.strip_prefix('"') {
        let mut out = String::with_capacity(rest.len());
        let mut chars = rest.chars();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                },
                '"' => {
                    let trailing = chars.as_str().trim();
                    if trailing.is_empty() || trailing.starts_with('#') {
                        closed = true;
                        break;
                    }
                    out.push('"');
                }
                other => out.push(other),
            }
        }
        if closed {
            return out;
        }
    } else if let Some(rest) = v.strip_prefix('\'') {
        let mut out = String::with_capacity(rest.len());
        let mut chars = rest.chars();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            if ch == '\'' {
                if chars.clone().next() == Some('\'') {
                    chars.next();
                    out.push('\'');
                } else {
                    let trailing = chars.as_str().trim();
                    if trailing.is_empty() || trailing.starts_with('#') {
                        closed = true;
                        break;
                    }
                    out.push('\'');
                }
            } else {
                out.push(ch);
            }
        }
        if closed {
            return out;
        }
    }
    if let Some(idx) = v.find(" #") {
        v[..idx].trim().to_string()
    } else {
        v.to_string()
    }
}

/// Discovers valid `SKILL.md` directories under `repo_root` (or `repo_root/<subpath>`).
/// Rejects duplicate skill names within the same repository.
pub(crate) fn discover_skills(
    repo_root: &Path,
    subpath: Option<&str>,
) -> Result<Vec<DiscoveredSkill>> {
    let search_root = match subpath {
        Some(sub) if !sub.trim().is_empty() => {
            let sub_path = Path::new(sub);
            if sub_path.is_absolute()
                || sub_path.components().any(|c| {
                    matches!(
                        c,
                        Component::ParentDir | Component::RootDir | Component::Prefix(_)
                    )
                })
            {
                return Err(SkillsError::SubpathOutsideRepo {
                    subpath: sub.to_string(),
                });
            }
            let candidate = repo_root.join(sub_path);
            if !candidate.exists() {
                return Err(SkillsError::SubpathNotFound {
                    subpath: sub.to_string(),
                });
            }
            let root_real = fs::canonicalize(repo_root)
                .map_err(|e| SkillsError::io(format!("realpath {}", repo_root.display()), e))?;
            let cand_real = fs::canonicalize(&candidate)
                .map_err(|e| SkillsError::io(format!("realpath {}", candidate.display()), e))?;
            if !cand_real.starts_with(&root_real) {
                return Err(SkillsError::SubpathOutsideRepo {
                    subpath: sub.to_string(),
                });
            }
            candidate
        }
        _ => repo_root.to_path_buf(),
    };

    let mut found = Vec::new();
    walk_for_skills(&search_root, repo_root, true, &mut found)?;

    found.sort_by(|a, b| a.name.cmp(&b.name).then(a.source_path.cmp(&b.source_path)));

    let mut seen: HashMap<&str, &Path> = HashMap::new();
    for skill in &found {
        if let Some(prev) = seen.insert(skill.name.as_str(), skill.dir.as_path()) {
            return Err(SkillsError::DuplicateSkillName {
                skill: skill.name.clone(),
                first: prev.to_path_buf(),
                second: skill.dir.clone(),
            });
        }
    }

    Ok(found)
}

fn walk_for_skills(
    dir: &Path,
    repo_root: &Path,
    is_search_root: bool,
    out: &mut Vec<DiscoveredSkill>,
) -> Result<()> {
    let skill_md = dir.join("SKILL.md");
    if skill_md.exists() {
        let meta = fs::symlink_metadata(&skill_md)
            .map_err(|e| SkillsError::io(format!("lstat {}", skill_md.display()), e))?;
        if meta.file_type().is_symlink() {
            return Err(SkillsError::SymlinkRejected { path: skill_md });
        }
        let content = xx::file::read_to_string(&skill_md)?;
        match parse_skill_frontmatter(&content) {
            Some(fm) => {
                let source_path = relative_slash(repo_root, dir);
                out.push(DiscoveredSkill {
                    name: fm.name,
                    dir: dir.to_path_buf(),
                    source_path,
                });
                if !is_search_root {
                    return Ok(());
                }
            }
            None => {
                warn!(
                    "Skipping {}: SKILL.md missing required YAML frontmatter fields \"name\" and \"description\".",
                    skill_md.display()
                );
            }
        }
    }

    let entries = fs::read_dir(dir)
        .map_err(|e| SkillsError::io(format!("reading directory {}", dir.display()), e))?;
    let mut subdirs = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|e| SkillsError::io(format!("reading entry in {}", dir.display()), e))?;
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if SKIP_WALK_DIRS.contains(&name) {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| SkillsError::io(format!("lstat {}", path.display()), e))?;
        if meta.file_type().is_dir() {
            subdirs.push(path);
        }
    }
    subdirs.sort();

    for sub in subdirs {
        walk_for_skills(&sub, repo_root, false, out)?;
    }

    Ok(())
}

fn relative_slash(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Copies a skill directory into `dest`, rejecting ANY symlinks inside the skill,
/// copying files via open-then-inspect (`O_NOFOLLOW`), and stripping privileged
/// Unix mode bits (setuid/setgid/sticky).
pub(crate) fn copy_skill_dir_rejecting_symlinks(src: &Path, dest: &Path) -> Result<()> {
    let src_meta = fs::symlink_metadata(src)
        .map_err(|e| SkillsError::io(format!("lstat {}", src.display()), e))?;
    if src_meta.file_type().is_symlink() {
        return Err(SkillsError::SymlinkRejected {
            path: src.to_path_buf(),
        });
    }
    if !src_meta.file_type().is_dir() {
        return Err(SkillsError::NotADirectory {
            path: src.to_path_buf(),
        });
    }

    match fs::symlink_metadata(dest) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(SkillsError::UnsafeSymlink {
                path: dest.to_path_buf(),
            });
        }
        Ok(meta) if !meta.file_type().is_dir() => {
            return Err(SkillsError::NotADirectory {
                path: dest.to_path_buf(),
            });
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(dest).map_err(|e| {
                SkillsError::io(format!("creating directory {}", dest.display()), e)
            })?;
            clear_dir_special_bits(dest)?;
        }
        Err(err) => {
            return Err(SkillsError::io(
                format!("inspecting {}", dest.display()),
                err,
            ));
        }
    }

    let mut entries: Vec<_> = fs::read_dir(src)
        .map_err(|e| SkillsError::io(format!("reading {}", src.display()), e))?
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|e| SkillsError::io(format!("reading entries in {}", src.display()), e))?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let name = entry.file_name();
        if name.to_str().is_some_and(|s| SKIP_WALK_DIRS.contains(&s)) {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dest.join(&name);
        let meta = fs::symlink_metadata(&src_path)
            .map_err(|e| SkillsError::io(format!("lstat {}", src_path.display()), e))?;
        let ft = meta.file_type();

        if ft.is_symlink() {
            return Err(SkillsError::SymlinkRejected { path: src_path });
        }
        reject_symlink(&dst_path)?;
        if ft.is_dir() {
            copy_skill_dir_rejecting_symlinks(&src_path, &dst_path)?;
        } else if ft.is_file() {
            copy_file_no_follow_sanitized(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

/// Updates the `name:` field inside the YAML frontmatter of `<skill_dir>/SKILL.md`
/// when a skill is renamed during installation.
pub(crate) fn rewrite_skill_md_name(skill_dir: &Path, new_name: &str) -> Result<()> {
    let skill_md = skill_dir.join("SKILL.md");
    let raw = xx::file::read_to_string(&skill_md)?;
    let updated = rewrite_frontmatter_name_str(&raw, new_name)?;
    xx::file::write(&skill_md, updated)?;
    Ok(())
}

pub(crate) fn rewrite_frontmatter_name_str(raw: &str, new_name: &str) -> Result<String> {
    let (bom, content) = match raw.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", raw),
    };
    let line_ending = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let ends_with_newline = content.ends_with('\n');

    let lines: Vec<&str> = content
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    if lines.first().map(|l| l.trim()) != Some("---") {
        return Err(SkillsError::InvalidSkillFrontmatter {
            reason: "SKILL.md does not start with YAML frontmatter (---)".to_string(),
        });
    }

    let mut close_idx = None;
    for (idx, line) in lines.iter().enumerate().skip(1) {
        let t = line.trim();
        if t == "---" || t == "..." {
            close_idx = Some(idx);
            break;
        }
    }
    let Some(close_idx) = close_idx else {
        return Err(SkillsError::InvalidSkillFrontmatter {
            reason: "SKILL.md YAML frontmatter is not closed".to_string(),
        });
    };

    let formatted_name = format_yaml_name(new_name);
    let effective_lines = if ends_with_newline && lines.last().is_some_and(|l| l.is_empty()) {
        &lines[..lines.len() - 1]
    } else {
        &lines[..]
    };

    let mut joined = String::with_capacity(raw.len() + new_name.len() + 8);
    joined.push_str(bom);
    let mut replaced = false;
    let mut first = true;
    let mut idx = 0;

    let push_line = |buf: &mut String, is_first: &mut bool, text: &str| {
        if !*is_first {
            buf.push_str(line_ending);
        }
        *is_first = false;
        buf.push_str(text);
    };

    while idx < effective_lines.len() {
        let line = effective_lines[idx];
        if idx > 0
            && idx < close_idx
            && !line.starts_with([' ', '\t'])
            && let Some((key, rest)) = line.split_once(':')
            && key.trim() == "name"
        {
            let replacement = format!("name: {formatted_name}");
            push_line(&mut joined, &mut first, &replacement);
            replaced = true;
            idx += 1;
            if is_yaml_block_scalar(rest.trim()) {
                while idx < close_idx {
                    let cont = effective_lines[idx];
                    if cont.trim().is_empty() || cont.starts_with([' ', '\t']) {
                        idx += 1;
                    } else {
                        break;
                    }
                }
            }
            continue;
        }
        if idx == close_idx && !replaced {
            let replacement = format!("name: {formatted_name}");
            push_line(&mut joined, &mut first, &replacement);
            replaced = true;
        }
        push_line(&mut joined, &mut first, line);
        idx += 1;
    }

    if ends_with_newline {
        joined.push_str(line_ending);
    }
    Ok(joined)
}

fn format_yaml_name(name: &str) -> String {
    let needs_quote = name.is_empty()
        || name.contains([':', '#', '"', '\'', '\n', '\r'])
        || name.starts_with([
            ' ', '-', '?', '[', ']', '{', '}', '&', '*', '!', '|', '>', '%', '@', '`',
        ]);
    if needs_quote {
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn frontmatter_parse_and_rename_rewrite() {
        let raw =
            "---\nname: alpha\ndescription: |\n  Multi-line\n  skill description\n---\n\n# Body\n";
        let fm = parse_skill_frontmatter(raw).unwrap();
        assert_eq!(fm.name, "alpha");
        assert_eq!(fm.description, "Multi-line skill description");

        let rewritten = rewrite_frontmatter_name_str(raw, "custom-alpha").unwrap();
        assert!(rewritten.contains("name: custom-alpha\n"));
        assert!(rewritten.contains("# Body\n"));
        let fm2 = parse_skill_frontmatter(&rewritten).unwrap();
        assert_eq!(fm2.name, "custom-alpha");
        assert_eq!(fm2.description, "Multi-line skill description");
    }

    #[test]
    fn discover_skills_rejects_parent_dir_subpath() {
        let dir = tempfile::TempDir::new().unwrap();
        let err = discover_skills(dir.path(), Some("../outside")).unwrap_err();
        assert!(matches!(err, SkillsError::SubpathOutsideRepo { .. }));
    }

    #[test]
    fn frontmatter_escapes_inline_comments_and_block_scalar_rename() {
        let raw = concat!(
            "---\n",
            "name: \"alpha\" # inline comment\n",
            "description: \"path\\\\new \\\"quoted\\\"\"\n",
            "---\n",
            "# Body\n",
        );
        let fm = parse_skill_frontmatter(raw).unwrap();
        assert_eq!(fm.name, "alpha");
        assert_eq!(fm.description, "path\\new \"quoted\"");

        let block_name = concat!(
            "---\n",
            "name: |- # block name\n",
            "  old-name\n",
            "description: >2\n",
            "  Folded desc\n",
            "---\n",
            "# Body\n",
        );
        let fm2 = parse_skill_frontmatter(block_name).unwrap();
        assert_eq!(fm2.name, "old-name");
        assert_eq!(fm2.description, "Folded desc");

        let rewritten = rewrite_frontmatter_name_str(block_name, "new-name").unwrap();
        assert!(!rewritten.contains("old-name"));
        let fm3 = parse_skill_frontmatter(&rewritten).unwrap();
        assert_eq!(fm3.name, "new-name");
        assert_eq!(fm3.description, "Folded desc");
    }

    #[test]
    fn copy_skill_dir_skips_node_modules_and_git() {
        let src = tempfile::TempDir::new().unwrap();
        let dst = tempfile::TempDir::new().unwrap();
        fs::write(
            src.path().join("SKILL.md"),
            "---\nname: a\ndescription: b\n---\n",
        )
        .unwrap();
        fs::create_dir_all(src.path().join("node_modules/pkg")).unwrap();
        fs::write(src.path().join("node_modules/pkg/index.js"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("pkg", src.path().join("node_modules/link")).unwrap();

        copy_skill_dir_rejecting_symlinks(src.path(), dst.path()).unwrap();
        assert!(dst.path().join("SKILL.md").exists());
        assert!(!dst.path().join("node_modules").exists());
    }

    #[cfg(unix)]
    #[test]
    fn copy_skill_dir_strips_setuid_and_setgid_bits() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let src = tempfile::TempDir::new().unwrap();
        let dst = tempfile::TempDir::new().unwrap();
        let suid_bin = src.path().join("suid.sh");
        let sgid_bin = src.path().join("sgid.sh");
        fs::write(&suid_bin, "#!/bin/sh\n").unwrap();
        fs::write(&sgid_bin, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&suid_bin, fs::Permissions::from_mode(0o4755)).unwrap();
        fs::set_permissions(&sgid_bin, fs::Permissions::from_mode(0o2755)).unwrap();

        copy_skill_dir_rejecting_symlinks(src.path(), dst.path()).unwrap();

        let suid_dst_mode = fs::symlink_metadata(dst.path().join("suid.sh"))
            .unwrap()
            .mode();
        let sgid_dst_mode = fs::symlink_metadata(dst.path().join("sgid.sh"))
            .unwrap()
            .mode();
        assert_eq!(suid_dst_mode & 0o7000, 0);
        assert_eq!(suid_dst_mode & 0o777, 0o755);
        assert_eq!(sgid_dst_mode & 0o7000, 0);
        assert_eq!(sgid_dst_mode & 0o777, 0o755);
    }
}
