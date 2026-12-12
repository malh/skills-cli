use std::process::ExitCode;

use usage_rs::{Args, RunWith};

use crate::cli::{RunContext, short_sha};
use crate::error::Result;
use crate::operations::{UpdateOptions, update_repos};
use crate::types::LinkActionKind;
/// Update repositories from upstream and refresh skills-cli.lock and symlinks.
#[derive(Debug, Args)]
#[usage(effect = "write")]
pub struct Update {
    /// Specific repository names to update (defaults to all declared repositories)
    #[usage(value_name = "REPONAME")]
    pub repos: Vec<String>,

    /// Overwrite locally modified skills and re-fetch even when commit matches
    #[usage(short = 'f', long)]
    pub force: bool,

    /// Preview which repositories would update without modifying disk or skills-cli.lock
    #[usage(short = 'n', long = "dry-run")]
    pub dry_run: bool,

    /// Do not update symlinks in .agents/skills after updating
    #[usage(long = "no-link")]
    pub no_link: bool,
}

impl RunWith<&RunContext> for Update {
    type Output = Result<ExitCode>;

    fn run_with(self, ctx: &RunContext) -> Self::Output {
        let res = update_repos(
            &ctx.cwd,
            UpdateOptions {
                repos: self.repos,
                force: self.force,
                no_link: self.no_link,
                dry_run: self.dry_run,
            },
        )?;
        if !ctx.quiet {
            if res.outcomes.is_empty() {
                println!("No repositories configured in skills-cli.toml.");
            }
            for o in &res.outcomes {
                let commits = match (o.previous_commit.as_deref(), o.new_commit.as_deref()) {
                    (Some(prev), Some(next)) if prev != next => {
                        format!(" ({} -> {})", short_sha(Some(prev)), short_sha(Some(next)))
                    }
                    (_, Some(next)) => format!(" ({})", short_sha(Some(next))),
                    _ => String::new(),
                };
                println!("[{}] {}{commits}", o.status, o.repo);
                if !o.pruned_skills.is_empty() {
                    println!("  pruned skills: {}", o.pruned_skills.join(", "));
                }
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
