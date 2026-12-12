use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::error::{LinkCollisionError, Result, SkillsError};
use crate::fsutil::{ensure_real_dir_chain, resolve_trusted_root, verify_existing_real_dir_chain};
use crate::types::{
    LinkAction, LinkActionKind, LinkResult, SkillHealth, SkillsLock, SkillsManifest,
};

const MAX_SYMLINK_HOPS: usize = 40;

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
    /// In frozen mode, derive desired links strictly from the lockfile and
    /// never fall back to filesystem discovery on an empty locked skill map.
    pub frozen: bool,
}

impl Default for SyncLinksOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            prune: true,
            frozen: false,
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
    collect_desired_links_with_mode(cwd, manifest, lock, false)
}

/// Normalizes a link name for case-insensitive and Windows trailing-dot/space
/// collision detection across all platforms (failing closed on aliases).
fn fold_link_name(name: &str) -> String {
    name.trim_end_matches(['.', ' ']).to_lowercase()
}

pub(crate) fn collect_desired_links_with_mode(
    cwd: &Path,
    manifest: &SkillsManifest,
    lock: Option<&SkillsLock>,
    frozen: bool,
) -> Result<BTreeMap<String, DesiredLink>> {
    let store_root = resolve_lexical(cwd, Path::new(&manifest.store_dir));
    let mut desired: BTreeMap<String, DesiredLink> = BTreeMap::new();
    let mut seen_folded: BTreeMap<String, (String, String)> = BTreeMap::new();

    for repo_name in manifest.repos.keys() {
        let repo_store_dir = store_root.join(repo_name);
        let locked_repo = lock.and_then(|l| l.repos.get(repo_name));

        let mut entries: Vec<(String, String)> = Vec::new();
        if let Some(lr) = locked_repo
            && (frozen || !lr.skills.is_empty())
        {
            for (skill, info) in &lr.skills {
                let link_name = if info.link_name.is_empty() {
                    skill.clone()
                } else {
                    info.link_name.clone()
                };
                entries.push((skill.clone(), link_name));
            }
        } else if !frozen && repo_store_dir.is_dir() {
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
            let folded = fold_link_name(&link_name);
            if let Some((existing_repo, existing_skill)) = seen_folded.get(&folded) {
                return Err(SkillsError::LinkCollision(Box::new(LinkCollisionError {
                    link_name,
                    existing_repo: existing_repo.clone(),
                    existing_skill: existing_skill.clone(),
                    new_repo: repo_name.clone(),
                    new_skill: skill,
                })));
            }
            seen_folded.insert(folded, (repo_name.clone(), skill.clone()));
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

/// Resolves the effective filesystem destination of a symlink at `link_path`
/// (whose parent `link_root_canon` is already a verified canonical directory).
///
/// If the target exists, returns `fs::canonicalize(link_path)`. If dangling,
/// walks `raw_target` component-by-component from `link_root_canon`, resolving
/// existing symlink ancestors via `fs::canonicalize` and refusing unresolved
/// intermediate symlinks or `..` components after missing segments.
fn resolve_effective_target(
    link_root_canon: &Path,
    link_path: &Path,
    raw_target: &Path,
) -> Option<PathBuf> {
    if let Ok(canon) = fs::canonicalize(link_path) {
        return Some(canon);
    }

    let mut cur = if raw_target.is_absolute() {
        PathBuf::new()
    } else {
        link_root_canon.to_path_buf()
    };
    let mut hit_missing = false;
    let mut symlink_hops = 0;

    for comp in raw_target.components() {
        match comp {
            Component::Prefix(p) => cur.push(p.as_os_str()),
            Component::RootDir => cur.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if hit_missing {
                    return None;
                }
                cur.pop();
            }
            Component::Normal(part) => {
                cur.push(part);
                if hit_missing {
                    continue;
                }
                match fs::symlink_metadata(&cur) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        symlink_hops += 1;
                        if symlink_hops > MAX_SYMLINK_HOPS {
                            return None;
                        }
                        cur = fs::canonicalize(&cur).ok()?;
                    }
                    Ok(_) => {}
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        hit_missing = true;
                    }
                    Err(_) => return None,
                }
            }
        }
    }

    Some(cur)
}

/// Resolves the verified store root beneath `trusted_cwd`.
///
/// Rejects traversal components (`..`, root, prefixes) and any existing
/// symlinked or non-directory component. When the store directory does not
/// exist yet, returns the validated prospective path beneath `trusted_cwd` so
/// dangling links pointing into a deleted store can still be classified and
/// pruned.
fn validated_store_root(trusted_cwd: &Path, store_dir: &str) -> Result<PathBuf> {
    let rel = Path::new(store_dir);
    if let Some(existing) = verify_existing_real_dir_chain(trusted_cwd, rel)? {
        return Ok(existing);
    }
    // Validate remaining components even if an earlier segment did not exist.
    let mut cur = trusted_cwd.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => cur.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(SkillsError::PathOutsideRoot {
                    path: rel.to_path_buf(),
                    root: trusted_cwd.to_path_buf(),
                });
            }
        }
    }
    Ok(cur)
}

/// Returns true iff `link_path` resolves strictly inside `store_root`.
/// Links resolving outside the store (including via intermediate store symlinks)
/// or with unresolvable dangling symlink chains are treated as unmanaged.
fn is_managed_symlink(
    store_root: &Path,
    link_root_canon: &Path,
    link_path: &Path,
    raw_target: &Path,
) -> bool {
    let Some(effective) = resolve_effective_target(link_root_canon, link_path, raw_target) else {
        return false;
    };
    is_strictly_inside(store_root, &effective)
}

/// Finds symlinks inside `link_dir` that point strictly into `store_dir` but are no longer desired.
pub(crate) fn find_stale_managed_links(
    cwd: &Path,
    manifest: &SkillsManifest,
    desired: &BTreeMap<String, DesiredLink>,
) -> Result<Vec<String>> {
    let trusted_cwd = resolve_trusted_root(cwd)?;
    let store_root = validated_store_root(&trusted_cwd, &manifest.store_dir)?;
    let Some(link_root) =
        verify_existing_real_dir_chain(&trusted_cwd, Path::new(&manifest.link_dir))?
    else {
        return Ok(Vec::new());
    };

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
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if is_managed_symlink(&store_root, &link_root, &entry_path, &raw_target)
            && !desired.contains_key(name)
        {
            stale.push(name.to_string());
        }
    }

    Ok(stale)
}

/// Inspects the link status for one skill by comparing canonical destinations
/// and verifying that store/link directories are not redirected by symlinks.
pub(crate) fn inspect_skill_link_in(
    store_root: &Path,
    link_root: &Path,
    repo_name: &str,
    skill_name: &str,
    link_name: &str,
) -> SkillHealth {
    let repo_dir = store_root.join(repo_name);
    let expected_target = repo_dir.join(skill_name);
    let link_path = link_root.join(link_name);

    let Ok(meta) = fs::symlink_metadata(&link_path) else {
        return SkillHealth::Unlinked;
    };
    if !meta.file_type().is_symlink() {
        return SkillHealth::Unlinked;
    }

    // Reject symlinked store, repo, skill, or link-root directories.
    let real_dir = |p: &Path| {
        fs::symlink_metadata(p)
            .map(|m| !m.file_type().is_symlink() && m.file_type().is_dir())
            .unwrap_or(false)
    };
    if !real_dir(store_root)
        || !real_dir(&repo_dir)
        || !real_dir(&expected_target)
        || !real_dir(link_root)
    {
        return SkillHealth::BrokenLink;
    }

    let (Ok(canon_link), Ok(canon_expected)) = (
        fs::canonicalize(&link_path),
        fs::canonicalize(&expected_target),
    ) else {
        return SkillHealth::BrokenLink;
    };
    if canon_link != canon_expected {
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
    let trusted_cwd = resolve_trusted_root(cwd)?;
    let store_root = validated_store_root(&trusted_cwd, &manifest.store_dir)?;

    let desired = collect_desired_links_with_mode(&trusted_cwd, manifest, lock, options.frozen)?;

    for entry in desired.values() {
        let skill_rel = Path::new(&manifest.store_dir)
            .join(&entry.repo)
            .join(&entry.skill);
        if verify_existing_real_dir_chain(&trusted_cwd, &skill_rel)?.is_none() {
            let rel_store = path_to_slash_string(&relative_path(&trusted_cwd, &entry.target_abs));
            return Err(SkillsError::MissingStorePath {
                link_name: entry.link_name.clone(),
                store_path: rel_store,
            });
        }
    }

    let mut actions = Vec::new();
    let link_root = if options.dry_run {
        verify_existing_real_dir_chain(&trusted_cwd, Path::new(&manifest.link_dir))?
            .unwrap_or_else(|| resolve_lexical(&trusted_cwd, Path::new(&manifest.link_dir)))
    } else {
        ensure_real_dir_chain(&trusted_cwd, Path::new(&manifest.link_dir))?
    };

    let desired_folded: BTreeSet<String> = desired.keys().map(|k| fold_link_name(k)).collect();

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
            let folded = fold_link_name(name);
            let meta = fs::symlink_metadata(&entry_path)
                .map_err(|e| SkillsError::io(format!("lstat {}", entry_path.display()), e))?;

            if !meta.file_type().is_symlink() {
                if desired_folded.contains(&folded) {
                    let rel_entry = path_to_slash_string(&relative_path(&trusted_cwd, &entry_path));
                    return Err(SkillsError::LinkPathOccupied {
                        link_name: name.to_string(),
                        path: rel_entry,
                    });
                }
                continue;
            }

            let raw_target = fs::read_link(&entry_path)
                .map_err(|e| SkillsError::io(format!("readlink {}", entry_path.display()), e))?;
            let managed = is_managed_symlink(&store_root, &link_root, &entry_path, &raw_target);

            if !managed {
                if desired_folded.contains(&folded) {
                    let rel_entry = path_to_slash_string(&relative_path(&trusted_cwd, &entry_path));
                    return Err(SkillsError::UnmanagedSymlinkCollision {
                        link_name: name.to_string(),
                        path: rel_entry,
                        target: raw_target,
                    });
                }
                continue;
            }

            if !desired.contains_key(name) && options.prune {
                let resolved_target =
                    resolve_effective_target(&link_root, &entry_path, &raw_target)
                        .unwrap_or_else(|| resolve_lexical(&link_root, &raw_target));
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
            Ok(meta) if meta.file_type().is_symlink() => {
                let raw = fs::read_link(&link_path)
                    .map_err(|e| SkillsError::io(format!("readlink {}", link_path.display()), e))?;
                // Re-verify ownership of the actual destination entry before any
                // replacement so case-insensitive filesystems can never replace
                // an unmanaged external symlink.
                if !is_managed_symlink(&store_root, &link_root, &link_path, &raw) {
                    let rel_entry = path_to_slash_string(&relative_path(&trusted_cwd, &link_path));
                    return Err(SkillsError::UnmanagedSymlinkCollision {
                        link_name: entry.link_name.clone(),
                        path: rel_entry,
                        target: raw,
                    });
                }
                Some(raw)
            }
            Ok(_) => {
                let rel_entry = path_to_slash_string(&relative_path(&trusted_cwd, &link_path));
                return Err(SkillsError::LinkPathOccupied {
                    link_name: entry.link_name.clone(),
                    path: rel_entry,
                });
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => {
                return Err(SkillsError::io(
                    format!("lstat {}", link_path.display()),
                    err,
                ));
            }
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

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;

    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn inspect_skill_link_rejects_redirected_and_dangling_targets() {
        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let root = fs::canonicalize(project.path()).unwrap();
        let outside_dir = fs::canonicalize(outside.path()).unwrap();

        let store_root = root.join(".agent");
        let repo_dir = store_root.join("acme");
        let verified_skill = repo_dir.join("alpha");
        fs::create_dir_all(&verified_skill).unwrap();

        let fake_skill = outside_dir.join("fake-alpha");
        fs::create_dir_all(&fake_skill).unwrap();

        let link_root = root.join(".agents/skills");
        fs::create_dir_all(&link_root).unwrap();

        // Valid canonical symlink -> Ok
        let link_path = link_root.join("alpha");
        symlink("../../.agent/acme/alpha", &link_path).unwrap();
        assert_eq!(
            inspect_skill_link_in(&store_root, &link_root, "acme", "alpha", "alpha"),
            SkillHealth::Ok
        );

        // Redirected via intermediate symlink to alternate content -> BrokenLink
        let escape_dir = store_root.join("escape");
        symlink(&outside_dir, &escape_dir).unwrap();
        fs::remove_file(&link_path).unwrap();
        symlink("../../.agent/escape/fake-alpha", &link_path).unwrap();
        assert_eq!(
            inspect_skill_link_in(&store_root, &link_root, "acme", "alpha", "alpha"),
            SkillHealth::BrokenLink
        );

        // Dangling symlink -> BrokenLink
        fs::remove_file(&link_path).unwrap();
        symlink("../../.agent/acme/missing", &link_path).unwrap();
        assert_eq!(
            inspect_skill_link_in(&store_root, &link_root, "acme", "alpha", "alpha"),
            SkillHealth::BrokenLink
        );
    }

    #[test]
    fn is_managed_symlink_treats_store_escape_and_dangling_external_as_unmanaged() {
        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let root = fs::canonicalize(project.path()).unwrap();
        let outside_dir = fs::canonicalize(outside.path()).unwrap();

        let store_root = root.join(".agent");
        let link_root = root.join(".agents/skills");
        fs::create_dir_all(store_root.join("acme/alpha")).unwrap();
        fs::create_dir_all(&link_root).unwrap();

        // Plant a symlink inside store pointing outside
        let outside_skill = outside_dir.join("ext-skill");
        fs::create_dir_all(&outside_skill).unwrap();
        symlink(&outside_dir, store_root.join("evil-repo")).unwrap();

        // Alias traversing store symlink to outside -> UNMANAGED
        let alias = link_root.join("ext");
        let raw = Path::new("../../.agent/evil-repo/ext-skill");
        symlink(raw, &alias).unwrap();
        assert!(!is_managed_symlink(&store_root, &link_root, &alias, raw));

        // Dangling alias traversing store symlink to outside -> UNMANAGED
        let dangling_via_store = link_root.join("ext-dangling");
        let raw_dangling = Path::new("../../.agent/evil-repo/does-not-exist");
        symlink(raw_dangling, &dangling_via_store).unwrap();
        assert!(!is_managed_symlink(
            &store_root,
            &link_root,
            &dangling_via_store,
            raw_dangling
        ));

        // Dangling external alias -> UNMANAGED
        let ext_dangling = link_root.join("dangling-ext");
        let raw_ext = outside_dir.join("never-existed");
        symlink(&raw_ext, &ext_dangling).unwrap();
        assert!(!is_managed_symlink(
            &store_root,
            &link_root,
            &ext_dangling,
            &raw_ext
        ));

        // Genuine managed link inside store -> MANAGED
        let managed = link_root.join("alpha");
        let raw_managed = Path::new("../../.agent/acme/alpha");
        symlink(raw_managed, &managed).unwrap();
        assert!(is_managed_symlink(
            &store_root,
            &link_root,
            &managed,
            raw_managed
        ));

        // Dangling managed link when store directory is absent -> MANAGED (prunable)
        fs::remove_dir_all(&store_root).unwrap();
        let validated = validated_store_root(&root, ".agent").unwrap();
        assert!(is_managed_symlink(
            &validated,
            &link_root,
            &managed,
            raw_managed
        ));
    }

    #[test]
    fn collect_desired_links_frozen_does_not_fall_back_to_disk_on_empty_locked_skills() {
        use crate::types::{LockedRepo, RepoConfig, SourceType};

        let project = TempDir::new().unwrap();
        let root = fs::canonicalize(project.path()).unwrap();
        let unrecorded_skill = root.join(".agent/acme/unrecorded");
        fs::create_dir_all(&unrecorded_skill).unwrap();
        fs::write(
            unrecorded_skill.join("SKILL.md"),
            "---\nname: unrecorded\ndescription: x\n---\n",
        )
        .unwrap();

        let mut repos = BTreeMap::new();
        repos.insert(
            "acme".to_string(),
            RepoConfig {
                source: "owner/acme".to_string(),
                git_ref: None,
                skills: None,
                exclude: None,
                rename: None,
            },
        );
        let manifest = SkillsManifest {
            store_dir: ".agent".to_string(),
            link_dir: ".agents/skills".to_string(),
            repos,
        };
        let mut locked_repos = BTreeMap::new();
        locked_repos.insert(
            "acme".to_string(),
            LockedRepo {
                source: "owner/acme".to_string(),
                source_type: SourceType::Github,
                url: "https://github.com/owner/acme.git".to_string(),
                git_ref: None,
                commit: None,
                skills: BTreeMap::new(),
            },
        );
        let lock = SkillsLock {
            version: 2,
            repos: locked_repos,
        };

        let frozen_desired =
            collect_desired_links_with_mode(&root, &manifest, Some(&lock), true).unwrap();
        assert!(frozen_desired.is_empty());

        let non_frozen_desired =
            collect_desired_links_with_mode(&root, &manifest, Some(&lock), false).unwrap();
        assert!(non_frozen_desired.contains_key("unrecorded"));
    }

    #[test]
    fn case_aliased_desired_links_and_unmanaged_links_are_rejected() {
        use crate::types::{LockedRepo, LockedSkill, RepoConfig, SourceType};

        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let root = fs::canonicalize(project.path()).unwrap();
        let outside_skill = fs::canonicalize(outside.path()).unwrap().join("ext");
        fs::create_dir_all(&outside_skill).unwrap();

        fs::create_dir_all(root.join(".agent/repo-a/Skill")).unwrap();
        fs::create_dir_all(root.join(".agent/repo-b/skill")).unwrap();

        let mk_repo = |name: &str| RepoConfig {
            source: format!("owner/{name}"),
            git_ref: None,
            skills: None,
            exclude: None,
            rename: None,
        };
        let mk_locked = |name: &str, skill: &str| {
            let mut skills = BTreeMap::new();
            skills.insert(
                skill.to_string(),
                LockedSkill {
                    source_name: skill.to_string(),
                    link_name: skill.to_string(),
                    computed_hash: "a".repeat(64),
                    source_path: Some(format!("skills/{skill}")),
                },
            );
            LockedRepo {
                source: format!("owner/{name}"),
                source_type: SourceType::Github,
                url: format!("https://github.com/owner/{name}.git"),
                git_ref: None,
                commit: None,
                skills,
            }
        };

        // 1. Cross-repo case-variant collision (`Skill` vs `skill`) -> LinkCollision
        let mut repos = BTreeMap::new();
        repos.insert("repo-a".to_string(), mk_repo("repo-a"));
        repos.insert("repo-b".to_string(), mk_repo("repo-b"));
        let manifest_two = SkillsManifest {
            store_dir: ".agent".to_string(),
            link_dir: ".agents/skills".to_string(),
            repos,
        };
        let mut locked_two = BTreeMap::new();
        locked_two.insert("repo-a".to_string(), mk_locked("repo-a", "Skill"));
        locked_two.insert("repo-b".to_string(), mk_locked("repo-b", "skill"));
        let lock_two = SkillsLock {
            version: 2,
            repos: locked_two,
        };

        let collision = collect_desired_links(&root, &manifest_two, Some(&lock_two)).unwrap_err();
        assert!(
            matches!(collision, SkillsError::LinkCollision(_)),
            "expected LinkCollision, got {collision:?}"
        );

        // 2. Existing unmanaged external symlink `Skill` vs desired `skill` -> UnmanagedSymlinkCollision
        let link_dir = root.join(".agents/skills");
        fs::create_dir_all(&link_dir).unwrap();
        let ext_link = link_dir.join("Skill");
        symlink(&outside_skill, &ext_link).unwrap();

        let mut repos_one = BTreeMap::new();
        repos_one.insert("repo-b".to_string(), mk_repo("repo-b"));
        let manifest_one = SkillsManifest {
            store_dir: ".agent".to_string(),
            link_dir: ".agents/skills".to_string(),
            repos: repos_one,
        };
        let mut locked_one = BTreeMap::new();
        locked_one.insert("repo-b".to_string(), mk_locked("repo-b", "skill"));
        let lock_one = SkillsLock {
            version: 2,
            repos: locked_one,
        };

        let err = sync_links(
            &root,
            &manifest_one,
            Some(&lock_one),
            SyncLinksOptions::default(),
        )
        .unwrap_err();
        assert!(
            matches!(err, SkillsError::UnmanagedSymlinkCollision { .. }),
            "expected UnmanagedSymlinkCollision, got {err:?}"
        );
        // External symlink must remain untouched.
        assert_eq!(fs::read_link(&ext_link).unwrap(), outside_skill);

        // 3. Windows trailing-dot alias (`report.` vs `report`) -> LinkCollision
        let mut locked_dot = BTreeMap::new();
        locked_dot.insert("repo-a".to_string(), mk_locked("repo-a", "report."));
        locked_dot.insert("repo-b".to_string(), mk_locked("repo-b", "report"));
        let lock_dot = SkillsLock {
            version: 2,
            repos: locked_dot,
        };
        let dot_collision =
            collect_desired_links(&root, &manifest_two, Some(&lock_dot)).unwrap_err();
        assert!(matches!(dot_collision, SkillsError::LinkCollision(_)));
    }
}
