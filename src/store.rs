use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};
use globset::{Glob, GlobSet, GlobSetBuilder};
use log::debug;
use tempfile::TempDir;

use crate::config::assert_safe_name;
use crate::discovery::{copy_skill_dir_rejecting_symlinks, discover_skills, rewrite_skill_md_name};
use crate::error::{Result, SkillsError};
use crate::fsutil::{
    StoreDir, assert_no_symlinks_or_special_bits, private_dir_builder, private_system_tempdir,
    random_u64, remove_dir_at, resolve_trusted_root, verify_existing_real_dir_chain,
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

/// Publish through the retained repository directory, including the same-device
/// swap, rollback, and cleanup. A failed rollback leaves the backup on disk.
fn replace_dir_atomic(stage: &Dir, repo: &StoreDir, name: &str) -> Result<()> {
    let dest = repo.path.join(name);
    let publish_error = |e| SkillsError::io(format!("publishing {}", dest.display()), e);
    let dest_exists = || match repo.dir.symlink_metadata(name) {
        Ok(meta) if meta.is_symlink() => Err(SkillsError::UnsafeSymlink { path: dest.clone() }),
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(publish_error(e)),
    };
    dest_exists()?;

    let swap_name = format!(".skills-swap-{:016x}", random_u64(0));
    repo.dir
        .create_dir_with(&swap_name, &private_dir_builder())
        .map_err(publish_error)?;
    let mut keep_backup = false;
    let result = (|| {
        let swap = repo
            .dir
            .open_dir_nofollow(&swap_name)
            .map_err(publish_error)?;
        if let Err(e) = stage.rename(name, &swap, "new") {
            if e.kind() != io::ErrorKind::CrossesDevices {
                return Err(publish_error(e));
            }
            let source = stage.open_dir_nofollow(name).map_err(publish_error)?;
            let target = create_copy_dir(&swap, "new").map_err(publish_error)?;
            copy_dir_recursive(&source, &target).map_err(publish_error)?;
        }

        let had_dest = dest_exists()?;
        if had_dest {
            repo.dir.rename(name, &swap, "old").map_err(publish_error)?;
        }
        if let Err(e) = swap.rename("new", &repo.dir, name) {
            keep_backup = had_dest && swap.rename("old", &repo.dir, name).is_err();
            return Err(publish_error(e));
        }
        Ok(())
    })();
    if !keep_backup {
        let _ = remove_dir_at(&repo.dir, OsStr::new(&swap_name));
    }
    result
}

fn create_copy_dir(parent: &Dir, name: impl AsRef<Path>) -> io::Result<Dir> {
    parent.create_dir(&name)?;
    let dir = parent.open_dir_nofollow(name)?;
    #[cfg(unix)]
    {
        use cap_std::fs::PermissionsExt;
        let permissions = dir.dir_metadata()?.permissions();
        if permissions.mode() & 0o7000 != 0 {
            dir.set_permissions(
                ".",
                cap_std::fs::Permissions::from_mode(crate::fsutil::sanitize_mode(
                    permissions.mode(),
                )),
            )?;
        }
    }
    Ok(dir)
}

fn copy_dir_recursive(src: &Dir, dest: &Dir) -> io::Result<()> {
    for entry in src.entries()? {
        let entry = entry?;
        let name = entry.file_name();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_dir_recursive(
                &src.open_dir_nofollow(&name)?,
                &create_copy_dir(dest, &name)?,
            )?;
        } else if file_type.is_file() {
            let mut input = src.open_with(
                &name,
                OpenOptions::new().read(true).follow(FollowSymlinks::No),
            )?;
            let meta = input.metadata()?;
            if !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "staged entry is not a regular file",
                ));
            }
            let mut options = OpenOptions::new();
            options
                .write(true)
                .create_new(true)
                .follow(FollowSymlinks::No);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut output = dest.open_with(&name, &options)?;
            io::copy(&mut input, &mut output)?;
            #[cfg(unix)]
            {
                use cap_std::fs::{Permissions, PermissionsExt};
                output.set_permissions(Permissions::from_mode(crate::fsutil::sanitize_mode(
                    meta.permissions().mode(),
                )))?;
            }
        } else if file_type.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "staged entry is a symlink",
            ));
        }
    }
    Ok(())
}

fn prune_repo(repo: &StoreDir, kept: &BTreeSet<String>) -> Result<Vec<String>> {
    let read_error = |e| SkillsError::io(format!("reading {}", repo.path.display()), e);
    let mut pruned = Vec::new();
    for entry in repo.dir.entries().map_err(read_error)? {
        let file_name = entry.map_err(read_error)?.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let reserved = name.starts_with(".skills-swap-") || name.starts_with(".skills-old-");
        if !reserved && (name.starts_with(".skills-") || kept.contains(name)) {
            continue;
        }
        let path = repo.path.join(&file_name);
        let meta = repo
            .dir
            .symlink_metadata(&file_name)
            .map_err(|e| SkillsError::io(format!("inspecting {}", path.display()), e))?;
        if meta.is_symlink() {
            return Err(SkillsError::UnsafeSymlink { path });
        }
        let removed = if meta.is_dir() {
            remove_dir_at(&repo.dir, &file_name)
        } else {
            repo.dir.remove_file(&file_name)
        };
        if !reserved {
            removed.map_err(|e| SkillsError::io(format!("pruning {}", path.display()), e))?;
            pruned.push(name.to_string());
        }
    }
    pruned.sort();
    Ok(pruned)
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

    // Keep path-based discovery, hashing, and TempDir cleanup out of the project tree.
    let staging_tmp = private_system_tempdir(".skills-stage-")?;
    let staging_dir = Dir::open_ambient_dir(staging_tmp.path(), ambient_authority())
        .map_err(|e| SkillsError::io("opening the private staging directory", e))?;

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
    let repo = StoreDir::open(options.cwd, &repo_store_rel, true)?.ok_or_else(|| {
        SkillsError::NotADirectory {
            path: options.cwd.join(&repo_store_rel),
        }
    })?;

    let mut new_skill_names = BTreeSet::new();
    let mut locked_skills = BTreeMap::new();

    for staged in &staged_skills {
        assert_no_symlinks_or_special_bits(&staged.staged_path)?;
        new_skill_names.insert(staged.skill_name.clone());
        replace_dir_atomic(&staging_dir, &repo, &staged.skill_name)?;
        locked_skills.insert(staged.skill_name.clone(), staged.locked.clone());
    }

    let pruned_skills = prune_repo(&repo, &new_skill_names)?;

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
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn store_mutations_use_the_open_repository_directory() {
        let project = TempDir::new().unwrap();
        let relative = Path::new(".agents/store/repo");
        let repo_path = project.path().join(relative);
        let repo = StoreDir::open(project.path(), relative, true)
            .unwrap()
            .unwrap();
        let moved = repo_path.with_file_name("retained");
        fs::rename(&repo_path, &moved).unwrap();

        // Two real directories with distinct contents. Only the opened one is managed.
        for (dir, contents) in [(&moved, "old"), (&repo_path, "unmanaged")] {
            for name in ["alpha", "stale", ".skills-old-leftover", "selected"] {
                fs::create_dir_all(dir.join(name)).unwrap();
                fs::write(dir.join(name).join("SKILL.md"), contents).unwrap();
            }
        }

        let stage = TempDir::new().unwrap();
        fs::create_dir(stage.path().join("alpha")).unwrap();
        fs::write(stage.path().join("alpha/SKILL.md"), "new").unwrap();
        let stage_dir = Dir::open_ambient_dir(stage.path(), ambient_authority()).unwrap();
        replace_dir_atomic(&stage_dir, &repo, "alpha").unwrap();
        assert_eq!(
            prune_repo(&repo, &BTreeSet::from(["alpha".into(), "selected".into()])).unwrap(),
            ["stale"]
        );
        repo.remove_subdir(OsStr::new("selected")).unwrap();

        assert_eq!(
            fs::read_to_string(moved.join("alpha/SKILL.md")).unwrap(),
            "new"
        );
        assert_eq!(fs::read_dir(&moved).unwrap().count(), 1);
        for name in ["alpha", "stale", ".skills-old-leftover", "selected"] {
            assert_eq!(
                fs::read_to_string(repo_path.join(name).join("SKILL.md")).unwrap(),
                "unmanaged"
            );
        }
    }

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

        let root = Dir::open_ambient_dir(tmp.path(), ambient_authority()).unwrap();
        let src_dir = root.open_dir_nofollow("src").unwrap();
        let dst_dir = create_copy_dir(&root, "dst").unwrap();
        copy_dir_recursive(&src_dir, &dst_dir).unwrap();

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
