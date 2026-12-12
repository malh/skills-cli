use std::process::ExitCode;

use crate::cli::{RunContext, short_sha};
use crate::error::Result;
use crate::operations::list_installed;
use crate::types::{ListReport, SkillHealth};
use crate::ui;
use comfy_table::Cell;
use usage_rs::{Args, RunWith};

fn list_report_schema() -> String {
    serde_json::to_string(&schemars::schema_for!(ListReport))
        .expect("ListReport JSON schema must serialize")
}

/// List installed repositories, skills, commit pins, and health status.
#[derive(Debug, Args)]
#[usage(
    effect = "read",
    output("text", default, help = "Human-readable list of installed repositories and skills"),
    output(
        "json",
        media_type = "application/json",
        framing = "json",
        select = "--json",
        schema_fn = list_report_schema,
        help = "Structured JSON inventory compatible with mise-plugin"
    ),
    exit_code(0, "Listed installed skills successfully"),
    exit_code(1, "Failed to read manifest or inspect installed skills"),
    exit_code(2, "Invalid command-line arguments"),
)]
pub struct List {
    /// Emit structured JSON output compatible with mise-plugin
    #[usage(long)]
    pub json: bool,
}

impl RunWith<&RunContext> for List {
    type Output = Result<ExitCode>;

    fn run_with(self, ctx: &RunContext) -> Self::Output {
        let report = list_installed(&ctx.cwd)?;
        if self.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
            return Ok(ExitCode::SUCCESS);
        }
        if ctx.quiet {
            return Ok(ExitCode::SUCCESS);
        }
        if report.repos.is_empty() {
            println!("No repositories installed.");
            if !report.stale_links.is_empty() {
                println!(
                    "{}: {}",
                    ui::warn("Stale symlinks"),
                    report.stale_links.join(", ")
                );
            }
            return Ok(ExitCode::SUCCESS);
        }

        let mut table = ui::borderless_table();
        if console::user_attended() {
            table.set_header(vec!["Repo", "Skill", "Health", "Commit", "Link"]);
        }
        for repo in &report.repos {
            let sha = short_sha(repo.locked_commit.as_deref());
            if repo.skills.is_empty() {
                table.add_row(vec![
                    Cell::new(&repo.repo),
                    Cell::new("-"),
                    Cell::new(if repo.unlocked { "unlocked" } else { "empty" }).fg(ui::TABLE_WARN),
                    Cell::new(sha),
                    Cell::new(&repo.source),
                ]);
                continue;
            }
            for s in &repo.skills {
                let color = match s.health {
                    SkillHealth::Ok => ui::TABLE_OK,
                    SkillHealth::Unlinked => ui::TABLE_WARN,
                    SkillHealth::Missing | SkillHealth::Modified | SkillHealth::BrokenLink => {
                        ui::TABLE_ERROR
                    }
                };
                table.add_row(vec![
                    Cell::new(&repo.repo),
                    Cell::new(&s.skill),
                    Cell::new(s.health.as_ref()).fg(color),
                    Cell::new(sha),
                    Cell::new(&s.link_path),
                ]);
            }
        }
        ui::print_table(table);
        if !report.stale_links.is_empty() {
            println!(
                "{}: {}",
                ui::warn("Stale symlinks"),
                report.stale_links.join(", ")
            );
        }
        Ok(ExitCode::SUCCESS)
    }
}
