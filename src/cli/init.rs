use std::process::ExitCode;

use log::warn;
use usage_rs::{Args, RunWith};

use crate::cli::RunContext;
use crate::error::Result;
use crate::mise::MiseIntegrationMode;
use crate::operations::{InitOptions, init_project};

/// Initialize skills-cli.toml (and optionally mise.toml integration).
#[derive(Debug, Args)]
#[usage(effect = "write")]
pub struct Init {
    /// Also write or update the managed skills block in mise.toml
    #[usage(long)]
    pub mise: bool,

    /// Which mise.toml integration sections to emit when --mise is passed
    #[usage(long, value_enum, default = "hooks")]
    pub mode: MiseIntegrationMode,

    /// Directory where fetched skills are stored
    #[usage(long, value_name = "DIR", value_hint = ValueHint::DirPath)]
    pub store: Option<String>,

    /// Directory where relative symlinks are created
    #[usage(long = "link-dir", value_name = "DIR", value_hint = ValueHint::DirPath)]
    pub link_dir: Option<String>,

    /// Binary name or command written into mise.toml hooks/tasks
    #[usage(long, value_name = "BIN")]
    pub command: Option<String>,
}

impl RunWith<&RunContext> for Init {
    type Output = Result<ExitCode>;

    fn run_with(self, ctx: &RunContext) -> Self::Output {
        if !self.mise && self.command.is_some() {
            warn!("--command has no effect without --mise");
        }
        let res = init_project(
            &ctx.cwd,
            InitOptions {
                store_dir: self
                    .store
                    .as_deref()
                    .or(Some(ctx.scope.default_store_dir())),
                link_dir: self
                    .link_dir
                    .as_deref()
                    .or(Some(ctx.scope.default_link_dir())),
                mise: self.mise,
                mise_mode: self.mode,
                mise_command: self.command.as_deref(),
            },
        )?;
        if !ctx.quiet {
            if res.manifest_created {
                println!("Created {}", res.manifest_path.display());
            } else {
                println!("Already exists: {}", res.manifest_path.display());
            }
            if let Some(m) = res.mise_result {
                println!("mise.toml {}: {}", m.status, m.path.display());
            }
        }
        Ok(ExitCode::SUCCESS)
    }
}
