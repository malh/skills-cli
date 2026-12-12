use std::process::ExitCode;

use usage_rs::{Args, RunWith};

use crate::cli::RunContext;
use crate::env;
use crate::error::Result;
use crate::tui::{TuiOptions, run_tui_with_scope};

/// Launch the interactive Ratatui dashboard for browsing and managing skills.
#[derive(Debug, Args)]
#[usage(effect = "write")]
pub struct Tui {
    /// Skip remote git ls-remote checks on startup
    #[usage(long)]
    pub offline: bool,
}

impl RunWith<&RunContext> for Tui {
    type Output = Result<ExitCode>;

    fn run_with(self, ctx: &RunContext) -> Self::Output {
        let offline = self.offline || *env::SKILLS_OFFLINE;
        let global_dir = env::global_skills_dir();
        run_tui_with_scope(
            &ctx.project_dir,
            &global_dir,
            ctx.scope,
            TuiOptions {
                offline,
                no_color: ctx.no_color,
            },
        )?;
        Ok(ExitCode::SUCCESS)
    }
}
