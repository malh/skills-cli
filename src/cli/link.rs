use std::process::ExitCode;

use usage_rs::{Args, RunWith};

use crate::cli::RunContext;
use crate::error::Result;
use crate::operations::{LinkProjectOptions, link_project};

/// Sync relative symlinks from store_dir into link_dir.
#[derive(Debug, Args)]
#[usage(effect = "write")]
pub struct Link {
    /// Preview symlink changes without modifying the filesystem
    #[usage(short = 'n', long = "dry-run")]
    pub dry_run: bool,

    /// Keep stale managed symlinks instead of pruning them
    #[usage(long = "no-prune")]
    pub no_prune: bool,

    /// Also invoke `mise skills sync` to keep packslip tool skills synced
    #[usage(long = "with-mise-skills")]
    pub with_mise_skills: bool,
}

impl RunWith<&RunContext> for Link {
    type Output = Result<ExitCode>;

    fn run_with(self, ctx: &RunContext) -> Self::Output {
        let res = link_project(
            &ctx.cwd,
            LinkProjectOptions {
                dry_run: self.dry_run,
                prune: !self.no_prune,
                with_mise_skills: self.with_mise_skills,
            },
        )?;
        if !ctx.quiet {
            if res.actions.is_empty() && !self.with_mise_skills {
                println!("No skills to link.");
            }
            for a in &res.actions {
                println!("[{}] {} -> {}", a.action, a.link_name, a.relative_target);
            }
            if self.with_mise_skills {
                if res.mise_skills_synced {
                    println!("[mise skills] synced");
                } else {
                    println!("[mise skills] skipped (mise unavailable)");
                }
            }
        }
        Ok(ExitCode::SUCCESS)
    }
}
