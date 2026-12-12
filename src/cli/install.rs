use std::process::ExitCode;

use usage_rs::{Args, RunWith};

use crate::cli::RunContext;
use crate::error::Result;
use crate::operations::{InstallAllOptions, install_all};
use crate::types::LinkActionKind;

/// Install all repositories declared in skills-cli.toml.
#[derive(Debug, Args)]
#[usage(effect = "write")]
pub struct Install {
    /// Fail if skills-cli.lock is missing, out of sync, or hashes do not match; never writes skills-cli.lock
    #[usage(long)]
    pub frozen: bool,

    /// Re-fetch and reinstall repositories even if on-disk hashes match skills-cli.lock
    #[usage(short = 'f', long)]
    pub force: bool,

    /// Do not update symlinks in .agents/skills after installing
    #[usage(long = "no-link")]
    pub no_link: bool,
}

impl RunWith<&RunContext> for Install {
    type Output = Result<ExitCode>;

    fn run_with(self, ctx: &RunContext) -> Self::Output {
        let res = install_all(
            &ctx.cwd,
            InstallAllOptions {
                frozen: self.frozen,
                force: self.force,
                no_link: self.no_link,
            },
        )?;
        if !ctx.quiet {
            if res.installed.is_empty() && res.removed_repos.is_empty() {
                println!("No repositories configured in skills-cli.toml.");
            }
            for item in &res.installed {
                let tag = if item.cached { "cached" } else { "installed" };
                println!("[{tag}] {}: {}", item.repo, item.skills.join(", "));
            }
            for r in &res.removed_repos {
                println!("[removed] {r}");
            }
            if let Some(link_res) = res.link_result {
                for a in link_res
                    .actions
                    .iter()
                    .filter(|a| a.action != LinkActionKind::Unchanged)
                {
                    println!(
                        "  link [{}] {} -> {}",
                        a.action, a.link_name, a.relative_target
                    );
                }
            }
        }
        Ok(ExitCode::SUCCESS)
    }
}
