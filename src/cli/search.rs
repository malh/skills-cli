use std::process::ExitCode;

use comfy_table::Cell;
use usage_rs::{Args, RunWith};

use crate::cli::RunContext;
use crate::error::Result;
use crate::sanitize::{MAX_FIELD_CHARS, sanitize_terminal_field, strip_controls};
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
            let safe_query = sanitize_terminal_field(&report.query, MAX_FIELD_CHARS);
            println!("No skills found matching \"{}\".", ui::bold(&safe_query));
            print_warnings(&report);
            return Ok(ExitCode::SUCCESS);
        }

        let mut table = ui::borderless_table();
        if console::user_attended() {
            table.set_header(vec!["Skill", "Source", "Metrics", "Provider", "Status"]);
        }

        for item in &report.results {
            let safe_name = sanitize_terminal_field(&item.name, MAX_FIELD_CHARS);
            let name_label = if item.official {
                format!("{safe_name} ★")
            } else {
                safe_name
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
                ui::safe_cell(&item.source),
                Cell::new(metrics).fg(ui::TABLE_MUTED),
                Cell::new(providers).fg(ui::TABLE_MUTED),
                status_cell,
            ]);
        }

        ui::print_table(table);

        if let Some(first) = report.results.first() {
            let cmd = format_install_suggestion(&first.install_command, ctx.scope);
            println!("\n{} {}", ui::dim("Install:"), ui::accent(&cmd));
        }
        print_warnings(&report);

        Ok(ExitCode::SUCCESS)
    }
}

fn format_install_suggestion(raw_cmd: &str, scope: InstallScope) -> String {
    let clean = strip_controls(raw_cmd);
    if scope == InstallScope::Global {
        clean.replacen("skills add ", "skills -g add ", 1)
    } else {
        clean.into_owned()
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

fn format_warning_line(provider: impl std::fmt::Display, message: &str) -> String {
    let safe_message = sanitize_terminal_field(message, MAX_FIELD_CHARS);
    format!("{} {}: {safe_message}", ui::warn_bold("warning:"), provider)
}

fn print_warnings(report: &SearchReport) {
    for w in &report.warnings {
        eprintln!("{}", format_warning_line(w.provider, &w.message));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn search_output_helpers_strip_terminal_controls_and_bound_table_memory() {
        let dirty_cmd =
            "skills add \x1b[31mevil\x1b[0m \x1b]8;;https://evil.test\x07click\x1b]8;;\x07\u{202e}";
        let suggestion = format_install_suggestion(dirty_cmd, InstallScope::Project);
        assert!(!suggestion.contains('\x1b'));
        assert!(!suggestion.contains('\u{202e}'));

        let warn_line = format_warning_line(
            "skills.sh",
            "\x1b[2J\x1b]0;pwned\x07bad error\r\nnext line\u{2066}",
        );
        // After stripping trusted styling from warn_bold, no attacker controls remain.
        let stripped = console::strip_ansi_codes(&warn_line);
        assert!(!stripped.contains('\x1b'));
        assert!(!stripped.contains('\x07'));
        assert!(!stripped.contains('\n'));
        assert!(!stripped.contains('\u{2066}'));
        assert!(stripped.contains("bad errornext line"));

        // Pathological 1 MB field with 10k ANSI escapes + newlines must sanitize and render fast.
        let pathological = "\x1b[31mA\n".repeat(10_000) + &"x".repeat(1_000_000);
        let start = Instant::now();
        let mut table = ui::borderless_table();
        table.add_row(vec![
            ui::safe_cell(&pathological),
            ui::safe_cell("owner/repo"),
        ]);
        let rendered = table.to_string();
        assert!(start.elapsed().as_secs() < 2);
        assert!(!rendered.contains('\x1b'));
        assert!(rendered.len() < 2048);
    }
}
