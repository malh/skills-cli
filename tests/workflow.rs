use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use skills_cli::mise::{MiseIntegrationMode, RenderMiseConfigOptions, upsert_mise_toml};
use skills_cli::operations::{
    AddRepoOptions, CheckOptions, InstallAllOptions, LinkProjectOptions, RemoveRepoOptions,
    UpdateOptions, UpdateStatus, add_repo, check_all, install_all, link_project, list_installed,
    remove_repo, update_repos,
};
use skills_cli::types::SkillHealth;
use tempfile::TempDir;
use usage_rs::test as harness;

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("git command failed to spawn");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write_skill(repo_dir: &Path, name: &str, body: &str) {
    let skill_dir = repo_dir.join("skills").join(name);
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: Test skill {name}\n---\n\n{body}\n"),
    )
    .unwrap();
}

struct UpstreamRepo {
    _parent: TempDir,
    dir: PathBuf,
    url: String,
    commit: String,
}

fn create_git_skill_repo(repo_dir_name: &str, skills: &[(&str, &str)]) -> UpstreamRepo {
    let parent = TempDir::new().unwrap();
    let dir = parent.path().join(repo_dir_name);
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-b", "main"]);
    for (name, body) in skills {
        write_skill(&dir, name, body);
    }
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-m", "initial"]);
    let commit = git(&dir, &["rev-parse", "HEAD"]);
    let url = format!("file://{}", dir.display());
    UpstreamRepo {
        _parent: parent,
        dir,
        url,
        commit,
    }
}

#[test]
fn full_workflow_add_frozen_check_drift_update_and_cli_exit_codes() {
    let upstream = create_git_skill_repo(
        "acme-skills",
        &[
            ("alpha", "Alpha v1 instructions"),
            ("beta", "Beta v1 instructions"),
        ],
    );
    let project = TempDir::new().unwrap();

    // 1. Add repo
    let added = add_repo(
        project.path(),
        &upstream.url,
        AddRepoOptions {
            git_ref: Some("main"),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(added.repo_name, "acme-skills");
    assert_eq!(added.installed_skills, ["alpha", "beta"]);
    assert_eq!(
        added.locked_repo.commit.as_deref(),
        Some(upstream.commit.as_str())
    );

    // Verify store layout: .agent/<reponame>/<skill>/SKILL.md
    assert!(
        project
            .path()
            .join(".agent/acme-skills/alpha/SKILL.md")
            .exists()
    );
    assert!(
        project
            .path()
            .join(".agent/acme-skills/beta/SKILL.md")
            .exists()
    );

    // Verify portable relative symlinks in .agents/skills/<skill>
    let alpha_link = project.path().join(".agents/skills/alpha");
    assert!(
        fs::symlink_metadata(&alpha_link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_link(&alpha_link).unwrap(),
        Path::new("../../.agent/acme-skills/alpha")
    );

    // 2. Clean check passes (and CLI binary returns exit code 0)
    let clean = check_all(project.path(), CheckOptions::default()).unwrap();
    assert!(clean.ok);
    assert!(!clean.repos[0].update_available);
    assert!(
        clean.repos[0]
            .skills
            .iter()
            .all(|s| s.health == SkillHealth::Ok)
    );

    let cli_clean = harness::command!(
        "skills-cli",
        "-C",
        project.path().to_str().unwrap(),
        "check",
        "--json"
    )
    .assert_success();
    let parsed_json: serde_json::Value = serde_json::from_str(cli_clean.stdout_text()).unwrap();
    assert_eq!(parsed_json["ok"], true);

    // 3. Advance upstream (update alpha, add gamma, remove beta) and verify fresh-clone --frozen restores v1
    write_skill(&upstream.dir, "alpha", "Alpha v2 instructions");
    write_skill(&upstream.dir, "gamma", "Gamma v2 new skill");
    fs::remove_dir_all(upstream.dir.join("skills/beta")).unwrap();
    git(&upstream.dir, &["add", "-A"]);
    git(&upstream.dir, &["commit", "-m", "v2"]);
    let commit_v2 = git(&upstream.dir, &["rev-parse", "HEAD"]);

    // Simulate fresh clone: delete .agent and .agents
    fs::remove_dir_all(project.path().join(".agent")).unwrap();
    fs::remove_dir_all(project.path().join(".agents")).unwrap();

    // Missing dirs detected by check with exit code 1
    let missing_out = harness::command!(
        "skills-cli",
        "-C",
        project.path().to_str().unwrap(),
        "check",
        "--offline",
        "--json"
    );
    assert_eq!(missing_out.status.code(), Some(1));
    let missing_json: serde_json::Value = serde_json::from_str(missing_out.stdout_text()).unwrap();
    assert_eq!(missing_json["ok"], false);
    assert_eq!(missing_json["repos"][0]["skills"][0]["health"], "missing");

    // Frozen install restores exact locked v1 commit + hashes
    let lock_before = fs::read_to_string(project.path().join("skills-cli.lock")).unwrap();
    let frozen = install_all(
        project.path(),
        InstallAllOptions {
            frozen: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(frozen.installed[0].skills, ["alpha", "beta"]);
    assert_eq!(
        fs::read_to_string(project.path().join("skills-cli.lock")).unwrap(),
        lock_before,
        "--frozen must never rewrite skills-cli.lock"
    );
    let alpha_v1 =
        fs::read_to_string(project.path().join(".agent/acme-skills/alpha/SKILL.md")).unwrap();
    assert!(alpha_v1.contains("Alpha v1 instructions"));

    // 4. Check detects upstream update (exit code 1)
    let outdated = harness::command!(
        "skills-cli",
        "-C",
        project.path().to_str().unwrap(),
        "check",
        "--json"
    );
    assert_eq!(outdated.status.code(), Some(1));
    let outdated_json: serde_json::Value = serde_json::from_str(outdated.stdout_text()).unwrap();
    assert_eq!(outdated_json["ok"], false);
    assert_eq!(outdated_json["repos"][0]["updateAvailable"], true);
    assert_eq!(outdated_json["repos"][0]["lockedCommit"], upstream.commit);
    assert_eq!(outdated_json["repos"][0]["remoteCommit"], commit_v2);

    // 5. Check detects broken link & stale managed link (exit code 1)
    #[cfg(unix)]
    {
        let stale_link = project.path().join(".agents/skills/ghost");
        std::os::unix::fs::symlink("../../.agent/acme-skills/ghost", &stale_link).unwrap();
        let stale_check = check_all(project.path(), CheckOptions { offline: true }).unwrap();
        assert!(!stale_check.ok);
        assert_eq!(stale_check.stale_links, ["ghost"]);

        // Re-link prunes stale link
        link_project(project.path(), LinkProjectOptions::default()).unwrap();
        assert!(!stale_link.exists());

        // Break beta symlink to point to wrong store target
        let beta_link = project.path().join(".agents/skills/beta");
        fs::remove_file(&beta_link).unwrap();
        std::os::unix::fs::symlink("../../.agent/acme-skills/nonexistent", &beta_link).unwrap();
        let broken_check = check_all(project.path(), CheckOptions { offline: true }).unwrap();
        assert!(!broken_check.ok);
        let beta_status = broken_check.repos[0]
            .skills
            .iter()
            .find(|s| s.skill == "beta")
            .unwrap();
        assert_eq!(beta_status.health, SkillHealth::BrokenLink);
        link_project(project.path(), LinkProjectOptions::default()).unwrap();
    }

    // 6. Local drift blocks update without --force
    fs::write(
        project.path().join(".agent/acme-skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: locally hacked\n---\n\nLocal edit\n",
    )
    .unwrap();
    let drift_check = check_all(project.path(), CheckOptions { offline: true }).unwrap();
    assert!(!drift_check.ok);
    let alpha_entry = drift_check.repos[0]
        .skills
        .iter()
        .find(|s| s.skill == "alpha")
        .unwrap();
    assert_eq!(alpha_entry.health, SkillHealth::Modified);

    let err = update_repos(project.path(), UpdateOptions::default()).unwrap_err();
    assert!(err.to_string().to_lowercase().contains("locally modified"));

    // 7. Force update pulls v2, prunes removed skill beta, adds gamma, relinks
    let updated = update_repos(
        project.path(),
        UpdateOptions {
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(updated.outcomes[0].status, UpdateStatus::Updated);
    assert_eq!(
        updated.outcomes[0].new_commit.as_deref(),
        Some(commit_v2.as_str())
    );
    assert_eq!(updated.outcomes[0].installed_skills, ["alpha", "gamma"]);
    assert_eq!(updated.outcomes[0].pruned_skills, ["beta"]);

    assert!(!project.path().join(".agent/acme-skills/beta").exists());
    assert!(!project.path().join(".agents/skills/beta").exists());
    assert_eq!(
        fs::read_link(project.path().join(".agents/skills/gamma")).unwrap(),
        Path::new("../../.agent/acme-skills/gamma")
    );
    let alpha_v2 =
        fs::read_to_string(project.path().join(".agent/acme-skills/alpha/SKILL.md")).unwrap();
    assert!(alpha_v2.contains("Alpha v2 instructions"));

    assert!(
        check_all(project.path(), CheckOptions::default())
            .unwrap()
            .ok
    );
}

#[test]
fn cross_repo_collision_rolls_back_and_resolves_via_rename_with_frontmatter_rewrite() {
    let repo_a = create_git_skill_repo("repo-a", &[("shared", "From A")]);
    let repo_b = create_git_skill_repo("repo-b", &[("shared", "From B")]);
    let project = TempDir::new().unwrap();

    add_repo(
        project.path(),
        &repo_a.url,
        AddRepoOptions {
            git_ref: Some("main"),
            ..Default::default()
        },
    )
    .unwrap();

    // Collision must fail AND roll back newly created .agent/repo-b
    let err = add_repo(
        project.path(),
        &repo_b.url,
        AddRepoOptions {
            git_ref: Some("main"),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().to_lowercase().contains("collision"));
    assert!(
        !project.path().join(".agent/repo-b").exists(),
        "collision must roll back newly staged .agent/repo-b"
    );

    // Resolve via rename
    add_repo(
        project.path(),
        &repo_b.url,
        AddRepoOptions {
            git_ref: Some("main"),
            rename: Some(BTreeMap::from([(
                "shared".to_string(),
                "repo-b-shared".to_string(),
            )])),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(
        fs::read_link(project.path().join(".agents/skills/shared")).unwrap(),
        Path::new("../../.agent/repo-a/shared")
    );
    assert_eq!(
        fs::read_link(project.path().join(".agents/skills/repo-b-shared")).unwrap(),
        Path::new("../../.agent/repo-b/repo-b-shared")
    );

    // Verify SKILL.md frontmatter `name:` was rewritten to `repo-b-shared`
    let renamed_md =
        fs::read_to_string(project.path().join(".agent/repo-b/repo-b-shared/SKILL.md")).unwrap();
    assert!(renamed_md.contains("name: repo-b-shared"));
    assert!(renamed_md.contains("From B"));

    assert!(
        check_all(project.path(), CheckOptions::default())
            .unwrap()
            .ok
    );
}

#[test]
fn preserves_unmanaged_dirs_and_external_symlinks() {
    let upstream = create_git_skill_repo("team-skills", &[("review", "Review checklist")]);
    let external_dir = TempDir::new().unwrap();
    fs::create_dir_all(external_dir.path().join("packslip-tool")).unwrap();
    fs::write(
        external_dir.path().join("packslip-tool/SKILL.md"),
        "# tool\n",
    )
    .unwrap();

    let project = TempDir::new().unwrap();
    let link_dir = project.path().join(".agents/skills");
    fs::create_dir_all(link_dir.join("handcrafted-local")).unwrap();
    fs::write(link_dir.join("handcrafted-local/SKILL.md"), "# local\n").unwrap();

    #[cfg(unix)]
    std::os::unix::fs::symlink(
        external_dir.path().join("packslip-tool"),
        link_dir.join("packslip-tool"),
    )
    .unwrap();

    add_repo(
        project.path(),
        &upstream.url,
        AddRepoOptions {
            git_ref: Some("main"),
            ..Default::default()
        },
    )
    .unwrap();
    link_project(project.path(), LinkProjectOptions::default()).unwrap();

    assert!(link_dir.join("handcrafted-local/SKILL.md").exists());
    #[cfg(unix)]
    assert_eq!(
        fs::read_link(link_dir.join("packslip-tool")).unwrap(),
        external_dir.path().join("packslip-tool")
    );

    remove_repo(project.path(), "team-skills", RemoveRepoOptions::default()).unwrap();
    assert!(!link_dir.join("review").exists());
    assert!(link_dir.join("handcrafted-local/SKILL.md").exists());
    #[cfg(unix)]
    assert_eq!(
        fs::read_link(link_dir.join("packslip-tool")).unwrap(),
        external_dir.path().join("packslip-tool")
    );

    let listed = list_installed(project.path()).unwrap();
    assert!(listed.repos.is_empty());
}

#[test]
fn rejects_symlinks_inside_fetched_skill() {
    let parent = TempDir::new().unwrap();
    let repo_dir = parent.path().join("bad-skill-repo");
    fs::create_dir_all(repo_dir.join("skills/sneaky")).unwrap();
    fs::write(
        repo_dir.join("skills/sneaky/SKILL.md"),
        "---\nname: sneaky\ndescription: Contains symlink\n---\n\nBody\n",
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/hosts", repo_dir.join("skills/sneaky/leak.txt")).unwrap();

    let project = TempDir::new().unwrap();
    let err = add_repo(
        project.path(),
        repo_dir.to_str().unwrap(),
        AddRepoOptions::default(),
    )
    .unwrap_err();
    assert!(err.to_string().to_lowercase().contains("symlink"));
}

#[test]
fn upserts_mise_toml_idempotently_preserving_user_config() {
    let project = TempDir::new().unwrap();
    let mise_path = project.path().join("mise.toml");
    fs::write(&mise_path, "[tools]\nnode = \"22\"\n").unwrap();

    let first = upsert_mise_toml(project.path(), &RenderMiseConfigOptions::default()).unwrap();
    assert_eq!(first.status.as_ref(), "appended");
    let content1 = fs::read_to_string(&mise_path).unwrap();
    assert!(content1.contains("[tools]\nnode = \"22\""));
    assert!(!content1.contains("[deps.skills]"));
    assert!(content1.contains("[settings.skills]"));
    assert!(content1.contains("[[watch_files]]"));
    assert!(content1.contains("[tasks.\"skills:check\"]"));

    let second = upsert_mise_toml(
        project.path(),
        &RenderMiseConfigOptions {
            command: "skills",
            store_dir: ".agent",
            link_dir: ".agents/skills",
            mode: MiseIntegrationMode::Deps,
        },
    )
    .unwrap();
    assert_eq!(second.status.as_ref(), "updated");
    let content2 = fs::read_to_string(&mise_path).unwrap();
    assert!(content2.contains("[tools]\nnode = \"22\""));
    assert!(content2.contains("[deps.skills]"));
    assert!(content2.contains("skills install --frozen"));
    assert!(!content2.contains("[[watch_files]]"));
    assert_eq!(content2.matches("# >>> skills >>>").count(), 1);
}

#[test]
fn manifest_filter_and_rename_edits_invalidate_cache_frozen_and_check() {
    let upstream = create_git_skill_repo(
        "filter-repo",
        &[("alpha", "Alpha body"), ("beta", "Beta body")],
    );
    let project = TempDir::new().unwrap();

    add_repo(
        project.path(),
        &upstream.url,
        AddRepoOptions {
            git_ref: Some("main"),
            ..Default::default()
        },
    )
    .unwrap();

    // Advance upstream so we can verify `skills install` stays pinned to the locked commit
    // when only skills/rename filters change.
    write_skill(&upstream.dir, "alpha", "Alpha v2 upstream");
    git(&upstream.dir, &["add", "-A"]);
    git(&upstream.dir, &["commit", "-m", "v2"]);

    // Edit skills-cli.toml to narrow to alpha and rename it to my-alpha
    let mut manifest = skills_cli::config::read_manifest(project.path())
        .unwrap()
        .unwrap();
    let cfg = manifest.repos.get_mut("filter-repo").unwrap();
    cfg.skills = Some(vec!["alpha".to_string()]);
    cfg.rename = Some(BTreeMap::from([(
        "alpha".to_string(),
        "my-alpha".to_string(),
    )]));
    skills_cli::config::write_manifest(project.path(), &manifest).unwrap();

    // check --offline detects manifest-vs-lock mismatch
    let check_drift = check_all(project.path(), CheckOptions { offline: true }).unwrap();
    assert!(!check_drift.ok);
    assert!(check_drift.repos[0].unlocked);

    // --frozen rejects the mismatch
    let frozen_err = install_all(
        project.path(),
        InstallAllOptions {
            frozen: true,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(
        frozen_err,
        skills_cli::error::SkillsError::FrozenLockfile { .. }
    ));

    // Non-frozen install must NOT take the stale cached fast-path; it re-stages at the locked v1 commit
    let installed = install_all(project.path(), InstallAllOptions::default()).unwrap();
    assert!(!installed.installed[0].cached);
    assert_eq!(installed.installed[0].skills, ["my-alpha"]);
    assert!(!project.path().join(".agent/filter-repo/beta").exists());
    assert!(!project.path().join(".agents/skills/beta").exists());
    let renamed_md =
        fs::read_to_string(project.path().join(".agent/filter-repo/my-alpha/SKILL.md")).unwrap();
    assert!(renamed_md.contains("name: my-alpha"));
    assert!(
        renamed_md.contains("Alpha body"),
        "filter/rename change should stay pinned to locked commit"
    );

    let check_after = check_all(project.path(), CheckOptions { offline: true }).unwrap();
    assert!(check_after.ok);
}

#[test]
fn remove_skill_handles_renames_unknown_traversal_and_last_skill() {
    let upstream = create_git_skill_repo("multi-skills", &[("alpha", "Alpha"), ("beta", "Beta")]);
    let project = TempDir::new().unwrap();

    add_repo(
        project.path(),
        &upstream.url,
        AddRepoOptions {
            git_ref: Some("main"),
            skills: Some(vec!["alpha".to_string(), "beta".to_string()]),
            rename: Some(BTreeMap::from([(
                "alpha".to_string(),
                "custom-alpha".to_string(),
            )])),
            ..Default::default()
        },
    )
    .unwrap();

    // Path traversal is rejected
    let traversal = remove_repo(
        project.path(),
        "multi-skills",
        RemoveRepoOptions {
            skills: vec!["../escape".to_string()],
            no_link: false,
        },
    )
    .unwrap_err();
    assert!(matches!(
        traversal,
        skills_cli::error::SkillsError::InvalidName { .. }
    ));

    // Unknown skill is rejected with SkillNotFound
    let unknown = remove_repo(
        project.path(),
        "multi-skills",
        RemoveRepoOptions {
            skills: vec!["nonexistent".to_string()],
            no_link: false,
        },
    )
    .unwrap_err();
    assert!(matches!(
        unknown,
        skills_cli::error::SkillsError::SkillNotFound { .. }
    ));

    // Removing renamed skill by installed name updates manifest skills + rename cleanly
    let rm_alpha = remove_repo(
        project.path(),
        "multi-skills",
        RemoveRepoOptions {
            skills: vec!["custom-alpha".to_string()],
            no_link: false,
        },
    )
    .unwrap();
    assert!(!rm_alpha.removed_repo);
    assert_eq!(rm_alpha.removed_skills, ["custom-alpha"]);
    assert!(
        !project
            .path()
            .join(".agent/multi-skills/custom-alpha")
            .exists()
    );
    assert!(!project.path().join(".agents/skills/custom-alpha").exists());
    let manifest_mid = skills_cli::config::read_manifest(project.path())
        .unwrap()
        .unwrap();
    let repo_mid = &manifest_mid.repos["multi-skills"];
    assert_eq!(repo_mid.skills.as_deref(), Some(&["beta".to_string()][..]));
    assert!(repo_mid.rename.is_none());
    assert!(
        check_all(project.path(), CheckOptions { offline: true })
            .unwrap()
            .ok
    );

    // Removing the last remaining skill removes the repo entry rather than flipping to "all skills"
    let rm_beta = remove_repo(
        project.path(),
        "multi-skills",
        RemoveRepoOptions {
            skills: vec!["beta".to_string()],
            no_link: false,
        },
    )
    .unwrap();
    assert!(rm_beta.removed_repo);
    assert!(!project.path().join(".agent/multi-skills").exists());
    assert!(
        skills_cli::config::read_manifest(project.path())
            .unwrap()
            .unwrap()
            .repos
            .is_empty()
    );
}

#[test]
fn check_surfaces_link_collision_error() {
    let repo_a = create_git_skill_repo("col-a", &[("dup", "A")]);
    let repo_b = create_git_skill_repo("col-b", &[("dup", "B")]);
    let project = TempDir::new().unwrap();

    add_repo(
        project.path(),
        &repo_a.url,
        AddRepoOptions {
            git_ref: Some("main"),
            no_link: true,
            ..Default::default()
        },
    )
    .unwrap();
    add_repo(
        project.path(),
        &repo_b.url,
        AddRepoOptions {
            git_ref: Some("main"),
            no_link: true,
            ..Default::default()
        },
    )
    .unwrap();

    let report = check_all(project.path(), CheckOptions { offline: true }).unwrap();
    assert!(!report.ok);
    let err = report
        .link_error
        .as_deref()
        .expect("collision should populate link_error");
    assert!(err.contains("collision") || err.contains("Collision"));
}

#[test]
fn frozen_install_rejects_extra_lock_repo_without_mutating_disk() {
    let repo_a = create_git_skill_repo("repo-a", &[("alpha", "A")]);
    let repo_b = create_git_skill_repo("repo-b", &[("beta", "B")]);
    let project = TempDir::new().unwrap();

    add_repo(
        project.path(),
        &repo_a.url,
        AddRepoOptions {
            git_ref: Some("main"),
            ..Default::default()
        },
    )
    .unwrap();
    add_repo(
        project.path(),
        &repo_b.url,
        AddRepoOptions {
            git_ref: Some("main"),
            ..Default::default()
        },
    )
    .unwrap();

    // Remove repo-b from skills-cli.toml only, and delete repo-a from .agent so a broken
    // ordering would clone repo-a before detecting extra repo-b in skills-cli.lock.
    let mut manifest = skills_cli::config::read_manifest(project.path())
        .unwrap()
        .unwrap();
    manifest.repos.remove("repo-b");
    skills_cli::config::write_manifest(project.path(), &manifest).unwrap();
    fs::remove_dir_all(project.path().join(".agent/repo-a")).unwrap();

    let err = install_all(
        project.path(),
        InstallAllOptions {
            frozen: true,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("repo-b"));
    assert!(
        !project.path().join(".agent/repo-a").exists(),
        "frozen install must fail before cloning or writing to disk"
    );
}

#[test]
fn readd_repo_with_changed_skills_prunes_stale_rename() {
    let upstream = create_git_skill_repo("readd-repo", &[("alpha", "A"), ("beta", "B")]);
    let project = TempDir::new().unwrap();

    let mut rename = BTreeMap::new();
    rename.insert("alpha".to_string(), "alpha-renamed".to_string());
    add_repo(
        project.path(),
        &upstream.url,
        AddRepoOptions {
            git_ref: Some("main"),
            skills: Some(vec!["alpha".to_string()]),
            rename: Some(rename),
            ..Default::default()
        },
    )
    .unwrap();

    let res = add_repo(
        project.path(),
        &upstream.url,
        AddRepoOptions {
            git_ref: Some("main"),
            skills: Some(vec!["beta".to_string()]),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(res.installed_skills, vec!["beta"]);
    let manifest = skills_cli::config::read_manifest(project.path())
        .unwrap()
        .unwrap();
    assert_eq!(manifest.repos["readd-repo"].rename, None);
}

#[test]
fn exclude_glob_and_update_dry_run_and_cli_binary_flags() {
    let upstream = create_git_skill_repo(
        "glob-repo",
        &[("prod-one", "P1"), ("draft-one", "D1"), ("draft-two", "D2")],
    );
    let project = TempDir::new().unwrap();

    let added = add_repo(
        project.path(),
        &upstream.url,
        AddRepoOptions {
            git_ref: Some("main"),
            exclude: Some(vec!["draft-*".to_string()]),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(added.installed_skills, vec!["prod-one"]);

    // UpToDate update
    let up1 = update_repos(project.path(), UpdateOptions::default()).unwrap();
    assert_eq!(up1.outcomes[0].status, UpdateStatus::UpToDate);

    // Advance upstream and test dry-run with --force resolves new_commit
    write_skill(&upstream.dir, "prod-one", "P1 v2");
    git(&upstream.dir, &["add", "."]);
    git(&upstream.dir, &["commit", "-m", "v2"]);
    let head_v2 = git(&upstream.dir, &["rev-parse", "HEAD"]);

    let dry = update_repos(
        project.path(),
        UpdateOptions {
            force: true,
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(dry.outcomes[0].status, UpdateStatus::WouldUpdate);
    assert_eq!(
        dry.outcomes[0].new_commit.as_deref(),
        Some(head_v2.as_str())
    );

    // Binary-level: `skills list --quiet` produces no stdout; `--cd` missing fails with exit 1
    let quiet_list = harness::command!(
        "skills-cli",
        "--cd",
        project.path().to_str().unwrap(),
        "--quiet",
        "list"
    )
    .assert_success();
    assert!(quiet_list.stdout_text().trim().is_empty());

    let bad_cd = harness::command!("skills-cli", "--cd", "/nonexistent/path/for/skills", "list");
    assert_eq!(bad_cd.status.code(), Some(1));
    assert!(bad_cd.stderr_text().contains("--cd"));
}

#[cfg(unix)]
#[test]
fn store_and_link_operations_reject_symlink_redirection() {
    use std::os::unix::fs::symlink;

    let upstream = create_git_skill_repo(
        "acme-skills",
        &[
            ("alpha", "Alpha instructions"),
            ("beta", "Beta instructions"),
        ],
    );

    // 1. Store dir itself is a symlink to outside tempdir -> add_repo refuses, outside untouched.
    {
        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let sentinel = outside.path().join("keep.txt");
        fs::write(&sentinel, "do-not-touch").unwrap();
        symlink(outside.path(), project.path().join(".agent")).unwrap();

        let err = add_repo(
            project.path(),
            &upstream.url,
            AddRepoOptions {
                git_ref: Some("main"),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            matches!(err, skills_cli::error::SkillsError::UnsafeSymlink { .. }),
            "expected UnsafeSymlink, got {err:?}"
        );
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "do-not-touch");
        assert!(!outside.path().join("acme-skills").exists());
    }

    // 2. Repo dir inside store is a symlink to outside -> add_repo and remove_repo refuse, outside untouched.
    {
        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let sentinel = outside.path().join("alpha");
        fs::create_dir_all(&sentinel).unwrap();
        fs::write(sentinel.join("secret.txt"), "precious").unwrap();
        fs::create_dir_all(project.path().join(".agent")).unwrap();
        symlink(outside.path(), project.path().join(".agent/acme-skills")).unwrap();

        let err = add_repo(
            project.path(),
            &upstream.url,
            AddRepoOptions {
                git_ref: Some("main"),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            matches!(err, skills_cli::error::SkillsError::UnsafeSymlink { .. }),
            "expected UnsafeSymlink, got {err:?}"
        );
        assert_eq!(
            fs::read_to_string(sentinel.join("secret.txt")).unwrap(),
            "precious"
        );
    }

    // 3. Remove repo / selected skill refuses when repo store dir was replaced by a symlink.
    {
        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let victim_skill = outside.path().join("alpha");
        fs::create_dir_all(&victim_skill).unwrap();
        fs::write(victim_skill.join("keep.txt"), "victim").unwrap();

        add_repo(
            project.path(),
            &upstream.url,
            AddRepoOptions {
                git_ref: Some("main"),
                ..Default::default()
            },
        )
        .unwrap();

        let repo_store = project.path().join(".agent/acme-skills");
        fs::remove_dir_all(&repo_store).unwrap();
        symlink(outside.path(), &repo_store).unwrap();

        let err_selected = remove_repo(
            project.path(),
            "acme-skills",
            RemoveRepoOptions {
                skills: vec!["alpha".to_string()],
                no_link: true,
            },
        )
        .unwrap_err();
        assert!(matches!(
            err_selected,
            skills_cli::error::SkillsError::UnsafeSymlink { .. }
        ));
        assert_eq!(
            fs::read_to_string(victim_skill.join("keep.txt")).unwrap(),
            "victim"
        );

        let err_full = remove_repo(
            project.path(),
            "acme-skills",
            RemoveRepoOptions {
                skills: Vec::new(),
                no_link: true,
            },
        )
        .unwrap_err();
        assert!(matches!(
            err_full,
            skills_cli::error::SkillsError::UnsafeSymlink { .. }
        ));
        assert_eq!(
            fs::read_to_string(victim_skill.join("keep.txt")).unwrap(),
            "victim"
        );
    }

    // 4. `.agents` ancestor is a symlink -> link_project refuses, outside untouched.
    {
        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        add_repo(
            project.path(),
            &upstream.url,
            AddRepoOptions {
                git_ref: Some("main"),
                no_link: true,
                ..Default::default()
            },
        )
        .unwrap();
        symlink(outside.path(), project.path().join(".agents")).unwrap();

        let err = link_project(project.path(), LinkProjectOptions::default()).unwrap_err();
        assert!(
            matches!(err, skills_cli::error::SkillsError::UnsafeSymlink { .. }),
            "expected UnsafeSymlink, got {err:?}"
        );
        assert!(!outside.path().join("skills").exists());
    }

    // 5. Indirect alias traversing a store symlink to outside is preserved (unmanaged) and
    //    blocks replacement on collision; dangling external alias is untouched.
    {
        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_skill = outside.path().join("my-alpha");
        fs::create_dir_all(&outside_skill).unwrap();

        add_repo(
            project.path(),
            &upstream.url,
            AddRepoOptions {
                git_ref: Some("main"),
                no_link: true,
                ..Default::default()
            },
        )
        .unwrap();

        // Plant a symlink inside .agent pointing outside, and an alias in .agents/skills
        // whose lexical path looks inside .agent but whose real destination is outside.
        symlink(outside.path(), project.path().join(".agent/external-mount")).unwrap();
        let link_dir = project.path().join(".agents/skills");
        fs::create_dir_all(&link_dir).unwrap();
        let colliding_alias = link_dir.join("alpha");
        symlink("../../.agent/external-mount/my-alpha", &colliding_alias).unwrap();
        let dangling_ext = link_dir.join("dangling-external");
        symlink(outside.path().join("missing-ext"), &dangling_ext).unwrap();

        let err = link_project(project.path(), LinkProjectOptions::default()).unwrap_err();
        assert!(
            matches!(
                err,
                skills_cli::error::SkillsError::UnmanagedSymlinkCollision { .. }
            ),
            "expected UnmanagedSymlinkCollision, got {err:?}"
        );
        // Both external symlinks must remain untouched.
        assert_eq!(
            fs::read_link(&colliding_alias).unwrap(),
            Path::new("../../.agent/external-mount/my-alpha")
        );
        assert_eq!(
            fs::read_link(&dangling_ext).unwrap(),
            outside.path().join("missing-ext")
        );
    }
}

#[test]
fn frozen_install_rejects_empty_hashes_and_never_discovers_unrecorded_skills() {
    let upstream = create_git_skill_repo("acme-skills", &[("alpha", "Alpha v1")]);
    let project = TempDir::new().unwrap();

    add_repo(
        project.path(),
        &upstream.url,
        AddRepoOptions {
            git_ref: Some("main"),
            ..Default::default()
        },
    )
    .unwrap();

    // Tamper cached skill on disk AND clear computedHash in skills-cli.lock.
    fs::write(
        project.path().join(".agent/acme-skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: tampered\n---\n\nPwned\n",
    )
    .unwrap();
    let lock_path = project.path().join("skills-cli.lock");
    let mut lock = skills_cli::config::read_lock(project.path())
        .unwrap()
        .unwrap();
    lock.repos
        .get_mut("acme-skills")
        .unwrap()
        .skills
        .get_mut("alpha")
        .unwrap()
        .computed_hash = String::new();
    skills_cli::config::write_lock(project.path(), &lock).unwrap();

    // --frozen must reject the empty hash BEFORE trusting the cache.
    let err = install_all(
        project.path(),
        InstallAllOptions {
            frozen: true,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        matches!(err, skills_cli::error::SkillsError::FrozenLockfile { .. }),
        "expected FrozenLockfile for empty hash, got {err:?}"
    );

    // Also reject a malformed (non-64-hex) hash.
    lock.repos
        .get_mut("acme-skills")
        .unwrap()
        .skills
        .get_mut("alpha")
        .unwrap()
        .computed_hash = "not-a-valid-sha256".to_string();
    skills_cli::config::write_lock(project.path(), &lock).unwrap();
    let err2 = install_all(
        project.path(),
        InstallAllOptions {
            frozen: true,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(
        err2,
        skills_cli::error::SkillsError::FrozenLockfile { .. }
    ));

    // Empty locked skill map in --frozen mode must not accept cached skills or
    // fall back to filesystem discovery when linking.
    lock.repos.get_mut("acme-skills").unwrap().skills.clear();
    skills_cli::config::write_lock(project.path(), &lock).unwrap();
    let err3 = install_all(
        project.path(),
        InstallAllOptions {
            frozen: true,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        matches!(err3, skills_cli::error::SkillsError::FrozenLockfile { .. }),
        "expected FrozenLockfile for empty skill map, got {err3:?}"
    );
    assert!(lock_path.exists());
}
