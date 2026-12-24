use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use strum::{AsRefStr, Display};

use crate::config::{
    assert_safe_git_ref, assert_safe_name, create_empty_lock, create_empty_manifest,
    derive_repo_name, get_manifest_path, read_lock, read_manifest, write_lock, write_manifest,
};
use crate::error::{Result, SkillsError};
use crate::fsutil::{StoreDir, remove_store_subdir_contained};
use crate::git::{get_local_git_head, resolve_remote_commit};
use crate::hash::compute_skill_hash;
use crate::linker::{
    SyncLinksOptions, collect_desired_links, collect_desired_links_with_mode,
    find_stale_managed_links, inspect_skill_link_in, path_to_slash_string, relative_path,
    resolve_lexical, sync_links,
};
use crate::mise::{
    MiseIntegrationMode, MiseUpsertResult, RenderMiseConfigOptions, run_mise_skills_sync,
    upsert_mise_toml,
};
use crate::source::parse_source;
use crate::store::{
    StageRepoOptions, check_repo_on_disk, compile_exclude_set, is_valid_sha256_hex,
    stage_and_install_repo,
};
use crate::types::{
    CheckReport, DEFAULT_LINK_DIR, DEFAULT_STORE_DIR, LinkResult, ListReport, LockedRepo,
    MANIFEST_FILE, RepoCheckStatus, RepoConfig, SkillHealth, SkillStatusEntry, SkillsManifest,
    SourceType,
};

fn require_manifest(cwd: &Path) -> Result<SkillsManifest> {
    read_manifest(cwd)?.ok_or_else(|| SkillsError::ManifestNotFound {
        dir: cwd.to_path_buf(),
    })
}

fn lock_mismatch_reason(
    cwd: &Path,
    repo_name: &str,
    repo_config: &RepoConfig,
    locked_repo: &LockedRepo,
) -> Result<Option<String>> {
    if locked_repo.source != repo_config.source {
        return Ok(Some(format!(
            "for \"{repo_name}\": manifest source \"{}\" != locked \"{}\"",
            repo_config.source, locked_repo.source
        )));
    }

    let parsed = parse_source(&repo_config.source, cwd)?;
    if parsed.source_type != locked_repo.source_type {
        return Ok(Some(format!(
            "for \"{repo_name}\": source resolved as {:?} != locked {:?}",
            parsed.source_type, locked_repo.source_type
        )));
    }
    if parsed.source_type != SourceType::Local && parsed.url != locked_repo.url {
        return Ok(Some(format!(
            "for \"{repo_name}\": resolved URL \"{}\" != locked \"{}\"",
            parsed.url, locked_repo.url
        )));
    }
    let effective_ref = repo_config.git_ref.as_deref().or(parsed.git_ref.as_deref());
    if effective_ref != locked_repo.git_ref.as_deref() {
        return Ok(Some(format!(
            "for \"{repo_name}\": manifest ref \"{}\" != locked \"{}\"",
            effective_ref.unwrap_or(""),
            locked_repo.git_ref.as_deref().unwrap_or("")
        )));
    }

    let requested: Option<BTreeSet<&str>> = if let Some(skills) = &repo_config.skills
        && !skills.is_empty()
        && !skills.iter().any(|s| s == "*")
    {
        Some(skills.iter().map(String::as_str).collect())
    } else {
        parsed.skill_filter.as_deref().map(|s| BTreeSet::from([s]))
    };

    let excludes = repo_config.exclude.as_deref().unwrap_or(&[]);
    let exclude_set = if excludes.is_empty() {
        None
    } else {
        Some(compile_exclude_set(excludes)?)
    };
    let locked_sources: BTreeSet<&str> = locked_repo
        .skills
        .values()
        .map(|s| s.source_name.as_str())
        .collect();

    if let Some(req) = &requested {
        for name in req {
            let excluded = exclude_set.as_ref().is_some_and(|set| set.is_match(name));
            if !excluded && !locked_sources.contains(name) {
                return Ok(Some(format!(
                    "for \"{repo_name}\": manifest skill \"{name}\" is missing from skills-cli.lock"
                )));
            }
        }
        for locked_src in &locked_sources {
            if !req.contains(locked_src) {
                return Ok(Some(format!(
                    "for \"{repo_name}\": locked skill \"{locked_src}\" is not in manifest skills list"
                )));
            }
        }
    }

    if let Some(set) = &exclude_set {
        for locked_src in &locked_sources {
            if set.is_match(locked_src) {
                return Ok(Some(format!(
                    "for \"{repo_name}\": locked skill \"{locked_src}\" matches manifest exclude patterns"
                )));
            }
        }
    }
    let rename_map = repo_config.rename.as_ref();
    if let Some(renames) = rename_map {
        for (from, to) in renames {
            let matches_entry = locked_repo
                .skills
                .get(to)
                .is_some_and(|ls| ls.source_name == *from);
            if !matches_entry {
                return Ok(Some(format!(
                    "for \"{repo_name}\": manifest rename \"{from} -> {to}\" does not match skills-cli.lock"
                )));
            }
        }
    }
    for (installed_name, ls) in &locked_repo.skills {
        let expected_name = rename_map
            .and_then(|m| m.get(&ls.source_name))
            .map(String::as_str)
            .unwrap_or(ls.source_name.as_str());
        if installed_name != expected_name {
            return Ok(Some(format!(
                "for \"{repo_name}\": locked skill \"{installed_name}\" does not match manifest rename \"{expected_name}\""
            )));
        }
    }

    Ok(None)
}

fn same_source_and_ref(
    cwd: &Path,
    repo_config: &RepoConfig,
    locked_repo: &LockedRepo,
) -> Result<bool> {
    if locked_repo.source != repo_config.source {
        return Ok(false);
    }
    let parsed = parse_source(&repo_config.source, cwd)?;
    if parsed.source_type != locked_repo.source_type {
        return Ok(false);
    }
    if parsed.source_type != SourceType::Local && parsed.url != locked_repo.url {
        return Ok(false);
    }
    let effective_ref = repo_config.git_ref.as_deref().or(parsed.git_ref.as_deref());
    Ok(effective_ref == locked_repo.git_ref.as_deref())
}

#[derive(Debug, Clone, Default)]
pub struct InitOptions<'a> {
    pub store_dir: Option<&'a str>,
    pub link_dir: Option<&'a str>,
    pub mise: bool,
    pub mise_mode: MiseIntegrationMode,
    pub mise_command: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct InitResult {
    pub manifest_created: bool,
    pub manifest_path: PathBuf,
    pub mise_result: Option<MiseUpsertResult>,
}

pub fn init_project(cwd: &Path, options: InitOptions<'_>) -> Result<InitResult> {
    let existing = read_manifest(cwd)?;
    let mut manifest_created = false;
    let effective_store_dir: String;
    let effective_link_dir: String;

    if let Some(existing_manifest) = existing {
        effective_store_dir = options
            .store_dir
            .unwrap_or(&existing_manifest.store_dir)
            .to_string();
        effective_link_dir = options
            .link_dir
            .unwrap_or(&existing_manifest.link_dir)
            .to_string();
    } else {
        xx::file::mkdirp(cwd)?;
        let manifest = create_empty_manifest(options.store_dir, options.link_dir);
        write_manifest(cwd, &manifest)?;
        manifest_created = true;
        effective_store_dir = manifest.store_dir;
        effective_link_dir = manifest.link_dir;
    }

    let mise_result = if options.mise {
        Some(upsert_mise_toml(
            cwd,
            &RenderMiseConfigOptions {
                command: options.mise_command.unwrap_or("skills"),
                store_dir: &effective_store_dir,
                link_dir: &effective_link_dir,
                mode: options.mise_mode,
            },
        )?)
    } else {
        None
    };

    Ok(InitResult {
        manifest_created,
        manifest_path: get_manifest_path(cwd),
        mise_result,
    })
}

#[derive(Debug, Clone, Default)]
pub struct AddRepoOptions<'a> {
    pub name: Option<&'a str>,
    pub git_ref: Option<&'a str>,
    pub skills: Option<Vec<String>>,
    pub exclude: Option<Vec<String>>,
    pub rename: Option<BTreeMap<String, String>>,
    pub no_link: bool,
    pub default_store_dir: Option<&'a str>,
    pub default_link_dir: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct AddRepoResult {
    pub repo_name: String,
    pub locked_repo: LockedRepo,
    pub installed_skills: Vec<String>,
    pub link_result: Option<LinkResult>,
}

pub fn add_repo(cwd: &Path, source: &str, options: AddRepoOptions<'_>) -> Result<AddRepoResult> {
    xx::file::mkdirp(cwd)?;
    let manifest = read_manifest(cwd)?.unwrap_or_else(|| {
        create_empty_manifest(options.default_store_dir, options.default_link_dir)
    });
    let lock = read_lock(cwd)?.unwrap_or_else(create_empty_lock);

    let repo_name = match options.name {
        Some(name) => {
            assert_safe_name(name, "repository name")?;
            name.to_string()
        }
        None => derive_repo_name(source)?,
    };
    if let Some(git_ref) = options.git_ref {
        assert_safe_git_ref(git_ref)?;
    }

    let existing = manifest.repos.get(&repo_name);
    if let Some(ex) = existing
        && ex.source != source
    {
        return Err(SkillsError::RepoCollision {
            repo: repo_name,
            existing_source: ex.source.clone(),
        });
    }

    let explicit_skills = options.skills.filter(|v| !v.is_empty());
    let effective_skills = explicit_skills
        .clone()
        .or_else(|| existing.and_then(|e| e.skills.clone()));

    let merged_rename = match (existing.and_then(|e| e.rename.as_ref()), options.rename) {
        (Some(prev), Some(next)) if !next.is_empty() => {
            let mut m = prev.clone();
            if let Some(skill_list) = &explicit_skills
                && !skill_list.iter().any(|s| s == "*")
            {
                m.retain(|from, _| skill_list.iter().any(|s| s == from));
            }
            m.extend(next);
            (!m.is_empty()).then_some(m)
        }
        (_, Some(next)) if !next.is_empty() => Some(next),
        (Some(prev), _) => {
            let mut m = prev.clone();
            if let Some(skill_list) = &explicit_skills
                && !skill_list.iter().any(|s| s == "*")
            {
                m.retain(|from, _| skill_list.iter().any(|s| s == from));
            }
            (!m.is_empty()).then_some(m)
        }
        _ => None,
    };

    let repo_config = RepoConfig {
        source: source.to_string(),
        git_ref: options
            .git_ref
            .map(ToString::to_string)
            .or_else(|| existing.and_then(|e| e.git_ref.clone())),
        skills: effective_skills,
        exclude: options
            .exclude
            .filter(|v| !v.is_empty())
            .or_else(|| existing.and_then(|e| e.exclude.clone())),
        rename: merged_rename,
    };

    let staged = stage_and_install_repo(StageRepoOptions {
        cwd,
        store_dir: &manifest.store_dir,
        repo_name: &repo_name,
        repo_config: &repo_config,
        pinned_commit: None,
        expected_source_type: None,
        expected_hashes: None,
    })?;

    let mut next_manifest = manifest.clone();
    next_manifest.repos.insert(repo_name.clone(), repo_config);
    let mut next_lock = lock.clone();
    next_lock
        .repos
        .insert(repo_name.clone(), staged.locked_repo.clone());

    let link_result = if !options.no_link {
        match sync_links(
            cwd,
            &next_manifest,
            Some(&next_lock),
            SyncLinksOptions::default(),
        ) {
            Ok(res) => Some(res),
            Err(err) => {
                if existing.is_none() {
                    let _ = remove_store_subdir_contained(
                        cwd,
                        &manifest.store_dir,
                        Path::new(&repo_name),
                    );
                }
                return Err(err);
            }
        }
    } else {
        None
    };

    write_manifest(cwd, &next_manifest)?;
    write_lock(cwd, &next_lock)?;

    Ok(AddRepoResult {
        repo_name,
        locked_repo: staged.locked_repo,
        installed_skills: staged.installed_skills,
        link_result,
    })
}

#[derive(Debug, Clone)]
pub(crate) struct EditRepoOptions<'a> {
    pub(crate) original_name: &'a str,
    pub(crate) new_name: Option<&'a str>,
    pub(crate) source: &'a str,
    pub(crate) git_ref: Option<&'a str>,
    pub(crate) skills: Option<Vec<String>>,
    pub(crate) exclude: Option<Vec<String>>,
    pub(crate) rename: Option<BTreeMap<String, String>>,
}

pub(crate) fn edit_repo(cwd: &Path, options: EditRepoOptions<'_>) -> Result<AddRepoResult> {
    let manifest = require_manifest(cwd)?;
    if !manifest.repos.contains_key(options.original_name) {
        return Err(SkillsError::RepoNotDeclared {
            repo: options.original_name.to_string(),
        });
    }
    let lock = read_lock(cwd)?.unwrap_or_else(create_empty_lock);

    let repo_name = match options.new_name {
        Some(name) if !name.is_empty() => {
            assert_safe_name(name, "repository name")?;
            name.to_string()
        }
        _ => options.original_name.to_string(),
    };

    if repo_name != options.original_name
        && let Some(existing) = manifest.repos.get(&repo_name)
    {
        return Err(SkillsError::RepoCollision {
            repo: repo_name,
            existing_source: existing.source.clone(),
        });
    }

    if let Some(git_ref) = options.git_ref {
        assert_safe_git_ref(git_ref)?;
    }

    let repo_config = RepoConfig {
        source: options.source.to_string(),
        git_ref: options.git_ref.map(ToString::to_string),
        skills: options.skills.filter(|v| !v.is_empty()),
        exclude: options.exclude.filter(|v| !v.is_empty()),
        rename: options.rename.filter(|m| !m.is_empty()),
    };

    let staged = stage_and_install_repo(StageRepoOptions {
        cwd,
        store_dir: &manifest.store_dir,
        repo_name: &repo_name,
        repo_config: &repo_config,
        pinned_commit: None,
        expected_source_type: None,
        expected_hashes: None,
    })?;

    let mut next_manifest = manifest.clone();
    let mut next_lock = lock.clone();
    if repo_name != options.original_name {
        next_manifest.repos.remove(options.original_name);
        next_lock.repos.remove(options.original_name);
    }
    next_manifest.repos.insert(repo_name.clone(), repo_config);
    next_lock
        .repos
        .insert(repo_name.clone(), staged.locked_repo.clone());

    let link_result = match sync_links(
        cwd,
        &next_manifest,
        Some(&next_lock),
        SyncLinksOptions::default(),
    ) {
        Ok(res) => Some(res),
        Err(err) => {
            if repo_name != options.original_name {
                let _ =
                    remove_store_subdir_contained(cwd, &manifest.store_dir, Path::new(&repo_name));
            }
            return Err(err);
        }
    };

    if repo_name != options.original_name {
        remove_store_subdir_contained(cwd, &manifest.store_dir, Path::new(options.original_name))?;
    }

    write_manifest(cwd, &next_manifest)?;
    write_lock(cwd, &next_lock)?;

    Ok(AddRepoResult {
        repo_name,
        locked_repo: staged.locked_repo,
        installed_skills: staged.installed_skills,
        link_result,
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct InstallAllOptions {
    pub frozen: bool,
    pub force: bool,
    pub no_link: bool,
}

#[derive(Debug, Clone)]
pub struct InstalledRepoSummary {
    pub repo: String,
    pub skills: Vec<String>,
    pub cached: bool,
}

#[derive(Debug, Clone)]
pub struct InstallAllResult {
    pub installed: Vec<InstalledRepoSummary>,
    pub removed_repos: Vec<String>,
    pub link_result: Option<LinkResult>,
}

pub fn install_all(cwd: &Path, options: InstallAllOptions) -> Result<InstallAllResult> {
    let manifest = require_manifest(cwd)?;
    let existing_lock = read_lock(cwd)?;

    if options.frozen && existing_lock.is_none() {
        return Err(SkillsError::FrozenLockfile {
            reason: "skills-cli.lock does not exist".to_string(),
        });
    }

    let mut lock = existing_lock.unwrap_or_else(create_empty_lock);
    if options.frozen {
        for locked_repo_name in lock.repos.keys() {
            if !manifest.repos.contains_key(locked_repo_name) {
                return Err(SkillsError::FrozenLockfile {
                    reason: format!(
                        "repo \"{locked_repo_name}\" is in skills-cli.lock but missing from {MANIFEST_FILE}"
                    ),
                });
            }
        }
    }

    let mut installed = Vec::new();

    for (repo_name, repo_config) in &manifest.repos {
        let locked_repo = lock.repos.get(repo_name).cloned();

        let mismatch = match &locked_repo {
            Some(lr) => lock_mismatch_reason(cwd, repo_name, repo_config, lr)?,
            None => Some(format!(
                "repo \"{repo_name}\" is in {MANIFEST_FILE} but missing from skills-cli.lock"
            )),
        };

        if options.frozen
            && let Some(reason) = mismatch
        {
            return Err(SkillsError::FrozenLockfile { reason });
        }

        if options.frozen
            && let Some(lr) = &locked_repo
        {
            for (skill_name, locked_skill) in &lr.skills {
                if !is_valid_sha256_hex(&locked_skill.computed_hash) {
                    return Err(SkillsError::FrozenLockfile {
                        reason: format!(
                            "for \"{repo_name}/{skill_name}\": missing or invalid SHA-256 computedHash in skills-cli.lock"
                        ),
                    });
                }
            }
        }

        let full_lock_match = mismatch.is_none();
        if full_lock_match
            && let Some(lr) = &locked_repo
            && !options.force
        {
            let disk = check_repo_on_disk(cwd, &manifest.store_dir, repo_name, lr)?;
            if disk.all_match {
                installed.push(InstalledRepoSummary {
                    repo: repo_name.clone(),
                    skills: lr.skills.keys().cloned().collect(),
                    cached: true,
                });
                continue;
            }
        }

        let expected_hashes: Option<BTreeMap<String, String>> = if options.frozen {
            locked_repo.as_ref().map(|lr| {
                lr.skills
                    .iter()
                    .map(|(k, v)| (k.clone(), v.computed_hash.clone()))
                    .collect()
            })
        } else {
            None
        };

        let same_locked_source = match &locked_repo {
            Some(lr) => same_source_and_ref(cwd, repo_config, lr)?,
            None => false,
        };
        let pinned_commit = if same_locked_source {
            locked_repo.as_ref().and_then(|lr| lr.commit.as_deref())
        } else {
            None
        };
        let expected_source_type = if options.frozen || same_locked_source {
            locked_repo.as_ref().map(|lr| lr.source_type)
        } else {
            None
        };
        let staged = stage_and_install_repo(StageRepoOptions {
            cwd,
            store_dir: &manifest.store_dir,
            repo_name,
            repo_config,
            pinned_commit,
            expected_source_type,
            expected_hashes: expected_hashes.as_ref(),
        })?;

        if !options.frozen {
            lock.repos.insert(repo_name.clone(), staged.locked_repo);
        }

        installed.push(InstalledRepoSummary {
            repo: repo_name.clone(),
            skills: staged.installed_skills,
            cached: false,
        });
    }

    let locked_names: Vec<String> = lock.repos.keys().cloned().collect();
    let mut removed_repos = Vec::new();
    for locked_repo_name in locked_names {
        if !manifest.repos.contains_key(&locked_repo_name) {
            if options.frozen {
                return Err(SkillsError::FrozenLockfile {
                    reason: format!(
                        "repo \"{locked_repo_name}\" is in skills-cli.lock but missing from {MANIFEST_FILE}"
                    ),
                });
            }
            lock.repos.remove(&locked_repo_name);
            remove_store_subdir_contained(cwd, &manifest.store_dir, Path::new(&locked_repo_name))?;
            removed_repos.push(locked_repo_name);
        }
    }
    removed_repos.sort();

    if !options.no_link {
        // Validate link plan (including cross-repo collisions) before persisting skills-cli.lock.
        collect_desired_links_with_mode(cwd, &manifest, Some(&lock), options.frozen)?;
    }

    if !options.frozen {
        write_lock(cwd, &lock)?;
    }

    let link_result = if !options.no_link {
        Some(sync_links(
            cwd,
            &manifest,
            Some(&lock),
            SyncLinksOptions {
                frozen: options.frozen,
                ..Default::default()
            },
        )?)
    } else {
        None
    };

    Ok(InstallAllResult {
        installed,
        removed_repos,
        link_result,
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CheckOptions {
    pub offline: bool,
}

pub fn check_all(cwd: &Path, options: CheckOptions) -> Result<CheckReport> {
    let manifest = require_manifest(cwd)?;
    check_all_with_manifest(cwd, &manifest, options)
}

fn check_all_with_manifest(
    cwd: &Path,
    manifest: &SkillsManifest,
    options: CheckOptions,
) -> Result<CheckReport> {
    let lock = read_lock(cwd)?;
    let store_root = resolve_lexical(cwd, Path::new(&manifest.store_dir));
    let link_root = resolve_lexical(cwd, Path::new(&manifest.link_dir));

    let mut repo_statuses = Vec::new();

    for (repo_name, repo_config) in &manifest.repos {
        let locked_repo = lock.as_ref().and_then(|l| l.repos.get(repo_name));
        let unlocked = match locked_repo {
            Some(lr) => lock_mismatch_reason(cwd, repo_name, repo_config, lr)?.is_some(),
            None => true,
        };

        let mut skill_entries = Vec::new();
        if let Some(lr) = locked_repo {
            for (skill_name, locked_skill) in &lr.skills {
                let link_name = if locked_skill.link_name.is_empty() {
                    skill_name.clone()
                } else {
                    locked_skill.link_name.clone()
                };
                let store_path = store_root.join(repo_name).join(skill_name);
                let link_path = link_root.join(&link_name);

                let mut actual_hash = None;
                let health = if !store_path.exists() {
                    SkillHealth::Missing
                } else {
                    let computed = compute_skill_hash(&store_path)?;
                    let h = if !locked_skill.computed_hash.is_empty()
                        && computed != locked_skill.computed_hash
                    {
                        SkillHealth::Modified
                    } else {
                        inspect_skill_link_in(
                            &store_root,
                            &link_root,
                            repo_name,
                            skill_name,
                            &link_name,
                        )
                    };
                    actual_hash = Some(computed);
                    h
                };

                skill_entries.push(SkillStatusEntry {
                    repo: repo_name.clone(),
                    skill: skill_name.clone(),
                    link_name,
                    store_path: path_to_slash_string(&relative_path(cwd, &store_path)),
                    link_path: path_to_slash_string(&relative_path(cwd, &link_path)),
                    health,
                    expected_hash: Some(locked_skill.computed_hash.clone()),
                    actual_hash,
                });
            }
        }

        let mut remote_commit = None;
        let mut remote_error = None;
        let mut update_available = false;

        if !options.offline
            && let Some(lr) = locked_repo
            && !unlocked
        {
            if lr.source_type.is_git() {
                let gh_pair = parse_source(&lr.source, cwd)
                    .ok()
                    .and_then(|p| p.github_owner_repo);
                let ref_to_check = repo_config.git_ref.as_deref().or(lr.git_ref.as_deref());
                match resolve_remote_commit(&lr.url, ref_to_check, gh_pair.as_ref()) {
                    Ok(rc) => {
                        remote_commit = rc;
                        if let (Some(remote), Some(locked)) = (&remote_commit, &lr.commit)
                            && remote != locked
                        {
                            update_available = true;
                        }
                    }
                    Err(err) => {
                        remote_error = Some(err.to_string());
                    }
                }
            } else if lr.source_type == SourceType::Local {
                let local_dir = parse_source(&lr.source, cwd)
                    .ok()
                    .and_then(|p| p.local_path)
                    .unwrap_or_else(|| PathBuf::from(&lr.url));
                remote_commit = get_local_git_head(&local_dir);
                if let (Some(remote), Some(locked)) = (&remote_commit, &lr.commit)
                    && remote != locked
                {
                    update_available = true;
                }
            }
        }

        repo_statuses.push(RepoCheckStatus {
            repo: repo_name.clone(),
            source: repo_config.source.clone(),
            git_ref: repo_config
                .git_ref
                .clone()
                .or_else(|| locked_repo.and_then(|lr| lr.git_ref.clone())),
            locked_commit: locked_repo.and_then(|lr| lr.commit.clone()),
            remote_commit,
            update_available,
            unlocked,
            remote_error,
            skills: skill_entries,
        });
    }

    let mut link_error = None;
    let stale_links = match collect_desired_links(cwd, manifest, lock.as_ref()) {
        Ok(desired) => find_stale_managed_links(cwd, manifest, &desired)?,
        Err(err) => {
            link_error = Some(err.to_string());
            Vec::new()
        }
    };

    let ok = link_error.is_none()
        && stale_links.is_empty()
        && repo_statuses.iter().all(|r| {
            !r.unlocked
                && !r.update_available
                && r.remote_error.is_none()
                && r.skills.iter().all(|s| s.health == SkillHealth::Ok)
        });

    Ok(CheckReport {
        ok,
        repos: repo_statuses,
        stale_links,
        link_error,
    })
}

#[derive(Debug, Clone, Default)]
pub struct UpdateOptions {
    pub repos: Vec<String>,
    pub force: bool,
    pub no_link: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, AsRefStr)]
#[strum(serialize_all = "kebab-case")]
pub enum UpdateStatus {
    Updated,
    UpToDate,
    WouldUpdate,
}

#[derive(Debug, Clone)]
pub struct RepoUpdateOutcome {
    pub repo: String,
    pub status: UpdateStatus,
    pub previous_commit: Option<String>,
    pub new_commit: Option<String>,
    pub installed_skills: Vec<String>,
    pub pruned_skills: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct UpdateResult {
    pub outcomes: Vec<RepoUpdateOutcome>,
    pub link_result: Option<LinkResult>,
}

pub fn update_repos(cwd: &Path, options: UpdateOptions) -> Result<UpdateResult> {
    let manifest = require_manifest(cwd)?;
    let mut lock = read_lock(cwd)?.unwrap_or_else(create_empty_lock);

    let target_names: Vec<String> = if options.repos.is_empty() {
        manifest.repos.keys().cloned().collect()
    } else {
        options.repos.clone()
    };

    for name in &target_names {
        if !manifest.repos.contains_key(name) {
            return Err(SkillsError::RepoNotDeclared { repo: name.clone() });
        }
    }

    let mut outcomes = Vec::new();

    for repo_name in target_names {
        let Some(repo_config) = manifest.repos.get(&repo_name) else {
            return Err(SkillsError::RepoNotDeclared { repo: repo_name });
        };
        let locked_repo = lock.repos.get(&repo_name).cloned();

        let mut disk_all_match = false;
        if let Some(lr) = &locked_repo {
            let disk = check_repo_on_disk(cwd, &manifest.store_dir, &repo_name, lr)?;
            if !disk.modified.is_empty() && !options.force {
                return Err(SkillsError::LocalDrift {
                    repo: repo_name,
                    skills: disk.modified.join(", "),
                });
            }
            disk_all_match = disk.all_match;
        }

        let mut remote_commit = None;
        let lock_matches = match &locked_repo {
            Some(lr) => lock_mismatch_reason(cwd, &repo_name, repo_config, lr)?.is_none(),
            None => false,
        };
        if let Some(lr) = &locked_repo
            && !options.force
            && disk_all_match
            && lock_matches
        {
            if lr.source_type.is_git() {
                let gh_pair = parse_source(&lr.source, cwd)
                    .ok()
                    .and_then(|p| p.github_owner_repo);
                let ref_to_check = repo_config.git_ref.as_deref().or(lr.git_ref.as_deref());
                remote_commit = resolve_remote_commit(&lr.url, ref_to_check, gh_pair.as_ref())
                    .ok()
                    .flatten();
            } else if lr.source_type == SourceType::Local {
                let local_dir = parse_source(&lr.source, cwd)
                    .ok()
                    .and_then(|p| p.local_path)
                    .unwrap_or_else(|| PathBuf::from(&lr.url));
                remote_commit = get_local_git_head(&local_dir);
            }

            if let (Some(remote), Some(locked)) = (&remote_commit, &lr.commit)
                && remote == locked
            {
                outcomes.push(RepoUpdateOutcome {
                    repo: repo_name,
                    status: UpdateStatus::UpToDate,
                    previous_commit: Some(locked.clone()),
                    new_commit: Some(remote.clone()),
                    installed_skills: lr.skills.keys().cloned().collect(),
                    pruned_skills: Vec::new(),
                });
                continue;
            }
        }

        if options.dry_run {
            if remote_commit.is_none()
                && let Ok(parsed) = parse_source(&repo_config.source, cwd)
            {
                if parsed.source_type.is_git() {
                    let ref_to_check = repo_config
                        .git_ref
                        .as_deref()
                        .or(parsed.git_ref.as_deref())
                        .or_else(|| locked_repo.as_ref().and_then(|lr| lr.git_ref.as_deref()));
                    remote_commit = resolve_remote_commit(
                        &parsed.url,
                        ref_to_check,
                        parsed.github_owner_repo.as_ref(),
                    )
                    .ok()
                    .flatten();
                } else {
                    let local_dir = parsed
                        .local_path
                        .unwrap_or_else(|| PathBuf::from(&parsed.url));
                    remote_commit = get_local_git_head(&local_dir);
                }
            }
            outcomes.push(RepoUpdateOutcome {
                repo: repo_name,
                status: UpdateStatus::WouldUpdate,
                previous_commit: locked_repo.as_ref().and_then(|lr| lr.commit.clone()),
                new_commit: remote_commit,
                installed_skills: locked_repo
                    .as_ref()
                    .map(|lr| lr.skills.keys().cloned().collect())
                    .unwrap_or_default(),
                pruned_skills: Vec::new(),
            });
            continue;
        }

        let staged = stage_and_install_repo(StageRepoOptions {
            cwd,
            store_dir: &manifest.store_dir,
            repo_name: &repo_name,
            repo_config,
            pinned_commit: None,
            expected_source_type: locked_repo
                .as_ref()
                .filter(|lr| lr.source == repo_config.source)
                .map(|lr| lr.source_type),
            expected_hashes: None,
        })?;

        let previous_commit = locked_repo.and_then(|lr| lr.commit);
        let new_commit = staged.locked_repo.commit.clone();
        lock.repos.insert(repo_name.clone(), staged.locked_repo);
        outcomes.push(RepoUpdateOutcome {
            repo: repo_name,
            status: UpdateStatus::Updated,
            previous_commit,
            new_commit,
            installed_skills: staged.installed_skills,
            pruned_skills: staged.pruned_skills,
        });
    }

    let link_result = if !options.dry_run {
        if !options.no_link {
            collect_desired_links(cwd, &manifest, Some(&lock))?;
        }
        write_lock(cwd, &lock)?;
        if !options.no_link {
            Some(sync_links(
                cwd,
                &manifest,
                Some(&lock),
                SyncLinksOptions::default(),
            )?)
        } else {
            None
        }
    } else {
        None
    };

    Ok(UpdateResult {
        outcomes,
        link_result,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct LinkProjectOptions {
    pub dry_run: bool,
    pub prune: bool,
    pub with_mise_skills: bool,
}

impl Default for LinkProjectOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            prune: true,
            with_mise_skills: false,
        }
    }
}

pub fn link_project(cwd: &Path, options: LinkProjectOptions) -> Result<LinkResult> {
    let manifest = require_manifest(cwd)?;
    let lock = read_lock(cwd)?;
    let mut result = sync_links(
        cwd,
        &manifest,
        lock.as_ref(),
        SyncLinksOptions {
            dry_run: options.dry_run,
            prune: options.prune,
            frozen: false,
        },
    )?;

    if options.with_mise_skills && !options.dry_run {
        result.mise_skills_synced = run_mise_skills_sync(cwd, &manifest.link_dir);
    }

    Ok(result)
}

#[derive(Debug, Clone, Default)]
pub struct RemoveRepoOptions {
    pub skills: Vec<String>,
    pub no_link: bool,
}

#[derive(Debug, Clone)]
pub struct RemoveRepoResult {
    pub removed_repo: bool,
    pub removed_skills: Vec<String>,
    pub link_result: Option<LinkResult>,
}

pub fn remove_repo(
    cwd: &Path,
    repo_name: &str,
    options: RemoveRepoOptions,
) -> Result<RemoveRepoResult> {
    let mut manifest = require_manifest(cwd)?;
    let mut lock = read_lock(cwd)?.unwrap_or_else(create_empty_lock);

    if !manifest.repos.contains_key(repo_name) {
        return Err(SkillsError::RepoNotDeclared {
            repo: repo_name.to_string(),
        });
    }

    assert_safe_name(repo_name, "repository name")?;
    let mut removed_skills = Vec::new();
    let mut removed_repo = false;

    if !options.skills.is_empty() {
        for raw_name in &options.skills {
            assert_safe_name(raw_name, "skill name")?;
        }
        let requested: BTreeSet<String> = options.skills.into_iter().collect();

        let locked_repo_snapshot = lock.repos.get(repo_name).cloned();
        let manifest_skills_snapshot = manifest.repos.get(repo_name).and_then(|c| c.skills.clone());

        let mut resolved: Vec<(String, String)> = Vec::new();
        for target in &requested {
            if let Some(lr) = &locked_repo_snapshot {
                if let Some(ls) = lr.skills.get(target) {
                    resolved.push((target.clone(), ls.source_name.clone()));
                } else if let Some((installed_name, ls)) =
                    lr.skills.iter().find(|(_, ls)| ls.source_name == *target)
                {
                    resolved.push((installed_name.clone(), ls.source_name.clone()));
                } else {
                    let avail: Vec<&str> = lr.skills.keys().map(String::as_str).collect();
                    return Err(SkillsError::SkillNotFound {
                        repo: repo_name.to_string(),
                        skill: target.clone(),
                        available: if avail.is_empty() {
                            "(none)".to_string()
                        } else {
                            avail.join(", ")
                        },
                    });
                }
            } else if let Some(skills) = &manifest_skills_snapshot
                && !skills.iter().any(|s| s == "*")
            {
                if skills.iter().any(|s| s == target) {
                    resolved.push((target.clone(), target.clone()));
                } else {
                    return Err(SkillsError::SkillNotFound {
                        repo: repo_name.to_string(),
                        skill: target.clone(),
                        available: skills.join(", "),
                    });
                }
            } else {
                resolved.push((target.clone(), target.clone()));
            }
        }

        let removed_installed: BTreeSet<String> =
            resolved.iter().map(|(inst, _)| inst.clone()).collect();
        let removed_sources: BTreeSet<String> =
            resolved.iter().map(|(_, src)| src.clone()).collect();

        let mut remove_entire_repo = false;
        {
            let Some(repo_config) = manifest.repos.get_mut(repo_name) else {
                return Err(SkillsError::RepoNotDeclared {
                    repo: repo_name.to_string(),
                });
            };
            if let Some(skills) = &mut repo_config.skills
                && !skills.is_empty()
                && !skills.iter().any(|s| s == "*")
            {
                skills.retain(|s| !removed_sources.contains(s));
                if skills.is_empty() {
                    remove_entire_repo = true;
                }
            } else {
                let mut existing_exclude: BTreeSet<String> = repo_config
                    .exclude
                    .take()
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                for s in &removed_sources {
                    existing_exclude.insert(s.clone());
                }
                repo_config.exclude = Some(existing_exclude.into_iter().collect());
            }

            if let Some(rename) = &mut repo_config.rename {
                rename.retain(|from, to| {
                    !removed_sources.contains(from) && !removed_installed.contains(to)
                });
                if rename.is_empty() {
                    repo_config.rename = None;
                }
            }
        }

        if let Some(lr) = lock.repos.get_mut(repo_name) {
            for inst in &removed_installed {
                lr.skills.remove(inst);
            }
            if lr.skills.is_empty() {
                remove_entire_repo = true;
            }
        }

        let repo_rel = Path::new(&manifest.store_dir).join(repo_name);
        let repo_dir = StoreDir::open(cwd, &repo_rel, false)?;
        for inst in &removed_installed {
            assert_safe_name(inst, "skill name")?;
            if let Some(dir) = &repo_dir {
                dir.remove_subdir(inst.as_ref())?;
            }
            removed_skills.push(inst.clone());
        }
        drop(repo_dir);

        if remove_entire_repo {
            manifest.repos.remove(repo_name);
            lock.repos.remove(repo_name);
            remove_store_subdir_contained(cwd, &manifest.store_dir, Path::new(repo_name))?;
            removed_repo = true;
        }
    } else {
        if let Some(lr) = lock.repos.get(repo_name) {
            removed_skills.extend(lr.skills.keys().cloned());
        }
        manifest.repos.remove(repo_name);
        lock.repos.remove(repo_name);
        remove_store_subdir_contained(cwd, &manifest.store_dir, Path::new(repo_name))?;
        removed_repo = true;
    }

    removed_skills.sort();
    write_manifest(cwd, &manifest)?;
    write_lock(cwd, &lock)?;

    let link_result = if !options.no_link {
        Some(sync_links(
            cwd,
            &manifest,
            Some(&lock),
            SyncLinksOptions::default(),
        )?)
    } else {
        None
    };

    Ok(RemoveRepoResult {
        removed_repo,
        removed_skills,
        link_result,
    })
}

pub fn list_installed(cwd: &Path) -> Result<ListReport> {
    let Some(manifest) = read_manifest(cwd)? else {
        return Ok(ListReport {
            store_dir: DEFAULT_STORE_DIR.to_string(),
            link_dir: DEFAULT_LINK_DIR.to_string(),
            repos: Vec::new(),
            stale_links: Vec::new(),
        });
    };

    let report = check_all_with_manifest(cwd, &manifest, CheckOptions { offline: true })?;
    Ok(ListReport {
        store_dir: manifest.store_dir,
        link_dir: manifest.link_dir,
        repos: report.repos,
        stale_links: report.stale_links,
    })
}
