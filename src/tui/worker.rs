use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};

use log::error;
use miette::{Diagnostic, GraphicalReportHandler, GraphicalTheme};

use crate::config::read_manifest;
use crate::error::SkillsError;
use crate::mise::MiseIntegrationMode;
use crate::operations::{
    AddRepoOptions, CheckOptions, EditRepoOptions, InitOptions, InstallAllOptions,
    LinkProjectOptions, RemoveRepoOptions, UpdateOptions, UpdateStatus, add_repo, check_all,
    edit_repo, init_project, install_all, link_project, remove_repo, update_repos,
};
use crate::search::{
    SearchOptions, fetch_leaderboard_in_scopes, fetch_skill_preview, search_skills_in_scopes,
};
use crate::types::{
    BrowseFeed, CheckReport, DEFAULT_LINK_DIR, DEFAULT_STORE_DIR, InstallScope, LinkActionKind,
    RepoConfig, SearchReport, SearchSource, SkillPreview,
};

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceSnapshot {
    pub(crate) store_dir: String,
    pub(crate) link_dir: String,
    pub(crate) has_manifest: bool,
    pub(crate) manifest_repos: BTreeMap<String, RepoConfig>,
    pub(crate) report: CheckReport,
}

impl Default for WorkspaceSnapshot {
    fn default() -> Self {
        Self {
            store_dir: DEFAULT_STORE_DIR.to_string(),
            link_dir: DEFAULT_LINK_DIR.to_string(),
            has_manifest: false,
            manifest_repos: BTreeMap::new(),
            report: CheckReport {
                ok: true,
                repos: Vec::new(),
                stale_links: Vec::new(),
                link_error: None,
            },
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ErrorRecord {
    pub(crate) title: String,
    pub(crate) summary: String,
    pub(crate) detail: String,
    pub(crate) code: Option<String>,
    pub(crate) help: Option<String>,
}

impl ErrorRecord {
    pub(crate) fn from_skills_error(title: impl Into<String>, err: &SkillsError) -> Self {
        let title = title.into();
        let summary = err.to_string();
        let code = err.code().map(|c| c.to_string());
        let help = err.help().map(|h| h.to_string());

        let mut detail = String::new();
        let handler =
            GraphicalReportHandler::new_themed(GraphicalTheme::unicode_nocolor()).with_width(100);
        if handler.render_report(&mut detail, err).is_err() || detail.trim().is_empty() {
            detail.clone_from(&summary);
            if let Some(help_text) = &help {
                detail.push_str("\n\nhelp: ");
                detail.push_str(help_text);
            }
        }

        Self {
            title,
            summary,
            detail: detail.trim_end().to_string(),
            code,
            help,
        }
    }

    pub(crate) fn custom(
        title: impl Into<String>,
        summary: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            title: title.into(),
            summary: summary.into(),
            detail: detail.into(),
            code: None,
            help: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InitJob {
    pub(crate) store_dir: Option<String>,
    pub(crate) link_dir: Option<String>,
    pub(crate) mise: bool,
    pub(crate) mise_mode: MiseIntegrationMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AddRepoJob {
    pub(crate) source: String,
    pub(crate) name: Option<String>,
    pub(crate) git_ref: Option<String>,
    pub(crate) skills: Option<Vec<String>>,
    pub(crate) exclude: Option<Vec<String>>,
    pub(crate) rename: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditRepoJob {
    pub(crate) original_name: String,
    pub(crate) new_name: Option<String>,
    pub(crate) source: String,
    pub(crate) git_ref: Option<String>,
    pub(crate) skills: Option<Vec<String>>,
    pub(crate) exclude: Option<Vec<String>>,
    pub(crate) rename: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModalFailureTarget {
    None,
    RepoForm,
    InitForm,
    Discover,
}

#[derive(Debug, Clone)]
pub(crate) enum WorkerRequest {
    Refresh {
        cwd: PathBuf,
        offline: bool,
    },
    Init {
        cwd: PathBuf,
        job: InitJob,
        offline_after: bool,
    },
    Install {
        cwd: PathBuf,
        offline_after: bool,
    },
    Update {
        cwd: PathBuf,
        repos: Vec<String>,
        force: bool,
        offline_after: bool,
    },
    UpdateAll {
        cwd: PathBuf,
        force: bool,
        offline_after: bool,
    },
    Link {
        cwd: PathBuf,
        offline_after: bool,
    },
    Add {
        cwd: PathBuf,
        refresh_cwd: PathBuf,
        scope: InstallScope,
        job: AddRepoJob,
        offline_after: bool,
        failure_target: ModalFailureTarget,
    },
    Edit {
        cwd: PathBuf,
        job: EditRepoJob,
        offline_after: bool,
    },
    Remove {
        cwd: PathBuf,
        repo: String,
        skill: Option<String>,
        offline_after: bool,
    },
    SearchRegistry {
        request_id: u64,
        project_dir: PathBuf,
        global_dir: PathBuf,
        query: String,
        source: SearchSource,
        limit: usize,
        offline: bool,
    },
    FetchLeaderboard {
        request_id: u64,
        project_dir: PathBuf,
        global_dir: PathBuf,
        feed: BrowseFeed,
        source: SearchSource,
        limit: usize,
        offline: bool,
    },
    FetchSkillPreview {
        request_id: u64,
        source: String,
        skill: Option<String>,
        offline: bool,
    },
}

#[derive(Debug, Clone)]
pub(crate) enum WorkerOutcome {
    Refreshed {
        offline: bool,
        result: Result<WorkspaceSnapshot, ErrorRecord>,
    },
    Initialized {
        summary: String,
        snapshot: WorkspaceSnapshot,
    },
    Installed {
        summary: String,
        snapshot: WorkspaceSnapshot,
    },
    Updated {
        summary: String,
        snapshot: WorkspaceSnapshot,
    },
    Linked {
        summary: String,
        snapshot: WorkspaceSnapshot,
    },
    Added {
        repo_name: String,
        skill_count: usize,
        scope: InstallScope,
        snapshot: WorkspaceSnapshot,
    },
    Edited {
        repo_name: String,
        skill_count: usize,
        snapshot: WorkspaceSnapshot,
    },
    Removed {
        summary: String,
        snapshot: WorkspaceSnapshot,
    },
    SearchCompleted {
        request_id: u64,
        query: String,
        source: SearchSource,
        result: Result<SearchReport, ErrorRecord>,
    },
    LeaderboardLoaded {
        request_id: u64,
        feed: BrowseFeed,
        source: SearchSource,
        result: Result<SearchReport, ErrorRecord>,
    },
    PreviewFetched {
        request_id: u64,
        source: String,
        skill: Option<String>,
        result: Result<SkillPreview, String>,
    },
    ActionFailed {
        modal_target: ModalFailureTarget,
        error: ErrorRecord,
        snapshot: Option<WorkspaceSnapshot>,
    },
}

#[derive(Debug, Clone)]
pub(crate) enum WorkerEvent {
    Progress { message: String },
    Finished(Box<WorkerOutcome>),
}

pub(crate) fn collect_snapshot(
    cwd: &Path,
    offline: bool,
) -> Result<WorkspaceSnapshot, ErrorRecord> {
    collect_snapshot_for_scope(cwd, InstallScope::Project, offline)
}

pub(crate) fn collect_snapshot_for_scope(
    cwd: &Path,
    scope: InstallScope,
    offline: bool,
) -> Result<WorkspaceSnapshot, ErrorRecord> {
    match read_manifest(cwd) {
        Ok(Some(manifest)) => {
            let store_dir = manifest.store_dir.clone();
            let link_dir = manifest.link_dir.clone();
            let manifest_repos = manifest.repos.clone();
            match check_all(cwd, CheckOptions { offline }) {
                Ok(report) => Ok(WorkspaceSnapshot {
                    store_dir,
                    link_dir,
                    has_manifest: true,
                    manifest_repos,
                    report,
                }),
                Err(err) => Err(ErrorRecord::from_skills_error("Check failed", &err)),
            }
        }
        Ok(None) => Ok(WorkspaceSnapshot {
            store_dir: scope.default_store_dir().to_string(),
            link_dir: scope.default_link_dir().to_string(),
            ..WorkspaceSnapshot::default()
        }),
        Err(err) => Err(ErrorRecord::from_skills_error("Manifest error", &err)),
    }
}

/// Manages the background worker thread and guarantees clean channel close + thread join on drop.
pub(crate) struct WorkerHandle {
    tx: Option<Sender<WorkerRequest>>,
    rx: Receiver<WorkerEvent>,
    join: Option<JoinHandle<()>>,
}

impl WorkerHandle {
    pub(crate) fn send(&self, req: WorkerRequest) -> bool {
        self.tx.as_ref().is_some_and(|tx| tx.send(req).is_ok())
    }

    pub(crate) fn try_recv(&self) -> Result<WorkerEvent, TryRecvError> {
        self.rx.try_recv()
    }

    #[cfg(test)]
    pub(crate) fn recv_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<WorkerEvent, std::sync::mpsc::RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        // Closing `tx` signals the worker loop to exit cleanly after finishing any active job.
        self.tx.take();
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

pub(crate) fn spawn_worker() -> WorkerHandle {
    let (req_tx, req_rx) = mpsc::channel::<WorkerRequest>();
    let (evt_tx, evt_rx) = mpsc::channel::<WorkerEvent>();

    match thread::Builder::new()
        .name("skills-tui-worker".to_string())
        .spawn(move || {
            while let Ok(req) = req_rx.recv() {
                let outcome = execute_request(req, &evt_tx);
                if evt_tx
                    .send(WorkerEvent::Finished(Box::new(outcome)))
                    .is_err()
                {
                    break;
                }
            }
        }) {
        Ok(join) => WorkerHandle {
            tx: Some(req_tx),
            rx: evt_rx,
            join: Some(join),
        },
        Err(err) => {
            error!("failed to spawn skills TUI worker thread: {err}");
            WorkerHandle {
                tx: None,
                rx: evt_rx,
                join: None,
            }
        }
    }
}

fn send_progress(tx: &Sender<WorkerEvent>, msg: impl Into<String>) {
    let _ = tx.send(WorkerEvent::Progress {
        message: msg.into(),
    });
}

fn short_sha(sha: Option<&str>) -> &str {
    match sha {
        Some(s) => &s[..s.len().min(7)],
        None => "-",
    }
}

fn finish_with_snapshot(
    cwd: &Path,
    offline_after: bool,
    modal_target: ModalFailureTarget,
    build: impl FnOnce(WorkspaceSnapshot) -> WorkerOutcome,
) -> WorkerOutcome {
    match collect_snapshot(cwd, offline_after) {
        Ok(snapshot) => build(snapshot),
        Err(error) => WorkerOutcome::ActionFailed {
            modal_target,
            error,
            snapshot: None,
        },
    }
}

fn execute_request(req: WorkerRequest, tx: &Sender<WorkerEvent>) -> WorkerOutcome {
    match req {
        WorkerRequest::Refresh { cwd, offline } => {
            let label = if offline {
                "Refreshing local workspace status..."
            } else {
                "Checking upstream commits (git ls-remote)..."
            };
            send_progress(tx, label);
            let result = collect_snapshot(&cwd, offline);
            WorkerOutcome::Refreshed { offline, result }
        }
        WorkerRequest::Init {
            cwd,
            job,
            offline_after,
        } => {
            let label = if job.mise {
                "Initializing skills-cli.toml and mise.toml..."
            } else {
                "Initializing skills-cli.toml..."
            };
            send_progress(tx, label);
            let opts = InitOptions {
                store_dir: job.store_dir.as_deref(),
                link_dir: job.link_dir.as_deref(),
                mise: job.mise,
                mise_mode: job.mise_mode,
                mise_command: None,
            };
            match init_project(&cwd, opts) {
                Ok(res) => {
                    let manifest_note = if res.manifest_created {
                        "Created skills-cli.toml"
                    } else {
                        "Updated skills-cli.toml"
                    };
                    let summary = match res.mise_result {
                        Some(mise_res) => {
                            format!("{manifest_note} (mise.toml {})", mise_res.status)
                        }
                        None => manifest_note.to_string(),
                    };
                    finish_with_snapshot(
                        &cwd,
                        offline_after,
                        ModalFailureTarget::InitForm,
                        |snapshot| WorkerOutcome::Initialized { summary, snapshot },
                    )
                }
                Err(err) => WorkerOutcome::ActionFailed {
                    modal_target: ModalFailureTarget::InitForm,
                    error: ErrorRecord::from_skills_error("Init failed", &err),
                    snapshot: collect_snapshot(&cwd, true).ok(),
                },
            }
        }
        WorkerRequest::Install { cwd, offline_after } => {
            send_progress(tx, "Installing locked skills from skills-cli.toml...");
            match install_all(&cwd, InstallAllOptions::default()) {
                Ok(res) => {
                    let total_skills: usize = res.installed.iter().map(|i| i.skills.len()).sum();
                    send_progress(tx, "Verifying installed skills...");
                    finish_with_snapshot(
                        &cwd,
                        offline_after,
                        ModalFailureTarget::None,
                        |snapshot| WorkerOutcome::Installed {
                            summary: format!(
                                "Installed {} repo(s), {} skill(s)",
                                res.installed.len(),
                                total_skills
                            ),
                            snapshot,
                        },
                    )
                }
                Err(err) => WorkerOutcome::ActionFailed {
                    modal_target: ModalFailureTarget::None,
                    error: ErrorRecord::from_skills_error("Install failed", &err),
                    snapshot: collect_snapshot(&cwd, true).ok(),
                },
            }
        }
        WorkerRequest::Update {
            cwd,
            repos,
            force,
            offline_after,
        } => {
            let label = repos.first().cloned().unwrap_or_else(|| "repo".to_string());
            let prefix = if force { "Force-updating" } else { "Updating" };
            send_progress(tx, format!("{prefix} {label}..."));
            match update_repos(
                &cwd,
                UpdateOptions {
                    repos,
                    force,
                    ..Default::default()
                },
            ) {
                Ok(res) => {
                    let summary = match res.outcomes.first() {
                        Some(o) if o.status == UpdateStatus::Updated => format!(
                            "Updated {} ({} -> {})",
                            o.repo,
                            short_sha(o.previous_commit.as_deref()),
                            short_sha(o.new_commit.as_deref()),
                        ),
                        Some(o) => format!("Update {}: {}", o.repo, o.status),
                        None => format!("Update {label}: done"),
                    };
                    send_progress(tx, "Refreshing status...");
                    finish_with_snapshot(
                        &cwd,
                        offline_after,
                        ModalFailureTarget::None,
                        |snapshot| WorkerOutcome::Updated { summary, snapshot },
                    )
                }
                Err(err) => WorkerOutcome::ActionFailed {
                    modal_target: ModalFailureTarget::None,
                    error: ErrorRecord::from_skills_error("Update failed", &err),
                    snapshot: collect_snapshot(&cwd, true).ok(),
                },
            }
        }
        WorkerRequest::UpdateAll {
            cwd,
            force,
            offline_after,
        } => {
            send_progress(tx, "Updating all configured repositories...");
            match update_repos(
                &cwd,
                UpdateOptions {
                    repos: Vec::new(),
                    force,
                    ..Default::default()
                },
            ) {
                Ok(res) => {
                    let total = res.outcomes.len();
                    let updated = res
                        .outcomes
                        .iter()
                        .filter(|o| o.status == UpdateStatus::Updated)
                        .count();
                    let up_to_date = res
                        .outcomes
                        .iter()
                        .filter(|o| o.status == UpdateStatus::UpToDate)
                        .count();
                    let summary = if total == 0 {
                        "No repositories configured to update".to_string()
                    } else {
                        format!("Updated {updated}/{total} repo(s) ({up_to_date} up-to-date)")
                    };
                    send_progress(tx, "Refreshing status...");
                    finish_with_snapshot(
                        &cwd,
                        offline_after,
                        ModalFailureTarget::None,
                        |snapshot| WorkerOutcome::Updated { summary, snapshot },
                    )
                }
                Err(err) => WorkerOutcome::ActionFailed {
                    modal_target: ModalFailureTarget::None,
                    error: ErrorRecord::from_skills_error("Update all failed", &err),
                    snapshot: collect_snapshot(&cwd, true).ok(),
                },
            }
        }
        WorkerRequest::Link { cwd, offline_after } => {
            send_progress(tx, "Syncing symlinks in link_dir...");
            match link_project(&cwd, LinkProjectOptions::default()) {
                Ok(res) => {
                    let changed = res
                        .actions
                        .iter()
                        .filter(|a| a.action != LinkActionKind::Unchanged)
                        .count();
                    finish_with_snapshot(
                        &cwd,
                        offline_after,
                        ModalFailureTarget::None,
                        |snapshot| WorkerOutcome::Linked {
                            summary: format!(
                                "Links synced ({changed} changed, {} total)",
                                res.actions.len()
                            ),
                            snapshot,
                        },
                    )
                }
                Err(err) => WorkerOutcome::ActionFailed {
                    modal_target: ModalFailureTarget::None,
                    error: ErrorRecord::from_skills_error("Link sync failed", &err),
                    snapshot: collect_snapshot(&cwd, true).ok(),
                },
            }
        }
        WorkerRequest::Add {
            cwd,
            refresh_cwd,
            scope,
            job,
            offline_after,
            failure_target,
        } => {
            send_progress(tx, format!("Adding {} ({})...", job.source, scope.label()));
            let opts = AddRepoOptions {
                name: job.name.as_deref(),
                git_ref: job.git_ref.as_deref(),
                skills: job.skills,
                exclude: job.exclude,
                rename: job.rename,
                no_link: false,
                default_store_dir: Some(scope.default_store_dir()),
                default_link_dir: Some(scope.default_link_dir()),
            };
            match add_repo(&cwd, &job.source, opts) {
                Ok(res) => {
                    send_progress(tx, format!("Indexing {}...", res.repo_name));
                    let repo_name = res.repo_name;
                    let skill_count = res.installed_skills.len();
                    finish_with_snapshot(&refresh_cwd, offline_after, failure_target, |snapshot| {
                        WorkerOutcome::Added {
                            repo_name,
                            skill_count,
                            scope,
                            snapshot,
                        }
                    })
                }
                Err(err) => WorkerOutcome::ActionFailed {
                    modal_target: failure_target,
                    error: ErrorRecord::from_skills_error("Add repository failed", &err),
                    snapshot: collect_snapshot(&refresh_cwd, true).ok(),
                },
            }
        }
        WorkerRequest::Edit {
            cwd,
            job,
            offline_after,
        } => {
            send_progress(tx, format!("Updating {}...", job.original_name));
            let opts = EditRepoOptions {
                original_name: &job.original_name,
                new_name: job.new_name.as_deref(),
                source: &job.source,
                git_ref: job.git_ref.as_deref(),
                skills: job.skills,
                exclude: job.exclude,
                rename: job.rename,
            };
            match edit_repo(&cwd, opts) {
                Ok(res) => {
                    send_progress(tx, format!("Indexing {}...", res.repo_name));
                    let repo_name = res.repo_name;
                    let skill_count = res.installed_skills.len();
                    finish_with_snapshot(
                        &cwd,
                        offline_after,
                        ModalFailureTarget::RepoForm,
                        |snapshot| WorkerOutcome::Edited {
                            repo_name,
                            skill_count,
                            snapshot,
                        },
                    )
                }
                Err(err) => WorkerOutcome::ActionFailed {
                    modal_target: ModalFailureTarget::RepoForm,
                    error: ErrorRecord::from_skills_error("Edit repository failed", &err),
                    snapshot: collect_snapshot(&cwd, true).ok(),
                },
            }
        }
        WorkerRequest::Remove {
            cwd,
            repo,
            skill,
            offline_after,
        } => {
            let target = match &skill {
                Some(s) => format!("{repo}/{s}"),
                None => repo.clone(),
            };
            send_progress(tx, format!("Removing {target}..."));
            let opts = RemoveRepoOptions {
                skills: skill.clone().into_iter().collect(),
                no_link: false,
            };
            match remove_repo(&cwd, &repo, opts) {
                Ok(_) => {
                    let summary = match skill {
                        Some(s) => format!("Removed skill {repo}/{s}"),
                        None => format!("Removed repository {repo}"),
                    };
                    finish_with_snapshot(
                        &cwd,
                        offline_after,
                        ModalFailureTarget::None,
                        |snapshot| WorkerOutcome::Removed { summary, snapshot },
                    )
                }
                Err(err) => WorkerOutcome::ActionFailed {
                    modal_target: ModalFailureTarget::None,
                    error: ErrorRecord::from_skills_error("Remove failed", &err),
                    snapshot: collect_snapshot(&cwd, true).ok(),
                },
            }
        }
        WorkerRequest::SearchRegistry {
            request_id,
            project_dir,
            global_dir,
            query,
            source,
            limit,
            offline,
        } => {
            let result = search_skills_in_scopes(
                &project_dir,
                Some(&global_dir),
                &query,
                SearchOptions {
                    source,
                    limit,
                    offline,
                },
            )
            .map_err(|err| ErrorRecord::from_skills_error("Registry search failed", &err));
            WorkerOutcome::SearchCompleted {
                request_id,
                query,
                source,
                result,
            }
        }
        WorkerRequest::FetchLeaderboard {
            request_id,
            project_dir,
            global_dir,
            feed,
            source,
            limit,
            offline,
        } => {
            let result = fetch_leaderboard_in_scopes(
                &project_dir,
                Some(&global_dir),
                feed,
                source,
                limit,
                offline,
            )
            .map_err(|err| ErrorRecord::from_skills_error("Leaderboard fetch failed", &err));
            WorkerOutcome::LeaderboardLoaded {
                request_id,
                feed,
                source,
                result,
            }
        }
        WorkerRequest::FetchSkillPreview {
            request_id,
            source,
            skill,
            offline,
        } => {
            let result = if offline {
                Err("Offline mode — SKILL.md preview unavailable".to_string())
            } else {
                fetch_skill_preview(&source, skill.as_deref()).map_err(|e| e.to_string())
            };
            WorkerOutcome::PreviewFetched {
                request_id,
                source,
                skill,
                result,
            }
        }
    }
}
