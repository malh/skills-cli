use std::path::PathBuf;
use std::process::ExitCode;

use usage_rs::{Cli as DeriveCli, RunWith, Subcommands};

use crate::error::Result;
use crate::types::InstallScope;

pub mod add;
pub mod check;
#[cfg(test)]
mod command_effects;
pub mod completion;
pub mod init;
pub mod install;
pub mod link;
pub mod list;
pub mod mise;
pub mod remove;
pub mod search;
pub mod tui;
pub mod update;
pub mod usage;

/// Shared execution context passed to every subcommand via `RunWith<&RunContext>`.
#[derive(Debug, Clone)]
pub struct RunContext {
    pub cwd: PathBuf,
    pub project_dir: PathBuf,
    pub scope: InstallScope,
    pub quiet: bool,
    pub no_color: bool,
}

/// Declarative agent skill installer integrated with mise.
///
/// Stores Agent Skills (SKILL.md packages) in `.agent/<reponame>/<skill>` and links
/// them with portable relative symlinks into `.agents/skills`.
#[derive(Debug, DeriveCli)]
#[usage(
    name = "skills-cli",
    bin = "skills-cli",
    version = env!("CARGO_PKG_VERSION"),
    about = env!("CARGO_PKG_DESCRIPTION"),
    unknown_flags = "error",
    completion,
    exit_code(0, "Command succeeded"),
    exit_code(1, "Operation failed or skills are out of sync"),
    exit_code(2, "Invalid command-line arguments"),
    example("skills-cli init --mise", header = "Initialize skills-cli.toml and mise.toml integration"),
    example("skills-cli add ast-grep/agent-skill", header = "Add a skill repository to the current project"),
    example("skills-cli -g add ast-grep/agent-skill", header = "Install a skill repository globally into ~/.agents"),
    example("skills-cli search rust", header = "Discover Agent Skills from skills.sh and GitHub"),
    example("skills-cli install --frozen", header = "Install locked skills in CI"),
    example("skills-cli check --json", header = "Verify integrity, links, and upstream updates"),
)]
pub struct Cli {
    /// Run as if started in <DIR>
    #[usage(short = 'C', long = "cd", global, value_name = "DIR", value_hint = ValueHint::DirPath, overrides("--global"))]
    pub cd: Option<PathBuf>,

    /// Operate on the global user skills workspace (~/.agents or $SKILLS_GLOBAL_DIR)
    #[usage(short = 'g', long = "global", global, overrides("--cd"))]
    pub global: bool,

    /// Enable verbose (debug) output; pass twice for trace output
    #[usage(short, long, global, count, overrides("--quiet"))]
    pub verbose: u8,

    /// Minimize non-error output
    #[usage(short = 'q', long, global, overrides("--verbose"))]
    pub quiet: bool,

    /// Disable colored output
    #[usage(long = "no-color", global)]
    pub no_color: bool,

    /// Subcommand to run (launches interactive TUI when invoked in a terminal)
    #[usage(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Subcommands)]
#[usage(run_with)]
pub enum Commands {
    /// Initialize skills-cli.toml and optional mise.toml integration
    Init(init::Init),

    /// Add a skill repository and install its skills into .agent/<reponame>/<skill>
    Add(add::Add),

    /// Install all repositories declared in skills-cli.toml (pinned to skills-cli.lock)
    #[usage(alias = "i")]
    Install(install::Install),

    /// Check skill integrity, symlinks, and upstream updates (CI-ready)
    Check(check::Check),

    /// Update skills from upstream repositories and refresh links
    #[usage(alias = "up")]
    Update(update::Update),

    /// Sync relative symlinks from .agent/<reponame>/<skill> into .agents/skills
    #[usage(alias = "sync")]
    Link(link::Link),

    /// Remove a repository (or selected skills) and prune its symlinks
    #[usage(alias = "rm")]
    Remove(remove::Remove),

    /// List installed repositories, skills, commit pins, and link status
    #[usage(alias = "ls")]
    List(list::List),

    /// Search online registries (skills.sh and GitHub) for Agent Skills
    #[usage(alias = "find")]
    Search(search::Search),

    /// Manage mise.toml integration for skills
    Mise(mise::Mise),

    /// Open the interactive Ratatui terminal dashboard
    Tui(tui::Tui),

    /// Generate or install shell completion scripts
    Completion(completion::Completion),

    /// Emit the Usage KDL specification for this CLI
    #[usage(hide)]
    Usage(usage::Usage),
}

pub(crate) fn short_sha(sha: Option<&str>) -> &str {
    match sha {
        Some(s) if s.len() >= 7 => &s[..7],
        Some(s) => s,
        None => "-",
    }
}

pub fn dispatch(command: Commands, ctx: &RunContext) -> Result<ExitCode> {
    command.run_with(ctx)
}
