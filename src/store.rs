use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use globset::{Glob, GlobSet, GlobSetBuilder};
use log::debug;
use tempfile::TempDir;

use crate::config::assert_safe_name;
use crate::discovery::{copy_skill_dir_rejecting_symlinks, discover_skills, rewrite_skill_md_name};
use crate::error::{Result, SkillsError};
use crate::fsutil::{
    assert_no_symlinks_or_special_bits, clear_dir_special_bits, copy_file_no_follow_sanitized,
    ensure_real_dir_chain, private_system_tempdir, private_tempdir_in,
    private_tempdir_in_with_prefix, reject_symlink, remove_dir_tree_no_follow,
    resolve_trusted_root, verify_existing_real_dir, verify_existing_real_dir_chain,
};
use crate::git::{clone_and_checkout, get_local_git_head, resolve_remote_commit};
use crate::hash::compute_skill_hash;
use crate::source::{SourceType, parse_source};
use crate::types::{LockedRepo, LockedSkill, RepoConfig};

pub(crate) fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) struct StageRepoOptions<'a> {
    pub cwd: &'a Path,
    pub store_dir: &'a str,
    pub repo_name: &'a str,
    pub repo_config: &'a RepoConfig,
    /// Pin to an exact commit (e.g. from skills-cli.lock during install).
    pub pinned_commit: Option<&'a str>,
    /// If provided, enforces that source resolution does not change source kind
    /// (e.g. preventing a locked remote source from resolving to a local dir).
    pub expected_source_type: Option<SourceType>,
    /// If provided, verifies exact skill set & computed hashes before writing to disk (`--frozen`).
    pub expected_hashes: Option<&'a BTreeMap<String, String>>,
}

#[derive(Debug, Clone)]
pub(crate) struct StageRepoResult {
    pub locked_repo: LockedRepo,
    pub installed_skills: Vec<String>,
    pub pruned_skills: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct RepoDiskCheck {
    pub all_match: bool,
    pub modified: Vec<String>,
}

/// Atomically replaces `dest_dir` with the contents of `src_dir` using a sibling
/// temporary directory inside `dest_dir`'s verified real parent directory
/// (cross-device EXDEV-safe). Refuses symlinked parents or destinations.
fn replace_dir_atomic(src_dir: &Path, dest_dir: &Path) -> Result<()> {
    let parent = dest_dir
        .parent()
        .ok_or_else(|| SkillsError::InvalidDestinationPath {
            path: dest_dir.to_path_buf(),
        })?;
    verify_existing_real_dir(parent)?;
    reject_symlink(dest_dir)?;

    let swap_tmp = private_tempdir_in_with_prefix(parent, ".skills-swap-")?;
    let swap_path = swap_tmp.keep();

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let backup_path = parent.join(format!(
        ".skills-old-{}-{}-{stamp}",
        dest_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("skill"),
        std::process::id(),
    ));

    let _ = fs::remove_dir(&swap_path);
    if fs::rename(src_dir, &swap_path).is_err()
        && let Err(err) = copy_dir_recursive(src_dir, &swap_path)
    {
        let _ = remove_dir_tree_no_follow(&swap_path);
        return Err(err);
    }

    // Re-verify parent and destination immediately before backup/swap renames.
    if let Err(err) = verify_existing_real_dir(parent).and_then(|()| reject_symlink(dest_dir)) {
        let _ = remove_dir_tree_no_follow(&swap_path);
        return Err(err);
    }

    let dest_meta = fs::symlink_metadata(dest_dir).ok();
    let had_dest = dest_meta.is_some();
    if had_dest && let Err(err) = fs::rename(dest_dir, &backup_path) {
        let _ = remove_dir_tree_no_follow(&swap_path);
        return Err(SkillsError::io(
            format!("backing up {}", dest_dir.display()),
            err,
        ));
    }

    if let Err(err) = fs::rename(&swap_path, dest_dir) {
        if had_dest && fs::symlink_metadata(&backup_path).is_ok() {
            let _ = fs::rename(&backup_path, dest_dir);
        }
        let _ = remove_dir_tree_no_follow(&swap_path);
        return Err(SkillsError::io(
            format!("moving staged skill into {}", dest_dir.display()),
            err,
        ));
    }

    if let Some(meta) = dest_meta {
        if meta.file_type().is_dir() {
            let _ = remove_dir_tree_no_follow(&backup_path);
        } else {
            let _ = fs::remove_file(&backup_path);
        }
    }

    Ok(())
}

fn copy_dir_recursive(src: &Path, dest: &Path) -> Result<()> {
    reject_symlink(dest)?;
    fs::create_dir(dest)
        .map_err(|e| SkillsError::io(format!("creating directory {}", dest.display()), e))?;
    clear_dir_special_bits(dest)?;
    for entry in
        fs::read_dir(src).map_err(|e| SkillsError::io(format!("reading {}", src.display()), e))?
    {
        let entry =
            entry.map_err(|e| SkillsError::io(format!("reading entry in {}", src.display()), e))?;
        let src_path = entry.path();
        let dst_path = dest.join(entry.file_name());
        let meta = fs::symlink_metadata(&src_path)
            .map_err(|e| SkillsError::io(format!("lstat {}", src_path.display()), e))?;
        if meta.file_type().is_symlink() {
            return Err(SkillsError::SymlinkRejected { path: src_path });
        }
        reject_symlink(&dst_path)?;
        if meta.file_type().is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if meta.file_type().is_file() {
            copy_file_no_follow_sanitized(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

pub(crate) fn compile_exclude_set(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let glob = Glob::new(pattern).map_err(|source| SkillsError::InvalidExcludeGlob {
            pattern: pattern.clone(),
            source,
        })?;
        builder.add(glob);
    }
    builder
        .build()
        .map_err(|source| SkillsError::ExcludeGlobSet { source })
}

/// Fetches a skill repository (git or local), discovers valid `SKILL.md` skills,
/// applies selection/exclude/rename (updating `SKILL.md` frontmatter on rename),
/// verifies hashes when `--frozen`, atomically installs into `<store_dir>/<repo_name>/<skill>`,
/// and prunes skills removed upstream.
pub(crate) fn stage_and_install_repo(options: StageRepoOptions<'_>) -> Result<StageRepoResult> {
    assert_safe_name(options.repo_name, "repository name")?;
    debug!(
        "staging repo {} from {}",
        options.repo_name, options.repo_config.source
    );

    let parsed = parse_source(&options.repo_config.source, options.cwd)?;
    if let Some(expected_type) = options.expected_source_type
        && parsed.source_type != expected_type
    {
        return Err(SkillsError::InvalidSource {
            input: options.repo_config.source.clone(),
            reason: format!(
                "source resolved as {:?} but lockfile recorded {:?}",
                parsed.source_type, expected_type
            ),
        });
    }
    let requested_ref = if parsed.source_type == SourceType::Local {
        None
    } else {
        options
            .pinned_commit
            .or(options.repo_config.git_ref.as_deref())
            .or(parsed.git_ref.as_deref())
    };

    let _clone_tmp: Option<TempDir>;
    let (repo_root, cloned_commit) = if parsed.source_type == SourceType::Local {
        _clone_tmp = None;
        let path = parsed
            .local_path
            .clone()
            .unwrap_or_else(|| PathBuf::from(&parsed.url));
        if !path.is_dir() {
            return Err(SkillsError::LocalSourceNotFound {
                source_spec: options.repo_config.source.clone(),
            });
        }
        let head = get_local_git_head(&path);
        (path, head)
    } else {
        let tmp = private_system_tempdir("skills-clone-")?;
        let dest = tmp.path().join("repo");
        let commit = clone_and_checkout(&parsed, requested_ref, &dest)?;
        _clone_tmp = Some(tmp);
        (dest, commit)
    };

    let discovered = discover_skills(&repo_root, parsed.subpath.as_deref())?;

    if discovered.is_empty() {
        return Err(SkillsError::NoSkillsFound {
            repo: options.repo_name.to_string(),
            source_spec: options.repo_config.source.clone(),
        });
    }

    let by_name: HashMap<&str, usize> = discovered
        .iter()
        .enumerate()
        .map(|(i, s)| (s.name.as_str(), i))
        .collect();

    let requested_list: Option<Vec<&str>> = if let Some(skills) = &options.repo_config.skills
        && !skills.is_empty()
        && !skills.iter().any(|s| s == "*")
    {
        Some(skills.iter().map(String::as_str).collect())
    } else {
        parsed.skill_filter.as_deref().map(|s| vec![s])
    };

    let mut selected = if let Some(req) = requested_list {
        let mut list = Vec::with_capacity(req.len());
        let mut seen = BTreeSet::new();
        for name in req {
            let Some(&idx) = by_name.get(name) else {
                let avail: Vec<&str> = discovered.iter().map(|s| s.name.as_str()).collect();
                return Err(SkillsError::SkillNotFound {
                    repo: options.repo_name.to_string(),
                    skill: name.to_string(),
                    available: avail.join(", "),
                });
            };
            if seen.insert(name) {
                list.push(discovered[idx].clone());
            }
        }
        list
    } else {
        discovered
    };

    if let Some(excludes) = &options.repo_config.exclude
        && !excludes.is_empty()
    {
        let exclude_set = compile_exclude_set(excludes)?;
        let mut kept = Vec::with_capacity(selected.len());
        for skill in selected {
            if !exclude_set.is_match(&skill.name) {
                kept.push(skill);
            }
        }
        if kept.is_empty() {
            return Err(SkillsError::AllSkillsExcluded {
                repo: options.repo_name.to_string(),
                patterns: excludes.join(", "),
            });
        }
        selected = kept;
    }

    let rename_map = options.repo_config.rename.as_ref();
    if let Some(renames) = rename_map {
        let selected_names: BTreeSet<&str> = selected.iter().map(|s| s.name.as_str()).collect();
        for (from, to) in renames {
            assert_safe_name(to, "renamed skill")?;
            if !selected_names.contains(from.as_str()) {
                return Err(SkillsError::RenameSourceNotSelected {
                    repo: options.repo_name.to_string(),
                    from: from.clone(),
                });
            }
        }
    }

    let trusted_cwd = resolve_trusted_root(options.cwd)?;
    let existing_store_root =
        verify_existing_real_dir_chain(&trusted_cwd, Path::new(options.store_dir))?;
    let staging_tmp = if let Some(verified_store_root) = existing_store_root {
        private_tempdir_in(&verified_store_root)?
    } else {
        private_system_tempdir(".skills-stage-")?
    };

    struct StagedSkill {
        skill_name: String,
        staged_path: PathBuf,
        locked: LockedSkill,
    }

    let mut staged_skills = Vec::with_capacity(selected.len());
    let mut claimed_targets = BTreeSet::new();

    for skill in selected {
        let target_name = rename_map
            .and_then(|m| m.get(&skill.name))
            .cloned()
            .unwrap_or_else(|| skill.name.clone());
        assert_safe_name(&target_name, "skill name")?;

        if !claimed_targets.insert(target_name.clone()) {
            return Err(SkillsError::DuplicateRenameTarget {
                repo: options.repo_name.to_string(),
                target: target_name,
            });
        }

        let staged_path = staging_tmp.path().join(&target_name);
        copy_skill_dir_rejecting_symlinks(&skill.dir, &staged_path)?;

        if target_name != skill.name {
            rewrite_skill_md_name(&staged_path, &target_name)?;
        }

        let computed_hash = compute_skill_hash(&staged_path)?;

        if let Some(expected_map) = options.expected_hashes {
            let Some(expected) = expected_map.get(&target_name) else {
                return Err(SkillsError::FrozenLockfile {
                    reason: format!(
                        "for \"{}\": skill \"{target_name}\" is not recorded in skills-cli.lock",
                        options.repo_name
                    ),
                });
            };
            if expected != &computed_hash {
                return Err(SkillsError::FrozenLockfile {
                    reason: format!(
                        "hash mismatch for \"{}/{target_name}\": expected {expected}, got {computed_hash}",
                        options.repo_name
                    ),
                });
            }
        }

        let locked = LockedSkill {
            source_name: skill.name,
            link_name: target_name.clone(),
            computed_hash,
            source_path: skill.source_path,
        };

        staged_skills.push(StagedSkill {
            skill_name: target_name,
            staged_path,
            locked,
        });
    }

    if let Some(expected_map) = options.expected_hashes {
        let staged_names: BTreeSet<&str> = staged_skills
            .iter()
            .map(|s| s.skill_name.as_str())
            .collect();
        for expected_name in expected_map.keys() {
            if !staged_names.contains(expected_name.as_str()) {
                return Err(SkillsError::FrozenLockfile {
                    reason: format!(
                        "for \"{}\": expected skill \"{expected_name}\" was not found in source",
                        options.repo_name
                    ),
                });
            }
        }
    }

    let commit = match cloned_commit {
        Some(c) => Some(c),
        None if parsed.source_type.is_git() => resolve_remote_commit(
            &parsed.url,
            requested_ref,
            parsed.github_owner_repo.as_ref(),
        )
        .ok()
        .flatten(),
        None => None,
    };

    let repo_store_rel = Path::new(options.store_dir).join(options.repo_name);
    let repo_store_dir = ensure_real_dir_chain(&trusted_cwd, &repo_store_rel)?;

    let mut new_skill_names = BTreeSet::new();
    let mut locked_skills = BTreeMap::new();

    for staged in &staged_skills {
        assert_no_symlinks_or_special_bits(&staged.staged_path)?;
        new_skill_names.insert(staged.skill_name.clone());
        let dest_skill_dir = repo_store_dir.join(&staged.skill_name);
        replace_dir_atomic(&staged.staged_path, &dest_skill_dir)?;
        locked_skills.insert(staged.skill_name.clone(), staged.locked.clone());
    }

    // Re-verify repo_store_dir is still a real directory before pruning.
    verify_existing_real_dir(&repo_store_dir)?;

    let mut pruned_skills = Vec::new();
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
        let path = entry.path();
        let entry_meta = fs::symlink_metadata(&path)
            .map_err(|e| SkillsError::io(format!("lstat {}", path.display()), e))?;
        if name.starts_with(".skills-swap-") || name.starts_with(".skills-old-") {
            debug!("cleaning up leftover temp entry {}", path.display());
            if entry_meta.file_type().is_symlink() {
                return Err(SkillsError::UnsafeSymlink { path });
            } else if entry_meta.file_type().is_dir() {
                let _ = remove_dir_tree_no_follow(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        if name.starts_with(".skills-") {
            continue;
        }
        if !new_skill_names.contains(name) {
            debug!("pruning removed skill {}", path.display());
            if entry_meta.file_type().is_symlink() {
                return Err(SkillsError::UnsafeSymlink { path });
            } else if entry_meta.file_type().is_dir() {
                remove_dir_tree_no_follow(&path)?;
            } else {
                xx::file::remove_file(&path)?;
            }
            pruned_skills.push(name.to_string());
        }
    }
    pruned_skills.sort();

    let effective_ref = options.repo_config.git_ref.clone().or(parsed.git_ref);

    let locked_repo = LockedRepo {
        source: options.repo_config.source.clone(),
        source_type: parsed.source_type,
        url: parsed.url,
        git_ref: effective_ref,
        commit,
        skills: locked_skills,
    };

    let mut installed_skills: Vec<String> =
        staged_skills.into_iter().map(|s| s.skill_name).collect();
    installed_skills.sort();

    Ok(StageRepoResult {
        locked_repo,
        installed_skills,
        pruned_skills,
    })
}

/// Checks whether all locked skills for `repo_name` exist on disk and match their recorded hashes.
pub(crate) fn check_repo_on_disk(
    cwd: &Path,
    store_dir: &str,
    repo_name: &str,
    locked_repo: &LockedRepo,
) -> Result<RepoDiskCheck> {
    if locked_repo.skills.is_empty() {
        return Ok(RepoDiskCheck {
            all_match: false,
            modified: Vec::new(),
        });
    }
    let trusted_cwd = resolve_trusted_root(cwd)?;
    let repo_rel = Path::new(store_dir).join(repo_name);
    let Some(repo_store_dir) = verify_existing_real_dir_chain(&trusted_cwd, &repo_rel)? else {
        return Ok(RepoDiskCheck {
            all_match: false,
            modified: Vec::new(),
        });
    };
    let mut any_missing = false;
    let mut modified = Vec::new();

    for (skill_name, locked_skill) in &locked_repo.skills {
        let Some(skill_dir) =
            verify_existing_real_dir_chain(&repo_store_dir, Path::new(skill_name))?
        else {
            any_missing = true;
            continue;
        };
        if !is_valid_sha256_hex(&locked_skill.computed_hash) {
            modified.push(skill_name.clone());
            continue;
        }
        let actual_hash = compute_skill_hash(&skill_dir)?;
        if actual_hash != locked_skill.computed_hash {
            modified.push(skill_name.clone());
        }
    }

    Ok(RepoDiskCheck {
        all_match: !any_missing && modified.is_empty(),
        modified,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn fallback_copy_dir_strips_special_bits_and_clone_tempdir_is_private() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&src).unwrap();

        let suid = src.join("tool.sh");
        fs::write(&suid, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&suid, fs::Permissions::from_mode(0o4755)).unwrap();

        let sgid = src.join("helper.sh");
        fs::write(&sgid, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&sgid, fs::Permissions::from_mode(0o2755)).unwrap();

        copy_dir_recursive(&src, &dst).unwrap();

        let suid_mode = fs::symlink_metadata(dst.join("tool.sh")).unwrap().mode();
        let sgid_mode = fs::symlink_metadata(dst.join("helper.sh")).unwrap().mode();
        assert_eq!(suid_mode & 0o7000, 0);
        assert_eq!(suid_mode & 0o777, 0o755);
        assert_eq!(sgid_mode & 0o7000, 0);
        assert_eq!(sgid_mode & 0o777, 0o755);

        let clone_tmp = private_system_tempdir("skills-clone-").unwrap();
        assert_eq!(
            fs::symlink_metadata(clone_tmp.path()).unwrap().mode() & 0o777,
            0o700
        );
    }
}
