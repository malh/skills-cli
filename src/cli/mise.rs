use std::io::Write;
use std::process::ExitCode;

use usage_rs::{Args, RunWith, Subcommands};

use crate::cli::RunContext;
use crate::error::{Result, SkillsError};
use crate::mise::{
    MiseIntegrationMode, RenderMiseConfigOptions, render_mise_snippet, upsert_mise_toml,
};

/// Manage mise.toml integration blocks.
#[derive(Debug, Args)]
#[usage(run_with, effect = "read")]
pub struct Mise {
    /// Mise integration action
    #[usage(subcommand)]
    pub command: MiseCommands,
}

#[derive(Debug, Subcommands)]
#[usage(run_with)]
pub enum MiseCommands {
    /// Idempotently generate or update the skills block in mise.toml
    Init(MiseInit),
}

/// Generate or update the managed `# >>> skills >>>` block in mise.toml.
#[derive(Debug, Args)]
#[usage(effect = "write")]
pub struct MiseInit {
    /// Integration mode: hooks (default, stock mise), deps (experimental [deps]), or all
    #[usage(long, value_enum, default = "hooks")]
    pub mode: MiseIntegrationMode,

    /// Command used to invoke skills inside generated hooks/tasks
    #[usage(long, value_name = "BIN")]
    pub command: Option<String>,

    /// Override the target skills link directory written into [settings.skills]
    #[usage(long = "link-dir", value_name = "DIR", value_hint = ValueHint::DirPath)]
    pub link_dir: Option<String>,

    /// Print the generated mise.toml block to stdout without modifying mise.toml
    #[usage(long)]
    pub print: bool,
}

impl RunWith<&RunContext> for MiseInit {
    type Output = Result<ExitCode>;

    fn run_with(self, ctx: &RunContext) -> Self::Output {
        let manifest = crate::config::read_manifest(&ctx.cwd)?;
        let manifest_store_dir = manifest
            .as_ref()
            .map(|m| m.store_dir.as_str())
            .unwrap_or(crate::types::DEFAULT_STORE_DIR);
        let manifest_link_dir = manifest
            .as_ref()
            .map(|m| m.link_dir.as_str())
            .unwrap_or(crate::types::DEFAULT_LINK_DIR);
        let link_dir = self.link_dir.as_deref().unwrap_or(manifest_link_dir);
        let opts = RenderMiseConfigOptions {
            command: self.command.as_deref().unwrap_or("skills"),
            store_dir: manifest_store_dir,
            link_dir,
            mode: self.mode,
        };
        if self.print {
            let mut stdout = std::io::stdout().lock();
            stdout
                .write_all(render_mise_snippet(&opts).as_bytes())
                .map_err(|e| SkillsError::io("writing mise snippet to stdout", e))?;
            return Ok(ExitCode::SUCCESS);
        }
        let res = upsert_mise_toml(&ctx.cwd, &opts)?;
        if !ctx.quiet {
            println!("mise.toml {}: {}", res.status, res.path.display());
        }
        Ok(ExitCode::SUCCESS)
    }
}
