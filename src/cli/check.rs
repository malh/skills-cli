use std::process::ExitCode;

use usage_rs::{Args, RunWith};

use crate::cli::{RunContext, short_sha};
use crate::env;
use crate::error::Result;
use crate::operations::{CheckOptions, check_all};
use crate::types::{CheckReport, SkillHealth};
use crate::ui;

fn check_report_schema() -> String {
    serde_json::to_string(&schemars::schema_for!(CheckReport))
        .expect("CheckReport JSON schema must serialize")
}

/// Verify skill integrity, links, and upstream commit status.
#[derive(Debug, Args)]
#[usage(
    effect = "read",
    output("text", default, help = "Human-readable integrity and update report"),
    output(
        "json",
        media_type = "application/json",
        framing = "json",
        select = "--json",
        schema_fn = check_report_schema,
        help = "Structured JSON check report"
    ),
    exit_code(0, "All skills are clean, linked, and up-to-date"),
    exit_code(1, "One or more skills are missing, drifted, unlinked, outdated, or an error occurred"),
    exit_code(2, "Invalid command-line arguments"),
)]
pub struct Check {
    /// Skip remote git ls-remote update checks
    #[usage(long)]
    pub offline: bool,

    /// Emit structured JSON output
    #[usage(long)]
    pub json: bool,
}

impl RunWith<&RunContext> for Check {
    type Output = Result<ExitCode>;

    fn run_with(self, ctx: &RunContext) -> Self::Output {
        let offline = self.offline || *env::SKILLS_OFFLINE;
        let report = check_all(&ctx.cwd, CheckOptions { offline })?;
        if self.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else if !ctx.quiet {
            if report.repos.is_empty() {
                println!("No repositories configured in skills-cli.toml.");
            }
            for repo in &report.repos {
                let mut status_parts = Vec::new();
                if repo.unlocked {
                    status_parts.push("unlocked".to_string());
                }
                if repo.update_available {
                    status_parts.push(format!(
                        "update {} -> {}",
                        short_sha(repo.locked_commit.as_deref()),
                        short_sha(repo.remote_commit.as_deref())
                    ));
                }
                if let Some(err) = &repo.remote_error {
                    status_parts.push(format!("remote error: {err}"));
                }
                let header_tag = if status_parts.is_empty() {
                    ui::ok(&format!(
                        "ok ({})",
                        short_sha(repo.locked_commit.as_deref())
                    ))
                } else {
                    ui::warn(&status_parts.join(", "))
                };
                println!(
                    "{} [{header_tag}] {}",
                    ui::bold(&repo.repo),
                    ui::dim(&format!("({})", repo.source))
                );
                for s in &repo.skills {
                    let padded = format!("{:<11}", s.health);
                    let health = match s.health {
                        SkillHealth::Ok => ui::ok(&padded),
                        SkillHealth::Unlinked => ui::warn(&padded),
                        SkillHealth::Missing | SkillHealth::Modified | SkillHealth::BrokenLink => {
                            ui::error(&padded)
                        }
                    };
                    println!("  {health} {} -> {}", s.skill, s.link_path);
                }
            }
            if !report.stale_links.is_empty() {
                println!(
                    "{}: {}",
                    ui::warn("Stale symlinks"),
                    report.stale_links.join(", ")
                );
            }
            if let Some(err) = &report.link_error {
                println!("{}: {err}", ui::error("Link error"));
            }
        }
        Ok(if report.ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        })
    }
}
