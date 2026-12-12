use std::process::ExitCode;

use comfy_table::Cell;
use usage_rs::{Args, RunWith};

use crate::cli::RunContext;
use crate::error::Result;
use crate::search::{
    DEFAULT_SEARCH_LIMIT, SearchOptions, fetch_leaderboard, format_metric_count, search_skills,
};
use crate::types::{BrowseFeed, InstallScope, SearchReport, SearchResult, SearchSource};
use crate::ui;

fn search_report_schema() -> String {
    serde_json::to_string(&schemars::schema_for!(SearchReport))
        .expect("SearchReport JSON schema must serialize")
}

/// Search online skill registries (skills.sh and GitHub) for Agent Skills.
#[derive(Debug, Args)]
#[usage(
    effect = "read",
    output("text", default, help = "Human-readable table of matching skills and install commands"),
    output(
        "json",
        media_type = "application/json",
        framing = "json",
        select = "--json",
        schema_fn = search_report_schema,
        help = "Structured JSON search report"
    ),
    exit_code(0, "Search completed successfully"),
    exit_code(1, "Search failed (offline, short query, rate limit, or registry error)"),
    exit_code(2, "Invalid command-line arguments"),
    example("skills-cli search", header = "Browse trending Agent Skills from skills.sh and GitHub"),
    example("skills-cli search --sort all-time --limit 15", header = "List the top all-time Agent Skills"),
    example("skills-cli search rust", header = "Search skills.sh and GitHub for Rust skills"),
    example("skills-cli search ratatui --source skills-sh --limit 10", header = "Search only skills.sh with a custom limit"),
    example("skills-cli search \"mcp server\" --json", header = "Emit structured JSON search results"),
)]
pub struct Search {
    /// Search query (omit to browse trending/top/hot skills)
    #[usage(value_name = "QUERY")]
    pub query: Vec<String>,

    /// Leaderboard feed when browsing without a query: trending (default), all-time, or hot
    #[usage(long = "sort", value_enum, default = "trending")]
    pub sort: BrowseFeed,

    /// Registry source to query: all (default), skills-sh, or github
    #[usage(short = 's', long = "source", value_enum, default = "all")]
    pub source: SearchSource,

    /// Maximum number of results to display (1-100)
    #[usage(short = 'l', long = "limit", value_name = "N")]
    pub limit: Option<usize>,

    /// Fail without performing network requests
    #[usage(long)]
    pub offline: bool,

    /// Emit structured JSON output
    #[usage(long)]
    pub json: bool,
}

impl RunWith<&RunContext> for Search {
    type Output = Result<ExitCode>;

    fn run_with(self, ctx: &RunContext) -> Self::Output {
        let joined_query = self.query.join(" ");
        let limit = self.limit.unwrap_or(DEFAULT_SEARCH_LIMIT);
        let report = if joined_query.trim().is_empty() {
            fetch_leaderboard(
                &ctx.project_dir,
                self.sort,
                self.source,
                limit,
                self.offline,
            )?
        } else {
            search_skills(
                &ctx.project_dir,
                &joined_query,
                SearchOptions {
                    source: self.source,
                    limit,
                    offline: self.offline,
                },
            )?
        };

        if self.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
            return Ok(ExitCode::SUCCESS);
        }
        if ctx.quiet {
            return Ok(ExitCode::SUCCESS);
        }

        if report.results.is_empty() {
            println!("No skills found matching \"{}\".", ui::bold(&report.query));
            print_warnings(&report);
            return Ok(ExitCode::SUCCESS);
        }

        let mut table = ui::borderless_table();
        if console::user_attended() {
            table.set_header(vec!["Skill", "Source", "Metrics", "Provider", "Status"]);
        }

        for item in &report.results {
            let name_label = if item.official {
                format!("{} ★", item.name)
            } else {
                item.name.clone()
            };
            let metrics = format_metrics_cell(item);
            let providers = format_providers_cell(item);
            let status_cell = if item.already_installed {
                let badge = format_installed_scope_badge(&item.installed_scopes);
                Cell::new(badge).fg(ui::TABLE_OK)
            } else {
                Cell::new("")
            };
            let name_cell = if item.official {
                Cell::new(name_label).fg(ui::TABLE_ACCENT)
            } else {
                Cell::new(name_label)
            };

            table.add_row(vec![
                name_cell,
                Cell::new(&item.source),
                Cell::new(metrics).fg(ui::TABLE_MUTED),
                Cell::new(providers).fg(ui::TABLE_MUTED),
                status_cell,
            ]);
        }

        ui::print_table(table);

        if let Some(first) = report.results.first() {
            let cmd = if ctx.scope == InstallScope::Global {
                first
                    .install_command
                    .replacen("skills add ", "skills -g add ", 1)
            } else {
                first.install_command.clone()
            };
            println!("\n{} {}", ui::dim("Install:"), ui::accent(&cmd));
        }
        print_warnings(&report);

        Ok(ExitCode::SUCCESS)
    }
}

fn format_installed_scope_badge(scopes: &[InstallScope]) -> String {
    let has_proj = scopes.contains(&InstallScope::Project);
    let has_glob = scopes.contains(&InstallScope::Global);
    match (has_proj, has_glob) {
        (true, true) => "✓ project+global".to_string(),
        (true, false) => "✓ project".to_string(),
        (false, true) => "✓ global".to_string(),
        (false, false) => "✓ installed".to_string(),
    }
}

fn format_metrics_cell(item: &SearchResult) -> String {
    let mut parts = Vec::new();
    if let Some(installs) = item.installs {
        parts.push(format!("{} installs", format_metric_count(installs)));
    }
    if let Some(change) = item.change
        && change > 0
    {
        parts.push(format!("+{}", format_metric_count(change.unsigned_abs())));
    }
    if let Some(stars) = item.stars {
        parts.push(format!("★ {}", format_metric_count(stars)));
    }
    if parts.is_empty() {
        "-".to_string()
    } else {
        parts.join(" · ")
    }
}

fn format_providers_cell(item: &SearchResult) -> String {
    if item.providers.is_empty() {
        return item.provider.to_string();
    }
    item.providers
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("+")
}

fn print_warnings(report: &SearchReport) {
    for w in &report.warnings {
        eprintln!(
            "{} {}: {}",
            ui::warn_bold("warning:"),
            w.provider,
            w.message
        );
    }
}
