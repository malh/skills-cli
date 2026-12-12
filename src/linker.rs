use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::{LinkCollisionError, Result, SkillsError};
use crate::types::{
    LinkAction, LinkActionKind, LinkResult, SkillHealth, SkillsLock, SkillsManifest,
};

#[derive(Debug, Clone)]
pub(crate) struct DesiredLink {
    pub repo: String,
    pub skill: String,
    pub link_name: String,
    pub target_abs: PathBuf,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SyncLinksOptions {
    pub dry_run: bool,
    pub prune: bool,
}

impl Default for SyncLinksOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            prune: true,
        }
    }
}

/// Lexically normalizes `.` and `..` components without touching the filesystem.
pub(crate) fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Lexically resolves `path` against `base` (handling `.` and `..` without touching the filesystem),
/// so dangling symlinks resolve reliably.
pub(crate) fn resolve_lexical(base: &Path, path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    };
    normalize_lexical(&joined)
}

/// Computes a portable relative path from directory `from` to `to` (both lexical absolute paths).
pub(crate) fn relative_path(from: &Path, to: &Path) -> PathBuf {
    let from_comps: Vec<Component<'_>> = from.components().collect();
    let to_comps: Vec<Component<'_>> = to.components().collect();

    let mut common = 0;
    while common < from_comps.len()
        && common < to_comps.len()
        && from_comps[common] == to_comps[common]
    {
        common += 1;
    }

    let mut rel = PathBuf::new();
    for _ in common..from_comps.len() {
        rel.push("..");
    }
    for comp in &to_comps[common..] {
        rel.push(comp.as_os_str());
    }
    if rel.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        rel
    }
}

pub(crate) fn path_to_slash_string(path: &Path) -> String {
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => parts.push(p.as_os_str().to_string_lossy().into_owned()),
            Component::RootDir => parts.push(String::new()),
            Component::CurDir => parts.push(".".to_string()),
            Component::ParentDir => parts.push("..".to_string()),
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
        }
    }
    if parts.len() == 1 && parts[0].is_empty() {
        "/".to_string()
    } else {
        parts.join("/")
    }
}

/// Returns true iff `candidate` lies strictly inside `root` (not equal to `root`, not escaping via `..`).
pub(crate) fn is_strictly_inside(root: &Path, candidate: &Path) -> bool {
    let root_norm = resolve_lexical(Path::new("/"), root);
    let cand_norm = resolve_lexical(Path::new("/"), candidate);
    cand_norm != root_norm && cand_norm.starts_with(&root_norm)
}

/// Collects all desired links from the manifest + lockfile (or on-disk store fallback).
/// Fails loudly on cross-repo `<link-name>` collisions.
pub(crate) fn collect_desired_links(
    cwd: &Path,
    manifest: &SkillsManifest,
    lock: Option<&SkillsLock>,
) -> Result<BTreeMap<String, DesiredLink>> {
    let store_root = resolve_lexical(cwd, Path::new(&manifest.store_dir));
    let mut desired: BTreeMap<String, DesiredLink> = BTreeMap::new();

    for repo_name in manifest.repos.keys() {
        let repo_store_dir = store_root.join(repo_name);
        let locked_repo = lock.and_then(|l| l.repos.get(repo_name));

        let mut entries: Vec<(String, String)> = Vec::new();
        if let Some(lr) = locked_repo
            && !lr.skills.is_empty()
        {
            for (skill, info) in &lr.skills {
                let link_name = if info.link_name.is_empty() {
                    skill.clone()
                } else {
                    info.link_name.clone()
                };
                entries.push((skill.clone(), link_name));
            }
        } else if repo_store_dir.is_dir() {
            let mut dir_names = Vec::new();
            for entry in fs::read_dir(&repo_store_dir)
                .map_err(|e| SkillsError::io(format!("reading {}", repo_store_dir.display()), e))?
            {
                let entry = entry.map_err(|e| {
                    SkillsError::io(format!("reading entry in {}", repo_store_dir.display()), e)
                })?;
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    continue;
                };
                if name.starts_with(".skills-") {
                    continue;
                }
                let path = entry.path();
                if path.is_dir() && path.join("SKILL.md").exists() {
                    dir_names.push(name.to_string());
                }
            }
            dir_names.sort();
            for name in dir_names {
                entries.push((name.clone(), name));
            }
        }
        for (skill, link_name) in entries {
            let target_abs = repo_store_dir.join(&skill);
            if let Some(existing) = desired.get(&link_name) {
                return Err(SkillsError::LinkCollision(Box::new(LinkCollisionError {
                    link_name,
                    existing_repo: existing.repo.clone(),
                    existing_skill: existing.skill.clone(),
                    new_repo: repo_name.clone(),
                    new_skill: skill,
                })));
            }
            desired.insert(
                link_name.clone(),
                DesiredLink {
                    repo: repo_name.clone(),
                    skill,
                    link_name,
                    target_abs,
                },
            );
        }
    }

    Ok(desired)
}

/// Finds symlinks inside `link_dir` that point strictly into `store_dir` but are no longer desired.
pub(crate) fn find_stale_managed_links(
    cwd: &Path,
    manifest: &SkillsManifest,
    desired: &BTreeMap<String, DesiredLink>,
) -> Result<Vec<String>> {
    let store_root = resolve_lexical(cwd, Path::new(&manifest.store_dir));
    let link_root = resolve_lexical(cwd, Path::new(&manifest.link_dir));
    if !link_root.exists() {
        return Ok(Vec::new());
    }

    let mut entries: Vec<_> = fs::read_dir(&link_root)
        .map_err(|e| SkillsError::io(format!("reading {}", link_root.display()), e))?
        .collect::<std::io::Result<_>>()
        .map_err(|e| SkillsError::io(format!("reading entry in {}", link_root.display()), e))?;
    entries.sort_by_key(fs::DirEntry::file_name);

    let mut stale = Vec::new();
    for entry in entries {
        let entry_path = entry.path();
        let meta = fs::symlink_metadata(&entry_path)
            .map_err(|e| SkillsError::io(format!("lstat {}", entry_path.display()), e))?;
        if !meta.file_type().is_symlink() {
            continue;
        }
        let raw_target = fs::read_link(&entry_path)
            .map_err(|e| SkillsError::io(format!("readlink {}", entry_path.display()), e))?;
        let resolved_target = resolve_lexical(&link_root, &raw_target);
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if is_strictly_inside(&store_root, &resolved_target) && !desired.contains_key(name) {
            stale.push(name.to_string());
        }
    }

    Ok(stale)
}

/// Inspects the link status for one skill using precomputed lexical `store_root` and `link_root`.
pub(crate) fn inspect_skill_link_in(
    store_root: &Path,
    link_root: &Path,
    repo_name: &str,
    skill_name: &str,
    link_name: &str,
) -> SkillHealth {
    let expected_target = store_root.join(repo_name).join(skill_name);
    let link_path = link_root.join(link_name);

    let Ok(meta) = fs::symlink_metadata(&link_path) else {
        return SkillHealth::Unlinked;
    };
    if !meta.file_type().is_symlink() {
        return SkillHealth::Unlinked;
    }
    let Ok(raw_target) = fs::read_link(&link_path) else {
        return SkillHealth::BrokenLink;
    };
    let resolved_target = resolve_lexical(link_root, &raw_target);
    if resolved_target != expected_target || !resolved_target.exists() {
        return SkillHealth::BrokenLink;
    }
    SkillHealth::Ok
}

fn create_dir_symlink(target: &Path, link_path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link_path).map_err(|e| {
            SkillsError::io(
                format!(
                    "creating symlink {} -> {}",
                    link_path.display(),
                    target.display()
                ),
                e,
            )
        })
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link_path).map_err(|e| {
            SkillsError::io(
                format!(
                    "creating symlink {} -> {}",
                    link_path.display(),
                    target.display()
                ),
                e,
            )
        })
    }
}

fn remove_symlink(path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        if let Err(dir_err) = fs::remove_dir(path) {
            fs::remove_file(path)
                .map_err(|_| SkillsError::io(format!("unlinking {}", path.display()), dir_err))?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::remove_file(path)
            .map_err(|e| SkillsError::io(format!("unlinking {}", path.display()), e))
    }
}

/// Idempotently links every installed skill from `<store_dir>/<reponame>/<skill>`
/// into `<link_dir>/<link_name>` using portable relative symlinks.
///
/// Unmanaged directories and external symlinks (such as packslip skills linked by
/// `mise skills sync`) are never modified, overwritten, or pruned.
pub(crate) fn sync_links(
    cwd: &Path,
    manifest: &SkillsManifest,
    lock: Option<&SkillsLock>,
    options: SyncLinksOptions,
) -> Result<LinkResult> {
    let store_root = resolve_lexical(cwd, Path::new(&manifest.store_dir));
    let link_root = resolve_lexical(cwd, Path::new(&manifest.link_dir));

    let desired = collect_desired_links(cwd, manifest, lock)?;

    for entry in desired.values() {
        if !entry.target_abs.exists() {
            let rel_store = path_to_slash_string(&relative_path(cwd, &entry.target_abs));
            return Err(SkillsError::MissingStorePath {
                link_name: entry.link_name.clone(),
                store_path: rel_store,
            });
        }
    }

    let mut actions = Vec::new();
    if !options.dry_run {
        xx::file::mkdirp(&link_root)?;
    }

    if link_root.exists() {
        let mut existing_entries: Vec<_> = fs::read_dir(&link_root)
            .map_err(|e| SkillsError::io(format!("reading {}", link_root.display()), e))?
            .collect::<std::io::Result<_>>()
            .map_err(|e| SkillsError::io(format!("reading entry in {}", link_root.display()), e))?;
        existing_entries.sort_by_key(fs::DirEntry::file_name);

        for entry in existing_entries {
            let entry_path = entry.path();
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let meta = fs::symlink_metadata(&entry_path)
                .map_err(|e| SkillsError::io(format!("lstat {}", entry_path.display()), e))?;

            if !meta.file_type().is_symlink() {
                if desired.contains_key(name) {
                    let rel_entry = path_to_slash_string(&relative_path(cwd, &entry_path));
                    return Err(SkillsError::LinkPathOccupied {
                        link_name: name.to_string(),
                        path: rel_entry,
                    });
                }
                continue;
            }

            let raw_target = fs::read_link(&entry_path)
                .map_err(|e| SkillsError::io(format!("readlink {}", entry_path.display()), e))?;
            let resolved_target = resolve_lexical(&link_root, &raw_target);
            let managed = is_strictly_inside(&store_root, &resolved_target);

            if !managed {
                if desired.contains_key(name) {
                    let rel_entry = path_to_slash_string(&relative_path(cwd, &entry_path));
                    return Err(SkillsError::UnmanagedSymlinkCollision {
                        link_name: name.to_string(),
                        path: rel_entry,
                        target: raw_target,
                    });
                }
                continue;
            }

            if !desired.contains_key(name) && options.prune {
                if !options.dry_run {
                    remove_symlink(&entry_path)?;
                }
                actions.push(LinkAction {
                    link_name: name.to_string(),
                    link_path: entry_path,
                    target_path: resolved_target,
                    relative_target: raw_target.to_string_lossy().into_owned(),
                    action: LinkActionKind::Pruned,
                });
            }
        }
    }

    for entry in desired.values() {
        let link_path = link_root.join(&entry.link_name);
        let rel_target_path = relative_path(&link_root, &entry.target_abs);
        let rel_target = path_to_slash_string(&rel_target_path);

        let existing_raw = match fs::symlink_metadata(&link_path) {
            Ok(meta) if meta.file_type().is_symlink() => fs::read_link(&link_path).ok(),
            _ => None,
        };

        if existing_raw
            .as_deref()
            .is_some_and(|raw| path_to_slash_string(raw) == rel_target)
        {
            actions.push(LinkAction {
                link_name: entry.link_name.clone(),
                link_path,
                target_path: entry.target_abs.clone(),
                relative_target: rel_target,
                action: LinkActionKind::Unchanged,
            });
            continue;
        }

        if existing_raw.is_some() {
            if !options.dry_run {
                remove_symlink(&link_path)?;
                create_dir_symlink(&rel_target_path, &link_path)?;
            }
            actions.push(LinkAction {
                link_name: entry.link_name.clone(),
                link_path,
                target_path: entry.target_abs.clone(),
                relative_target: rel_target,
                action: LinkActionKind::Updated,
            });
        } else {
            if !options.dry_run {
                create_dir_symlink(&rel_target_path, &link_path)?;
            }
            actions.push(LinkAction {
                link_name: entry.link_name.clone(),
                link_path,
                target_path: entry.target_abs.clone(),
                relative_target: rel_target,
                action: LinkActionKind::Created,
            });
        }
    }

    Ok(LinkResult {
        actions,
        mise_skills_synced: false,
    })
}
