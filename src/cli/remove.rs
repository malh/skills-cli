use std::process::ExitCode;

use usage_rs::{Args, RunWith};

use crate::cli::RunContext;
use crate::error::Result;
use crate::operations::{RemoveRepoOptions, remove_repo};

/// Remove a repository or individual skills from the manifest, store, and links.
#[derive(Debug, Args)]
#[usage(effect = "destructive")]
pub struct Remove {
    /// Name of the repository declared in skills-cli.toml
    #[usage(value_name = "REPONAME")]
    pub reponame: String,

    /// Remove only the named skill(s) instead of the entire repository
    #[usage(short = 's', long = "skill", value_name = "NAME")]
    pub skills: Vec<String>,

    /// Do not prune symlinks in .agents/skills after removing
    #[usage(long = "no-link")]
    pub no_link: bool,
}

impl RunWith<&RunContext> for Remove {
    type Output = Result<ExitCode>;

    fn run_with(self, ctx: &RunContext) -> Self::Output {
        let res = remove_repo(
            &ctx.cwd,
            &self.reponame,
            RemoveRepoOptions {
                skills: self.skills,
                no_link: self.no_link,
            },
        )?;
        if !ctx.quiet {
            if res.removed_repo {
                println!("Removed repo {}", self.reponame);
            } else {
                println!(
                    "Removed skills from {}: {}",
                    self.reponame,
                    res.removed_skills.join(", ")
                );
            }
        }
        Ok(ExitCode::SUCCESS)
    }
}
