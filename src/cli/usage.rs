use std::process::ExitCode;

use usage_rs::{Args, RunWith};

use crate::cli::{Cli, RunContext};
use crate::error::Result;

/// Emit the Usage KDL specification for this CLI.
///
/// https://usage.jdx.dev
#[derive(Debug, Args)]
#[usage(effect = "read")]
pub struct Usage;

impl RunWith<&RunContext> for Usage {
    type Output = Result<ExitCode>;

    fn run_with(self, _ctx: &RunContext) -> Self::Output {
        print!("{}", Cli::to_kdl());
        Ok(ExitCode::SUCCESS)
    }
}
