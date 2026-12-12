use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use log::debug;
use serde::Deserialize;
use url::Url;

use crate::config::{read_lock, read_manifest};
use crate::env;
use crate::error::{Result, SkillsError};
#[cfg(not(windows))]
use crate::sanitize::quote_shell_arg_if_needed;
use crate::sanitize::{
    MAX_DESCRIPTION_CHARS, MAX_RESULTS, is_safe_identifier, sanitize_terminal_field, strip_controls,
};
use crate::source::parse_source;
use crate::types::{
    BrowseFeed, InstallScope, SearchProvider, SearchReport, SearchResult, SearchSource,
    SearchWarning, SkillPreview,
};

pub const MIN_SEARCH_QUERY_LEN: usize = 2;
pub const DEFAULT_SEARCH_LIMIT: usize = 20;
pub const MAX_SEARCH_LIMIT: usize = 100;
pub const MAX_FEED_LIMIT: usize = 200;

const HTTP_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_PREVIEW_BYTES: usize = 128 * 1024;
const MAX_TOTAL_DESCRIPTION_BYTES: usize = 64 * 1024;
const USER_AGENT: &str = concat!("skills-cli/", env!("CARGO_PKG_VERSION"));

const OFFICIAL_OWNERS: &[&str] = &[
    "anthropics",
    "apollographql",
    "ast-grep",
    "cloudflare",
    "expo",
    "github",
    "google",
    "google-gemini",
    "jdx",
    "microsoft",
    "openai",
    "rust-lang",
    "stripe",
    "supabase",
    "vercel",
    "vercel-labs",
];

#[derive(Debug, Clone, Copy)]
pub struct SearchOptions {
    pub source: SearchSource,
    pub limit: usize,
    pub offline: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            source: SearchSource::All,
            limit: DEFAULT_SEARCH_LIMIT,
            offline: false,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct HttpResponse {
    pub(crate) status: u16,
    pub(crate) body: String,
    pub(crate) rate_limit_remaining: Option<u64>,
    pub(crate) retry_after: Option<String>,
}

pub(crate) trait HttpClient: Send + Sync {
    fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<HttpResponse>;
}

pub(crate) struct UreqHttpClient {
    agent: ureq::Agent,
}

impl UreqHttpClient {
    pub(crate) fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(HTTP_TIMEOUT))
            .http_status_as_error(false)
            .user_agent(USER_AGENT)
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
        }
    }
}

impl HttpClient for UreqHttpClient {
    fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<HttpResponse> {
        let mut req = self.agent.get(url);
        for &(k, v) in headers {
            req = req.header(k, v);
        }
        let mut resp = req.call().map_err(|e| SkillsError::RegistryRequest {
            provider: host_label(url),
            detail: e.to_string(),
        })?;
        let status = resp.status().as_u16();
        let rate_limit_remaining = resp
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok());
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_string());
        let body = resp
            .body_mut()
            .with_config()
            .limit(4 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| SkillsError::RegistryRequest {
                provider: host_label(url),
                detail: format!("reading response body: {e}"),
            })?;
        Ok(HttpResponse {
            status,
            body,
            rate_limit_remaining,
            retry_after,
        })
    }
}

fn host_label(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "registry".to_string())
}

pub(crate) trait SearchProviderClient: Send + Sync {
    fn provider(&self) -> SearchProvider;
    fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>>;
}

pub(crate) struct SkillsShProvider<'a> {
    client: &'a dyn HttpClient,
    base_url: String,
}

impl<'a> SkillsShProvider<'a> {
    pub(crate) fn new(client: &'a dyn HttpClient, base_url: impl Into<String>) -> Self {
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct SkillsShResponse {
    #[serde(default)]
    skills: Vec<SkillsShItem>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SkillsShItem {
    #[serde(default)]
    id: String,
    #[serde(default)]
    source: String,
    #[serde(rename = "skillId", default)]
    skill_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    installs: Option<u64>,
    #[serde(rename = "isOfficial", default)]
    is_official: Option<bool>,
    #[serde(default)]
    change: Option<i64>,
}

fn convert_skills_sh_items(base_url: &str, items: Vec<SkillsShItem>) -> Vec<SearchResult> {
    let mut results = Vec::with_capacity(items.len());
    for item in items {
        let source = item.source.trim().to_string();
        if source.is_empty() {
            continue;
        }
        let skill_id = if !item.skill_id.trim().is_empty() {
            item.skill_id.trim().to_string()
        } else {
            item.name.trim().to_string()
        };
        let display_name = if !item.name.trim().is_empty() {
            item.name.trim().to_string()
        } else {
            skill_id.clone()
        };
        let skill = (!skill_id.is_empty()).then_some(skill_id);
        let url = if !item.id.trim().is_empty() {
            format!("{}/{}", base_url, item.id.trim().trim_start_matches('/'))
        } else if let Some(s) = &skill {
            format!("{base_url}/{source}/{s}")
        } else {
            format!("https://github.com/{source}")
        };
        let official = item.is_official.unwrap_or(false) || is_official_source(&source);
        let install_command = build_install_command(&source, skill.as_deref());
        results.push(SearchResult {
            provider: SearchProvider::SkillsSh,
            providers: vec![SearchProvider::SkillsSh],
            source,
            skill,
            name: display_name,
            description: None,
            url,
            installs: item.installs,
            stars: None,
            change: item.change,
            official,
            already_installed: false,
            installed_scopes: Vec::new(),
            install_command,
        });
    }
    results
}

impl SearchProviderClient for SkillsShProvider<'_> {
    fn provider(&self) -> SearchProvider {
        SearchProvider::SkillsSh
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>> {
        let mut url = Url::parse(&format!("{}/api/search", self.base_url)).map_err(|e| {
            SkillsError::RegistryRequest {
                provider: SearchProvider::SkillsSh.to_string(),
                detail: format!("invalid registry URL: {e}"),
            }
        })?;
        url.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("limit", &limit.to_string());

        debug!("querying skills.sh: {url}");
        let resp = self
            .client
            .get(url.as_str(), &[("Accept", "application/json")])?;
        if resp.status == 429 {
            return Err(SkillsError::RateLimited {
                provider: SearchProvider::SkillsSh.to_string(),
                detail: rate_limit_detail(&resp),
            });
        }
        if resp.status >= 400 {
            let api_err = serde_json::from_str::<SkillsShResponse>(&resp.body)
                .ok()
                .and_then(|r| r.error);
            return Err(SkillsError::RegistryRequest {
                provider: SearchProvider::SkillsSh.to_string(),
                detail: api_err.unwrap_or_else(|| format!("HTTP {}", resp.status)),
            });
        }

        let payload: SkillsShResponse =
            serde_json::from_str(&resp.body).map_err(|e| SkillsError::RegistryRequest {
                provider: SearchProvider::SkillsSh.to_string(),
                detail: format!("invalid JSON payload: {e}"),
            })?;
        if let Some(err_msg) = payload.error {
            return Err(SkillsError::RegistryRequest {
                provider: SearchProvider::SkillsSh.to_string(),
                detail: err_msg,
            });
        }

        Ok(convert_skills_sh_items(&self.base_url, payload.skills))
    }
}

impl SkillsShProvider<'_> {
    pub(crate) fn fetch_leaderboard(&self, feed: BrowseFeed) -> Result<Vec<SearchResult>> {
        let url = format!("{}/api/skills/{}/0", self.base_url, feed.api_segment());
        debug!("fetching skills.sh leaderboard: {url}");
        let resp = self.client.get(&url, &[("Accept", "application/json")])?;
        if resp.status == 429 {
            return Err(SkillsError::RateLimited {
                provider: SearchProvider::SkillsSh.to_string(),
                detail: rate_limit_detail(&resp),
            });
        }
        if resp.status >= 400 {
            return Err(SkillsError::RegistryRequest {
                provider: SearchProvider::SkillsSh.to_string(),
                detail: format!("HTTP {}", resp.status),
            });
        }
        let payload: SkillsShResponse =
            serde_json::from_str(&resp.body).map_err(|e| SkillsError::RegistryRequest {
                provider: SearchProvider::SkillsSh.to_string(),
                detail: format!("invalid JSON payload: {e}"),
            })?;
        Ok(convert_skills_sh_items(&self.base_url, payload.skills))
    }
}

pub(crate) struct GithubProvider<'a> {
    client: &'a dyn HttpClient,
    api_url: String,
    token: Option<String>,
}

impl<'a> GithubProvider<'a> {
    pub(crate) fn new(
        client: &'a dyn HttpClient,
        api_url: impl Into<String>,
        token: Option<String>,
    ) -> Self {
        Self {
            client,
            api_url: api_url.into().trim_end_matches('/').to_string(),
            token,
        }
    }
}

#[derive(Debug, Deserialize)]
struct GithubSearchReposResponse {
    #[serde(default)]
    items: Vec<GithubRepoItem>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GithubRepoItem {
    #[serde(default)]
    name: String,
    #[serde(default)]
    full_name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    stargazers_count: u64,
}

impl SearchProviderClient for GithubProvider<'_> {
    fn provider(&self) -> SearchProvider {
        SearchProvider::Github
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>> {
        let primary_query = build_github_repo_query(query);
        let items = self.search_raw(&primary_query, "stars", limit)?;
        if !items.is_empty() || has_github_qualifier(query) {
            return Ok(items);
        }
        // Fallback for niche queries whose repositories don't tag `topic:agent-skills` yet.
        let fallback_query = format!("{} skill", query.trim());
        self.search_raw(&fallback_query, "stars", limit)
    }
}

impl GithubProvider<'_> {
    fn search_raw(&self, gh_query: &str, sort: &str, limit: usize) -> Result<Vec<SearchResult>> {
        let mut url =
            Url::parse(&format!("{}/search/repositories", self.api_url)).map_err(|e| {
                SkillsError::RegistryRequest {
                    provider: SearchProvider::Github.to_string(),
                    detail: format!("invalid GitHub API URL: {e}"),
                }
            })?;
        url.query_pairs_mut()
            .append_pair("q", gh_query)
            .append_pair("sort", sort)
            .append_pair("order", "desc")
            .append_pair("per_page", &limit.min(MAX_SEARCH_LIMIT).to_string());

        let auth_header = self.token.as_ref().map(|t| format!("Bearer {t}"));
        let mut headers: Vec<(&str, &str)> = vec![
            ("Accept", "application/vnd.github+json"),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ];
        if let Some(auth) = auth_header.as_deref() {
            headers.push(("Authorization", auth));
        }

        debug!("querying GitHub repositories: {url}");
        let resp = self.client.get(url.as_str(), &headers)?;
        if is_github_rate_limited(&resp) {
            return Err(SkillsError::RateLimited {
                provider: SearchProvider::Github.to_string(),
                detail: rate_limit_detail(&resp),
            });
        }
        if resp.status >= 400 {
            let api_msg = serde_json::from_str::<GithubSearchReposResponse>(&resp.body)
                .ok()
                .and_then(|r| r.message);
            return Err(SkillsError::RegistryRequest {
                provider: SearchProvider::Github.to_string(),
                detail: api_msg.unwrap_or_else(|| format!("HTTP {}", resp.status)),
            });
        }

        let payload: GithubSearchReposResponse =
            serde_json::from_str(&resp.body).map_err(|e| SkillsError::RegistryRequest {
                provider: SearchProvider::Github.to_string(),
                detail: format!("invalid JSON payload: {e}"),
            })?;

        let mut results = Vec::with_capacity(payload.items.len());
        for item in payload.items {
            let source = item.full_name.trim().to_string();
            if source.is_empty() {
                continue;
            }
            let name = if !item.name.trim().is_empty() {
                item.name.trim().to_string()
            } else {
                source.split('/').next_back().unwrap_or(&source).to_string()
            };
            let url = if !item.html_url.trim().is_empty() {
                item.html_url.trim().to_string()
            } else {
                format!("https://github.com/{source}")
            };
            let description = item
                .description
                .map(|d| d.trim().to_string())
                .filter(|d| !d.is_empty());
            let official = is_official_source(&source);
            let install_command = build_install_command(&source, None);
            results.push(SearchResult {
                provider: SearchProvider::Github,
                providers: vec![SearchProvider::Github],
                source,
                skill: None,
                name,
                description,
                url,
                installs: None,
                stars: Some(item.stargazers_count),
                change: None,
                official,
                already_installed: false,
                installed_scopes: Vec::new(),
                install_command,
            });
        }
        Ok(results)
    }

    pub(crate) fn fetch_leaderboard(
        &self,
        feed: BrowseFeed,
        limit: usize,
    ) -> Result<Vec<SearchResult>> {
        let sort = match feed {
            BrowseFeed::AllTime => "stars",
            BrowseFeed::Trending | BrowseFeed::Hot => "updated",
        };
        self.search_raw("topic:agent-skills", sort, limit.min(MAX_SEARCH_LIMIT))
    }
}

fn has_github_qualifier(raw: &str) -> bool {
    raw.split_whitespace().any(|tok| {
        tok.starts_with("topic:")
            || tok.starts_with("org:")
            || tok.starts_with("user:")
            || tok.starts_with("repo:")
            || tok.starts_with("in:")
    })
}

fn build_github_repo_query(raw: &str) -> String {
    let trimmed = raw.trim();
    if has_github_qualifier(trimmed) {
        trimmed.to_string()
    } else {
        format!("{trimmed} topic:agent-skills")
    }
}

fn is_github_rate_limited(resp: &HttpResponse) -> bool {
    if resp.status == 429 {
        return true;
    }
    if resp.status == 403 {
        if resp.rate_limit_remaining == Some(0) {
            return true;
        }
        let lower = resp.body.to_ascii_lowercase();
        if lower.contains("rate limit") || lower.contains("secondary rate") {
            return true;
        }
    }
    false
}

fn rate_limit_detail(resp: &HttpResponse) -> String {
    if let Some(retry) = &resp.retry_after {
        return format!("HTTP {} (retry after {retry}s)", resp.status);
    }
    if let Ok(parsed) = serde_json::from_str::<GithubSearchReposResponse>(&resp.body)
        && let Some(msg) = parsed.message
    {
        return msg;
    }
    format!("HTTP {}", resp.status)
}

fn is_official_source(source: &str) -> bool {
    let owner = source.split('/').next().unwrap_or("").trim();
    OFFICIAL_OWNERS
        .iter()
        .any(|o| o.eq_ignore_ascii_case(owner))
}

fn normalize_description(desc: Option<&str>) -> Option<String> {
    desc.map(|d| sanitize_terminal_field(d, MAX_DESCRIPTION_CHARS))
        .filter(|d| !d.is_empty())
}

pub(crate) fn build_install_command(source: &str, skill: Option<&str>) -> String {
    let clean_source = strip_controls(source);
    let clean_skill = skill.filter(|s| !s.is_empty()).map(strip_controls);

    let source_safe = is_safe_identifier(&clean_source);
    let skill_safe = clean_skill.as_deref().is_none_or(is_safe_identifier);

    if source_safe && skill_safe {
        return match clean_skill {
            Some(s) => format!("skills add {clean_source} --skill {s}"),
            None => format!("skills add {clean_source}"),
        };
    }

    // On Windows, single quotes are not recognized by cmd.exe (so `&`, `|`, `%VAR%`
    // would still execute if pasted into cmd.exe). Emit structured fields instead
    // of a runnable command when identifiers contain unsafe characters.
    #[cfg(windows)]
    {
        match clean_skill {
            Some(s) => format!("source={clean_source:?} skill={s:?} (unsafe characters)"),
            None => format!("source={clean_source:?} (unsafe characters)"),
        }
    }

    #[cfg(not(windows))]
    {
        let quoted_source = quote_shell_arg_if_needed(&clean_source);
        let source_prefix = if clean_source.starts_with('-') {
            "-- "
        } else {
            ""
        };
        match clean_skill {
            Some(s) => {
                let quoted_skill = quote_shell_arg_if_needed(&s);
                format!("skills add {source_prefix}{quoted_source} --skill {quoted_skill}")
            }
            None => format!("skills add {source_prefix}{quoted_source}"),
        }
    }
}

/// Formats an install or star count concisely (e.g. `25.9k`, `1.2M`, `420`).
pub fn format_metric_count(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}k", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

/// Searches configured registries for skills matching `query` and cross-references
/// local `skills-cli.toml` / `skills-cli.lock` in `cwd` when present.
pub fn search_skills(cwd: &Path, query: &str, opts: SearchOptions) -> Result<SearchReport> {
    if opts.offline || *env::SKILLS_OFFLINE {
        return Err(SkillsError::OfflineMode {
            action: "search online skill registries".to_string(),
        });
    }
    let client = UreqHttpClient::new();
    let skills_sh = SkillsShProvider::new(&client, env::SKILLS_REGISTRY_URL.as_str());
    let github = GithubProvider::new(
        &client,
        env::SKILLS_GITHUB_API_URL.as_str(),
        env::GITHUB_TOKEN.clone(),
    );

    let providers: Vec<&dyn SearchProviderClient> = match opts.source {
        SearchSource::All => vec![&skills_sh, &github],
        SearchSource::SkillsSh => vec![&skills_sh],
        SearchSource::Github => vec![&github],
    };

    search_with_providers_in_scopes(
        cwd,
        Some(env::SKILLS_GLOBAL_DIR.as_path()),
        query,
        opts,
        &providers,
    )
}

#[cfg(test)]
pub(crate) fn search_with_providers(
    cwd: &Path,
    query: &str,
    opts: SearchOptions,
    providers: &[&dyn SearchProviderClient],
) -> Result<SearchReport> {
    search_with_providers_in_scopes(cwd, None, query, opts, providers)
}

pub(crate) fn search_with_providers_in_scopes(
    project_dir: &Path,
    global_dir: Option<&Path>,
    query: &str,
    opts: SearchOptions,
    providers: &[&dyn SearchProviderClient],
) -> Result<SearchReport> {
    if opts.offline {
        return Err(SkillsError::OfflineMode {
            action: "search online skill registries".to_string(),
        });
    }
    let trimmed = query.trim();
    if trimmed.chars().count() < MIN_SEARCH_QUERY_LEN {
        return Err(SkillsError::SearchQueryTooShort {
            query: trimmed.to_string(),
            min_len: MIN_SEARCH_QUERY_LEN,
        });
    }

    let limit = opts.limit.clamp(1, MAX_SEARCH_LIMIT);
    let fetch_limit = limit.min(MAX_SEARCH_LIMIT);
    let mut collected = Vec::new();
    let mut warnings = Vec::new();
    let mut first_error: Option<SkillsError> = None;
    let mut succeeded_count = 0usize;

    for provider in providers {
        match provider.search(trimmed, fetch_limit) {
            Ok(items) => {
                succeeded_count += 1;
                collected.extend(items);
            }
            Err(err) => {
                warnings.push(SearchWarning {
                    provider: provider.provider(),
                    message: err.to_string(),
                });
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
    }

    if succeeded_count == 0
        && let Some(err) = first_error
    {
        return Err(err);
    }

    let mut merged = merge_and_deduplicate(collected);
    annotate_installed_scopes(&mut merged, project_dir, global_dir);

    rank_results(&mut merged, trimmed);
    let total = merged.len();
    merged.truncate(limit);

    Ok(SearchReport {
        query: trimmed.to_string(),
        source: opts.source,
        total,
        results: merged,
        warnings,
    })
}

/// Fetches a trending/top/hot skills leaderboard without requiring a search query.
pub fn fetch_leaderboard(
    cwd: &Path,
    feed: BrowseFeed,
    source: SearchSource,
    limit: usize,
    offline: bool,
) -> Result<SearchReport> {
    fetch_leaderboard_in_scopes(
        cwd,
        Some(env::SKILLS_GLOBAL_DIR.as_path()),
        feed,
        source,
        limit,
        offline,
    )
}

pub(crate) fn fetch_leaderboard_in_scopes(
    project_dir: &Path,
    global_dir: Option<&Path>,
    feed: BrowseFeed,
    source: SearchSource,
    limit: usize,
    offline: bool,
) -> Result<SearchReport> {
    if offline || *env::SKILLS_OFFLINE {
        return Err(SkillsError::OfflineMode {
            action: "browse online skill leaderboards".to_string(),
        });
    }
    let client = UreqHttpClient::new();
    fetch_leaderboard_with_client(
        &client,
        project_dir,
        LeaderboardRequest {
            global_dir,
            registry_url: env::SKILLS_REGISTRY_URL.as_str(),
            github_api_url: env::SKILLS_GITHUB_API_URL.as_str(),
            github_token: env::GITHUB_TOKEN.as_deref(),
            feed,
            source,
            limit,
            offline,
        },
    )
}

pub(crate) struct LeaderboardRequest<'a> {
    pub(crate) global_dir: Option<&'a Path>,
    pub(crate) registry_url: &'a str,
    pub(crate) github_api_url: &'a str,
    pub(crate) github_token: Option<&'a str>,
    pub(crate) feed: BrowseFeed,
    pub(crate) source: SearchSource,
    pub(crate) limit: usize,
    pub(crate) offline: bool,
}

pub(crate) fn fetch_leaderboard_with_client(
    client: &dyn HttpClient,
    cwd: &Path,
    req: LeaderboardRequest<'_>,
) -> Result<SearchReport> {
    if req.offline {
        return Err(SkillsError::OfflineMode {
            action: "browse online skill leaderboards".to_string(),
        });
    }
    let limit = req.limit.clamp(1, MAX_FEED_LIMIT);
    let skills_sh = SkillsShProvider::new(client, req.registry_url);
    let github = GithubProvider::new(
        client,
        req.github_api_url,
        req.github_token.map(str::to_string),
    );
    let feed = req.feed;
    let source = req.source;

    let mut results = Vec::new();
    let mut warnings = Vec::new();
    let mut first_err: Option<SkillsError> = None;
    let mut succeeded = 0usize;

    match source {
        SearchSource::SkillsSh => match skills_sh.fetch_leaderboard(feed) {
            Ok(items) => {
                succeeded += 1;
                results = items;
            }
            Err(err) => {
                first_err = Some(err);
            }
        },
        SearchSource::Github => match github.fetch_leaderboard(feed, limit) {
            Ok(items) => {
                succeeded += 1;
                results = items;
            }
            Err(err) => {
                first_err = Some(err);
            }
        },
        SearchSource::All => {
            match skills_sh.fetch_leaderboard(feed) {
                Ok(mut items) => {
                    succeeded += 1;
                    items.truncate(MAX_RESULTS);
                    for item in &mut items {
                        item.description = normalize_description(item.description.as_deref());
                    }
                    results.extend(items);
                }
                Err(err) => {
                    warnings.push(SearchWarning {
                        provider: SearchProvider::SkillsSh,
                        message: err.to_string(),
                    });
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
            // Enrich with GitHub top skill repos if available (non-fatal if rate-limited).
            match github.fetch_leaderboard(feed, 30) {
                Ok(mut gh_items) => {
                    succeeded += 1;
                    gh_items.truncate(MAX_RESULTS);
                    let mut repo_meta: BTreeMap<String, SearchResult> = BTreeMap::new();
                    for mut item in gh_items {
                        item.description = normalize_description(item.description.as_deref());
                        let norm = item.source.trim().to_ascii_lowercase();
                        repo_meta.insert(norm, item);
                    }
                    let mut seen_repos = BTreeSet::new();
                    let mut desc_budget = MAX_TOTAL_DESCRIPTION_BYTES;
                    for item in &mut results {
                        if let Some(d) = &item.description {
                            desc_budget = desc_budget.saturating_sub(d.len());
                        }
                        let norm = item.source.trim().to_ascii_lowercase();
                        seen_repos.insert(norm.clone());
                        if let Some(meta) = repo_meta.get(&norm) {
                            if item.stars.is_none() {
                                item.stars = meta.stars;
                            }
                            if item.description.is_none()
                                && let Some(desc) = &meta.description
                                && desc.len() <= desc_budget
                            {
                                desc_budget -= desc.len();
                                item.description = Some(desc.clone());
                            }
                            if !item.providers.contains(&SearchProvider::Github) {
                                item.providers.push(SearchProvider::Github);
                            }
                        }
                    }
                    // Append unique GitHub-only top skill repos after skills.sh leaderboard
                    for (norm, mut item) in repo_meta {
                        if results.len() >= MAX_RESULTS {
                            break;
                        }
                        if !seen_repos.contains(&norm) {
                            if let Some(desc) = &item.description {
                                if desc.len() <= desc_budget {
                                    desc_budget -= desc.len();
                                } else {
                                    item.description = None;
                                }
                            }
                            results.push(item);
                        }
                    }
                }
                Err(err) => {
                    warnings.push(SearchWarning {
                        provider: SearchProvider::Github,
                        message: err.to_string(),
                    });
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
    }

    if succeeded == 0
        && let Some(err) = first_err
    {
        return Err(err);
    }

    annotate_installed_scopes(&mut results, cwd, req.global_dir);
    let total = results.len();
    results.truncate(limit);

    Ok(SearchReport {
        query: format!("{feed}"),
        source,
        total,
        results,
        warnings,
    })
}

pub(crate) fn search_skills_in_scopes(
    project_dir: &Path,
    global_dir: Option<&Path>,
    query: &str,
    opts: SearchOptions,
) -> Result<SearchReport> {
    if opts.offline || *env::SKILLS_OFFLINE {
        return Err(SkillsError::OfflineMode {
            action: "search online skill registries".to_string(),
        });
    }
    let client = UreqHttpClient::new();
    let skills_sh = SkillsShProvider::new(&client, env::SKILLS_REGISTRY_URL.as_str());
    let github = GithubProvider::new(
        &client,
        env::SKILLS_GITHUB_API_URL.as_str(),
        env::GITHUB_TOKEN.clone(),
    );
    let providers: Vec<&dyn SearchProviderClient> = match opts.source {
        SearchSource::All => vec![&skills_sh, &github],
        SearchSource::SkillsSh => vec![&skills_sh],
        SearchSource::Github => vec![&github],
    };
    search_with_providers_in_scopes(project_dir, global_dir, query, opts, &providers)
}

/// Cross-references `results` against both the project workspace and optional global workspace,
/// setting `installed_scopes` and `already_installed`.
pub(crate) fn annotate_installed_scopes(
    results: &mut [SearchResult],
    project_dir: &Path,
    global_dir: Option<&Path>,
) {
    let project_idx = collect_installed_index(project_dir);
    let global_idx = global_dir
        .filter(|g| !same_path(g, project_dir))
        .map(collect_installed_index);

    for item in results {
        let mut scopes = Vec::new();
        if project_idx.contains(&item.source, item.skill.as_deref()) {
            scopes.push(InstallScope::Project);
        }
        if global_idx
            .as_ref()
            .is_some_and(|idx| idx.contains(&item.source, item.skill.as_deref()))
        {
            scopes.push(InstallScope::Global);
        }
        item.already_installed = !scopes.is_empty();
        item.installed_scopes = scopes;
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn merge_and_deduplicate(raw: Vec<SearchResult>) -> Vec<SearchResult> {
    let mut by_key: BTreeMap<(String, Option<String>), SearchResult> = BTreeMap::new();
    let mut repo_metadata: BTreeMap<String, SearchResult> = BTreeMap::new();

    for mut item in raw.into_iter().take(MAX_RESULTS * 2) {
        item.description = normalize_description(item.description.as_deref());
        let norm_source = item.source.trim().to_ascii_lowercase();
        let norm_skill = item
            .skill
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        if norm_skill.is_none() {
            repo_metadata
                .entry(norm_source.clone())
                .and_modify(|existing| merge_into(existing, &item))
                .or_insert_with(|| item.clone());
        }

        let key = (norm_source, norm_skill);
        if by_key.len() >= MAX_RESULTS && !by_key.contains_key(&key) {
            continue;
        }
        by_key
            .entry(key)
            .and_modify(|existing| merge_into(existing, &item))
            .or_insert(item);
    }

    // Identify repos that already have skill-level entries so repo-level GitHub metadata
    // enriches those skill entries rather than showing a duplicate bare repo row.
    let repos_with_skills: BTreeSet<String> = by_key
        .keys()
        .filter_map(|(src, skill)| skill.as_ref().map(|_| src.clone()))
        .collect();

    let mut out = Vec::with_capacity(by_key.len().min(MAX_RESULTS));
    let mut desc_budget = MAX_TOTAL_DESCRIPTION_BYTES;
    for ((norm_source, norm_skill), mut entry) in by_key {
        if out.len() >= MAX_RESULTS {
            break;
        }
        if norm_skill.is_none() && repos_with_skills.contains(&norm_source) {
            continue;
        }
        if let Some(d) = &entry.description {
            if d.len() <= desc_budget {
                desc_budget -= d.len();
            } else {
                entry.description = None;
            }
        }
        if norm_skill.is_some()
            && let Some(repo_meta) = repo_metadata.get(&norm_source)
        {
            if entry.stars.is_none() {
                entry.stars = repo_meta.stars;
            }
            if entry.description.is_none()
                && let Some(desc) = &repo_meta.description
                && desc.len() <= desc_budget
            {
                desc_budget -= desc.len();
                entry.description = Some(desc.clone());
            }
            for &p in &repo_meta.providers {
                if !entry.providers.contains(&p) {
                    entry.providers.push(p);
                }
            }
        }
        entry.providers.sort();
        entry.providers.dedup();
        out.push(entry);
    }
    out
}

fn merge_into(target: &mut SearchResult, incoming: &SearchResult) {
    for &p in &incoming.providers {
        if !target.providers.contains(&p) {
            target.providers.push(p);
        }
    }
    if target.description.is_none() {
        target.description.clone_from(&incoming.description);
    }
    target.installs = match (target.installs, incoming.installs) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    target.stars = match (target.stars, incoming.stars) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    target.official = target.official || incoming.official;
}

fn rank_results(results: &mut [SearchResult], query: &str) {
    let q_lower = query.to_ascii_lowercase();
    let tokens: Vec<&str> = q_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();

    results.sort_by(|a, b| {
        let sa = relevance_score(a, &q_lower, &tokens);
        let sb = relevance_score(b, &q_lower, &tokens);
        sb.cmp(&sa)
            .then_with(|| b.installs.unwrap_or(0).cmp(&a.installs.unwrap_or(0)))
            .then_with(|| b.stars.unwrap_or(0).cmp(&a.stars.unwrap_or(0)))
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.name.cmp(&b.name))
    });
}

fn relevance_score(item: &SearchResult, q_lower: &str, tokens: &[&str]) -> i64 {
    let name_lower = item.name.to_ascii_lowercase();
    let skill_lower = item
        .skill
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let source_lower = item.source.to_ascii_lowercase();
    let desc_lower = item
        .description
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    let mut score: f64 = 0.0;

    if name_lower == q_lower || skill_lower == q_lower {
        score += 1000.0;
    } else if source_lower == q_lower {
        score += 900.0;
    } else if name_lower.starts_with(q_lower) || skill_lower.starts_with(q_lower) {
        score += 450.0;
    } else if name_lower.contains(q_lower) || skill_lower.contains(q_lower) {
        score += 260.0;
    } else if source_lower.contains(q_lower) {
        score += 180.0;
    } else if desc_lower.contains(q_lower) {
        score += 100.0;
    }

    for &tok in tokens {
        if name_lower.contains(tok) || skill_lower.contains(tok) {
            score += 90.0;
        } else if source_lower.contains(tok) {
            score += 55.0;
        } else if desc_lower.contains(tok) {
            score += 25.0;
        }
    }

    if let Some(installs) = item.installs {
        score += ((installs as f64) + 1.0).ln() * 65.0;
    }
    if let Some(stars) = item.stars {
        score += ((stars as f64) + 1.0).ln() * 45.0;
    }
    if item.official {
        score += 75.0;
    }
    if item.skill.is_some() {
        score += 50.0;
    }
    if item.providers.len() > 1 {
        score += 40.0;
    }

    score.round() as i64
}

#[derive(Default)]
struct InstalledIndex {
    repos: BTreeSet<String>,
    repo_skills: BTreeSet<(String, String)>,
}

impl InstalledIndex {
    fn contains(&self, source: &str, skill: Option<&str>) -> bool {
        let norm_repo = source.trim().to_ascii_lowercase();
        match skill {
            Some(s) if !s.trim().is_empty() => self
                .repo_skills
                .contains(&(norm_repo, s.trim().to_ascii_lowercase())),
            _ => self.repos.contains(&norm_repo),
        }
    }
}

fn collect_installed_index(cwd: &Path) -> InstalledIndex {
    let mut idx = InstalledIndex::default();

    if let Ok(Some(manifest)) = read_manifest(cwd) {
        for cfg in manifest.repos.values() {
            if let Ok(parsed) = parse_source(&cfg.source, cwd)
                && let Some((owner, repo)) = parsed.github_owner_repo
            {
                let norm = format!(
                    "{}/{}",
                    owner.to_ascii_lowercase(),
                    repo.to_ascii_lowercase()
                );
                idx.repos.insert(norm.clone());
                if let Some(sf) = parsed.skill_filter {
                    idx.repo_skills
                        .insert((norm.clone(), sf.to_ascii_lowercase()));
                }
                if let Some(skills) = &cfg.skills {
                    for s in skills {
                        if s != "*" {
                            idx.repo_skills
                                .insert((norm.clone(), s.to_ascii_lowercase()));
                        }
                    }
                }
            }
        }
    }

    if let Ok(Some(lock)) = read_lock(cwd) {
        for repo in lock.repos.values() {
            let parsed = parse_source(&repo.source, cwd)
                .ok()
                .or_else(|| parse_source(&repo.url, cwd).ok());
            if let Some(parsed) = parsed
                && let Some((owner, repo_name)) = parsed.github_owner_repo
            {
                let norm = format!(
                    "{}/{}",
                    owner.to_ascii_lowercase(),
                    repo_name.to_ascii_lowercase()
                );
                idx.repos.insert(norm.clone());
                for (installed_name, locked_skill) in &repo.skills {
                    idx.repo_skills
                        .insert((norm.clone(), installed_name.to_ascii_lowercase()));
                    if !locked_skill.source_name.is_empty() {
                        idx.repo_skills
                            .insert((norm.clone(), locked_skill.source_name.to_ascii_lowercase()));
                    }
                }
            }
        }
    }

    idx
}

#[derive(Debug, Deserialize)]
struct GithubTreeResponse {
    #[serde(default)]
    tree: Vec<GithubTreeEntry>,
}

#[derive(Debug, Deserialize)]
struct GithubTreeEntry {
    #[serde(default)]
    path: String,
    #[serde(rename = "type", default)]
    kind: String,
}

/// Fetches a `SKILL.md` preview for a GitHub-backed search result without cloning the repo.
pub fn fetch_skill_preview(source: &str, skill: Option<&str>) -> Result<SkillPreview> {
    if *env::SKILLS_OFFLINE {
        return Err(SkillsError::OfflineMode {
            action: "fetch remote SKILL.md preview".to_string(),
        });
    }
    let client = UreqHttpClient::new();
    fetch_skill_preview_with_client(
        &client,
        env::SKILLS_GITHUB_RAW_URL.as_str(),
        env::SKILLS_GITHUB_API_URL.as_str(),
        env::GITHUB_TOKEN.as_deref(),
        source,
        skill,
    )
}

pub(crate) fn fetch_skill_preview_with_client(
    client: &dyn HttpClient,
    raw_base_url: &str,
    api_base_url: &str,
    token: Option<&str>,
    source: &str,
    skill: Option<&str>,
) -> Result<SkillPreview> {
    let Some((owner, repo)) = split_owner_repo(source) else {
        return Err(SkillsError::RegistryRequest {
            provider: SearchProvider::Github.to_string(),
            detail: format!("preview requires owner/repo source, got \"{source}\""),
        });
    };

    let raw_base = raw_base_url.trim_end_matches('/');
    let api_base = api_base_url.trim_end_matches('/');

    // 1. Fast zero-rate-limit candidate paths on raw.githubusercontent.com
    for candidate in candidate_skill_paths(skill) {
        let raw_url = format!("{raw_base}/{owner}/{repo}/HEAD/{candidate}");
        if let Ok(resp) = client.get(&raw_url, &[("Accept", "text/plain")])
            && resp.status == 200
            && !resp.body.trim().is_empty()
        {
            return Ok(SkillPreview {
                source: source.to_string(),
                skill: skill.map(str::to_string),
                file_path: candidate,
                raw_url,
                content: truncate_preview_body(&resp.body),
                is_fallback: false,
            });
        }
    }

    // 2. Fallback: locate SKILL.md via GitHub Git Trees API
    let tree_url = format!("{api_base}/repos/{owner}/{repo}/git/trees/HEAD?recursive=1");
    let auth_header = token.map(|t| format!("Bearer {t}"));
    let mut headers: Vec<(&str, &str)> = vec![
        ("Accept", "application/vnd.github+json"),
        ("X-GitHub-Api-Version", "2022-11-28"),
    ];
    if let Some(auth) = auth_header.as_deref() {
        headers.push(("Authorization", auth));
    }

    if let Ok(resp) = client.get(&tree_url, &headers)
        && resp.status == 200
        && let Ok(tree) = serde_json::from_str::<GithubTreeResponse>(&resp.body)
        && let Some(matched_path) = select_skill_md_from_tree(&tree.tree, skill)
    {
        let raw_url = format!("{raw_base}/{owner}/{repo}/HEAD/{matched_path}");
        if let Ok(file_resp) = client.get(&raw_url, &[("Accept", "text/plain")])
            && file_resp.status == 200
            && !file_resp.body.trim().is_empty()
        {
            return Ok(SkillPreview {
                source: source.to_string(),
                skill: skill.map(str::to_string),
                file_path: matched_path,
                raw_url,
                content: truncate_preview_body(&file_resp.body),
                is_fallback: false,
            });
        }
    }

    // 3. Final fallback: README.md so users still see repository documentation
    for readme in ["README.md", "readme.md"] {
        let raw_url = format!("{raw_base}/{owner}/{repo}/HEAD/{readme}");
        if let Ok(resp) = client.get(&raw_url, &[("Accept", "text/plain")])
            && resp.status == 200
            && !resp.body.trim().is_empty()
        {
            return Ok(SkillPreview {
                source: source.to_string(),
                skill: skill.map(str::to_string),
                file_path: readme.to_string(),
                raw_url,
                content: truncate_preview_body(&resp.body),
                is_fallback: true,
            });
        }
    }

    Err(SkillsError::RegistryRequest {
        provider: SearchProvider::Github.to_string(),
        detail: format!("no SKILL.md or README.md preview available for {source}"),
    })
}

fn split_owner_repo(source: &str) -> Option<(&str, &str)> {
    let trimmed = source.trim().trim_end_matches(".git");
    let mut parts = trimmed.split('/').filter(|p| !p.is_empty());
    let owner = parts.next()?;
    let repo = parts.next()?;
    Some((owner, repo))
}

fn candidate_skill_paths(skill: Option<&str>) -> Vec<String> {
    let mut paths = Vec::new();
    if let Some(s) = skill.map(str::trim).filter(|s| !s.is_empty()) {
        paths.push(format!("skills/{s}/SKILL.md"));
        paths.push(format!(".agents/skills/{s}/SKILL.md"));
        paths.push(format!(".claude/skills/{s}/SKILL.md"));
        paths.push(format!("{s}/SKILL.md"));
    }
    paths.push("SKILL.md".to_string());
    paths
}

fn select_skill_md_from_tree(entries: &[GithubTreeEntry], skill: Option<&str>) -> Option<String> {
    let target_lower = skill
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    let mut candidates: Vec<&str> = entries
        .iter()
        .filter(|e| e.kind == "blob" && e.path.ends_with("SKILL.md"))
        .map(|e| e.path.as_str())
        .collect();

    if candidates.is_empty() {
        return None;
    }

    candidates.sort_by_key(|path| {
        let lower = path.to_ascii_lowercase();
        let parent_dir = path
            .rsplit_once('/')
            .map(|(dir, _)| dir.rsplit('/').next().unwrap_or(dir))
            .unwrap_or("")
            .to_ascii_lowercase();
        let exact_parent = target_lower.as_deref().is_some_and(|t| parent_dir == t);
        let contains_target = target_lower.as_deref().is_some_and(|t| lower.contains(t));
        let noisy_path = lower.starts_with("evals/")
            || lower.contains("/evals/")
            || lower.starts_with("tests/")
            || lower.contains("/fixtures/");
        (
            !exact_parent,
            !contains_target,
            noisy_path,
            path.matches('/').count(),
            path.len(),
        )
    });

    candidates.first().map(|p| (*p).to_string())
}

fn truncate_preview_body(body: &str) -> String {
    if body.len() <= MAX_PREVIEW_BYTES {
        return body.to_string();
    }
    let mut end = MAX_PREVIEW_BYTES;
    while end > 0 && !body.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n\n---\n_Preview truncated at {} KiB._",
        &body[..end],
        MAX_PREVIEW_BYTES / 1024
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    use super::*;

    type RecordedRequest = (String, Vec<(String, String)>);

    struct MockHttpClient {
        responses: HashMap<String, HttpResponse>,
        requests: Mutex<Vec<RecordedRequest>>,
    }

    impl MockHttpClient {
        fn new(entries: Vec<(&str, u16, &str)>) -> Self {
            let responses = entries
                .into_iter()
                .map(|(url, status, body)| {
                    (
                        url.to_string(),
                        HttpResponse {
                            status,
                            body: body.to_string(),
                            rate_limit_remaining: None,
                            retry_after: None,
                        },
                    )
                })
                .collect();
            Self {
                responses,
                requests: Mutex::new(Vec::new()),
            }
        }

        fn with_rate_limit(
            mut self,
            url: &str,
            status: u16,
            body: &str,
            retry_after: &str,
        ) -> Self {
            self.responses.insert(
                url.to_string(),
                HttpResponse {
                    status,
                    body: body.to_string(),
                    rate_limit_remaining: Some(0),
                    retry_after: Some(retry_after.to_string()),
                },
            );
            self
        }
    }

    impl HttpClient for MockHttpClient {
        fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<HttpResponse> {
            self.requests.lock().unwrap().push((
                url.to_string(),
                headers
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            ));
            if let Some(resp) = self.responses.get(url) {
                return Ok(resp.clone());
            }
            // Prefix match for query strings when exact match isn't registered
            if let Some((_, resp)) = self
                .responses
                .iter()
                .find(|(k, _)| url.starts_with(k.as_str()))
            {
                return Ok(resp.clone());
            }
            Ok(HttpResponse {
                status: 404,
                body: "Not Found".to_string(),
                rate_limit_remaining: None,
                retry_after: None,
            })
        }
    }

    #[test]
    fn skills_sh_and_github_merge_dedup_rank_and_mark_installed() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("skills-cli.toml"),
            r#"
[repos.apollo]
source = "apollographql/skills"
skills = ["rust-best-practices"]
"#,
        )
        .unwrap();

        let skills_sh_json = r#"{
            "query": "rust",
            "skills": [
                {
                    "id": "apollographql/skills/rust-best-practices",
                    "source": "apollographql/skills",
                    "skillId": "rust-best-practices",
                    "name": "rust-best-practices",
                    "installs": 25885
                },
                {
                    "id": "wshobson/agents/rust-async-patterns",
                    "source": "wshobson/agents",
                    "skillId": "rust-async-patterns",
                    "name": "rust-async-patterns",
                    "installs": 1200
                }
            ]
        }"#;

        let github_json = r#"{
            "total_count": 2,
            "items": [
                {
                    "name": "skills",
                    "full_name": "apollographql/skills",
                    "description": "Official Apollo GraphQL Agent Skills",
                    "html_url": "https://github.com/apollographql/skills",
                    "stargazers_count": 640
                },
                {
                    "name": "rust-skill",
                    "full_name": "someone/rust-skill",
                    "description": "Rust helper skill",
                    "html_url": "https://github.com/someone/rust-skill",
                    "stargazers_count": 42
                }
            ]
        }"#;

        let client = MockHttpClient::new(vec![
            ("https://skills.sh/api/search", 200, skills_sh_json),
            (
                "https://api.github.com/search/repositories",
                200,
                github_json,
            ),
        ]);

        let p1 = SkillsShProvider::new(&client, "https://skills.sh");
        let p2 = GithubProvider::new(&client, "https://api.github.com", Some("ghp_test".into()));

        let report = search_with_providers(
            dir.path(),
            "rust",
            SearchOptions {
                source: SearchSource::All,
                limit: 10,
                offline: false,
            },
            &[&p1, &p2],
        )
        .unwrap();

        assert_eq!(report.warnings.len(), 0);
        // Bare GitHub repo `apollographql/skills` merged into the skill entry rather than duplicated.
        assert_eq!(report.results.len(), 3);

        let top = &report.results[0];
        assert_eq!(top.source, "apollographql/skills");
        assert_eq!(top.skill.as_deref(), Some("rust-best-practices"));
        assert_eq!(top.installs, Some(25885));
        assert_eq!(top.stars, Some(640));
        assert_eq!(
            top.description.as_deref(),
            Some("Official Apollo GraphQL Agent Skills")
        );
        assert!(top.official);
        assert!(top.already_installed);
        assert_eq!(
            top.providers,
            vec![SearchProvider::SkillsSh, SearchProvider::Github]
        );
        assert_eq!(
            top.install_command,
            "skills add apollographql/skills --skill rust-best-practices"
        );

        let gh_only = report
            .results
            .iter()
            .find(|r| r.source == "someone/rust-skill")
            .unwrap();
        assert_eq!(gh_only.provider, SearchProvider::Github);
        assert_eq!(gh_only.stars, Some(42));
        assert!(!gh_only.already_installed);
        assert_eq!(gh_only.install_command, "skills add someone/rust-skill");

        // Verify Authorization header was forwarded to GitHub.
        let reqs = client.requests.lock().unwrap();
        let gh_req = reqs
            .iter()
            .find(|(u, _)| u.starts_with("https://api.github.com/"))
            .unwrap();
        assert!(
            gh_req
                .1
                .iter()
                .any(|(k, v)| k == "Authorization" && v == "Bearer ghp_test")
        );
    }

    #[test]
    fn partial_rate_limit_preserves_other_provider_results_with_warning() {
        let dir = TempDir::new().unwrap();
        let skills_sh_json = r#"{
            "query": "ratatui",
            "skills": [
                {
                    "id": "blacktop/dotfiles/ratatui-tui",
                    "source": "blacktop/dotfiles",
                    "skillId": "ratatui-tui",
                    "name": "ratatui-tui",
                    "installs": 1122
                }
            ]
        }"#;
        let client =
            MockHttpClient::new(vec![("https://skills.sh/api/search", 200, skills_sh_json)])
                .with_rate_limit(
                    "https://api.github.com/search/repositories",
                    403,
                    r#"{"message":"API rate limit exceeded"}"#,
                    "60",
                );

        let p1 = SkillsShProvider::new(&client, "https://skills.sh");
        let p2 = GithubProvider::new(&client, "https://api.github.com", None);

        let report =
            search_with_providers(dir.path(), "ratatui", SearchOptions::default(), &[&p1, &p2])
                .unwrap();

        assert_eq!(report.results.len(), 1);
        assert_eq!(report.warnings.len(), 1);
        assert_eq!(report.warnings[0].provider, SearchProvider::Github);
        assert!(report.warnings[0].message.contains("Rate limit"));
    }

    #[test]
    fn single_provider_rate_limit_returns_typed_error() {
        let dir = TempDir::new().unwrap();
        let client = MockHttpClient::new(vec![]).with_rate_limit(
            "https://api.github.com/search/repositories",
            403,
            r#"{"message":"API rate limit exceeded"}"#,
            "45",
        );
        let p2 = GithubProvider::new(&client, "https://api.github.com", None);
        let err = search_with_providers(
            dir.path(),
            "ratatui",
            SearchOptions {
                source: SearchSource::Github,
                limit: 10,
                offline: false,
            },
            &[&p2],
        )
        .unwrap_err();
        assert!(matches!(err, SkillsError::RateLimited { .. }));
    }

    #[test]
    fn rejects_short_query_and_offline_mode() {
        let dir = TempDir::new().unwrap();
        let client = MockHttpClient::new(vec![]);
        let p1 = SkillsShProvider::new(&client, "https://skills.sh");

        let short_err =
            search_with_providers(dir.path(), "a", SearchOptions::default(), &[&p1]).unwrap_err();
        assert!(matches!(short_err, SkillsError::SearchQueryTooShort { .. }));

        let offline_err = search_with_providers(
            dir.path(),
            "rust",
            SearchOptions {
                offline: true,
                ..Default::default()
            },
            &[&p1],
        )
        .unwrap_err();
        assert!(matches!(offline_err, SkillsError::OfflineMode { .. }));
    }

    #[test]
    fn preview_fetcher_resolves_fast_raw_path_and_git_tree_fallback() {
        let fast_client = MockHttpClient::new(vec![(
            "https://raw.githubusercontent.com/apollographql/skills/HEAD/skills/rust-best-practices/SKILL.md",
            200,
            "---\nname: rust-best-practices\ndescription: Rust guide\n---\n# Rust\n",
        )]);
        let preview = fetch_skill_preview_with_client(
            &fast_client,
            "https://raw.githubusercontent.com",
            "https://api.github.com",
            None,
            "apollographql/skills",
            Some("rust-best-practices"),
        )
        .unwrap();
        assert_eq!(preview.file_path, "skills/rust-best-practices/SKILL.md");
        assert!(!preview.is_fallback);
        assert!(preview.content.contains("# Rust"));

        // Non-standard path resolved via git trees API (skipping evals/)
        let tree_json = r#"{
            "tree": [
                {"path": "evals/results/ratatui-tui/SKILL.md", "type": "blob"},
                {"path": "ai/skills/ratatui-tui/SKILL.md", "type": "blob"}
            ]
        }"#;
        let tree_client = MockHttpClient::new(vec![
            (
                "https://api.github.com/repos/blacktop/dotfiles/git/trees/HEAD?recursive=1",
                200,
                tree_json,
            ),
            (
                "https://raw.githubusercontent.com/blacktop/dotfiles/HEAD/ai/skills/ratatui-tui/SKILL.md",
                200,
                "---\nname: ratatui-tui\ndescription: TUI\n---\n# Ratatui\n",
            ),
        ]);
        let tree_preview = fetch_skill_preview_with_client(
            &tree_client,
            "https://raw.githubusercontent.com",
            "https://api.github.com",
            None,
            "blacktop/dotfiles",
            Some("ratatui-tui"),
        )
        .unwrap();
        assert_eq!(tree_preview.file_path, "ai/skills/ratatui-tui/SKILL.md");
        assert!(!tree_preview.is_fallback);
    }

    #[test]
    fn format_metric_count_handles_scales() {
        assert_eq!(format_metric_count(42), "42");
        assert_eq!(format_metric_count(999), "999");
        assert_eq!(format_metric_count(1_250), "1.2k");
        assert_eq!(format_metric_count(25_885), "25.9k");
        assert_eq!(format_metric_count(1_500_000), "1.5M");
    }

    #[test]
    fn leaderboard_fetches_trending_top_and_hot_with_official_and_installed_flags() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("skills-cli.toml"),
            r#"
[repos.vercel]
source = "vercel-labs/skills"
skills = ["find-skills"]
"#,
        )
        .unwrap();

        let trending_json = r#"{
            "skills": [
                {
                    "source": "vercel-labs/skills",
                    "skillId": "find-skills",
                    "name": "find-skills",
                    "installs": 4763362,
                    "isOfficial": true
                },
                {
                    "source": "beltsh/superpowers",
                    "skillId": "ai-video-generation",
                    "name": "ai-video-generation",
                    "installs": 29763,
                    "change": 140
                }
            ],
            "total": 2,
            "hasMore": false,
            "page": 0
        }"#;
        let client = MockHttpClient::new(vec![(
            "https://skills.sh/api/skills/trending/0",
            200,
            trending_json,
        )]);

        let report = fetch_leaderboard_with_client(
            &client,
            dir.path(),
            LeaderboardRequest {
                global_dir: None,
                registry_url: "https://skills.sh",
                github_api_url: "https://api.github.com",
                github_token: None,
                feed: BrowseFeed::Trending,
                source: SearchSource::SkillsSh,
                limit: 10,
                offline: false,
            },
        )
        .unwrap();

        assert_eq!(report.results.len(), 2);
        assert_eq!(report.results[0].name, "find-skills");
        assert!(report.results[0].official);
        assert!(report.results[0].already_installed);
        assert_eq!(
            report.results[0].url,
            "https://skills.sh/vercel-labs/skills/find-skills"
        );
        assert_eq!(report.results[1].change, Some(140));
        assert!(!report.results[1].already_installed);
        assert_eq!(
            report.results[0].installed_scopes,
            vec![InstallScope::Project]
        );
    }

    #[test]
    fn annotate_installed_scopes_tracks_project_global_and_both() {
        let project_dir = TempDir::new().unwrap();
        let global_dir = TempDir::new().unwrap();

        std::fs::write(
            project_dir.path().join("skills-cli.toml"),
            r#"
[repos.apollo]
source = "apollographql/skills"
skills = ["rust-best-practices", "shared-skill"]
"#,
        )
        .unwrap();
        std::fs::write(
            global_dir.path().join("skills-cli.toml"),
            r#"
store_dir = "store"
link_dir = "skills"

[repos.apollo]
source = "apollographql/skills"
skills = ["shared-skill"]

[repos.globalonly]
source = "jdx/global-skills"
skills = ["mise-helper"]
"#,
        )
        .unwrap();

        let mk = |source: &str, skill: &str| SearchResult {
            provider: SearchProvider::SkillsSh,
            providers: vec![SearchProvider::SkillsSh],
            source: source.to_string(),
            skill: Some(skill.to_string()),
            name: skill.to_string(),
            description: None,
            url: format!("https://skills.sh/{source}/{skill}"),
            installs: Some(100),
            stars: None,
            change: None,
            official: false,
            already_installed: false,
            installed_scopes: Vec::new(),
            install_command: format!("skills add {source} --skill {skill}"),
        };

        let mut items = vec![
            mk("apollographql/skills", "rust-best-practices"),
            mk("apollographql/skills", "shared-skill"),
            mk("jdx/global-skills", "mise-helper"),
            mk("someone/other", "uninstalled"),
        ];
        annotate_installed_scopes(&mut items, project_dir.path(), Some(global_dir.path()));

        assert_eq!(items[0].installed_scopes, vec![InstallScope::Project]);
        assert_eq!(
            items[1].installed_scopes,
            vec![InstallScope::Project, InstallScope::Global]
        );
        assert_eq!(items[2].installed_scopes, vec![InstallScope::Global]);
        assert!(items[3].installed_scopes.is_empty());
        assert!(items[0].already_installed);
        assert!(items[1].already_installed);
        assert!(items[2].already_installed);
        assert!(!items[3].already_installed);
    }

    #[test]
    fn build_install_command_quotes_shell_metacharacters_and_strips_controls() {
        assert_eq!(
            build_install_command("owner/repo", Some("safe-skill")),
            "skills add owner/repo --skill safe-skill"
        );
        #[cfg(not(windows))]
        {
            assert_eq!(
                build_install_command("owner/repo; id", Some("$(whoami)")),
                "skills add 'owner/repo; id' --skill '$(whoami)'"
            );
            assert_eq!(
                build_install_command("owner/repo`id`", None),
                "skills add 'owner/repo`id`'"
            );
            assert_eq!(
                build_install_command("-evil'repo\n\x1b[31m", Some("a'b")),
                "skills add -- '-evil'\\''repo' --skill 'a'\\''b'"
            );
        }
        #[cfg(windows)]
        {
            let cmd = build_install_command("owner/repo & calc", Some("a'b"));
            assert!(!cmd.starts_with("skills add "));
            assert!(cmd.contains("unsafe characters"));
        }
    }

    #[test]
    fn merge_results_caps_items_and_total_description_memory() {
        let huge_desc = "D".repeat(100_000);
        let mut items = Vec::with_capacity(10_001);
        items.push(SearchResult {
            name: "repo".to_string(),
            source: "owner/repo".to_string(),
            skill: None,
            description: Some(huge_desc),
            provider: SearchProvider::Github,
            providers: vec![SearchProvider::Github],
            url: String::new(),
            installs: None,
            stars: Some(42),
            change: None,
            official: false,
            already_installed: false,
            installed_scopes: Vec::new(),
            install_command: build_install_command("owner/repo", None),
        });
        for i in 0..10_000 {
            let skill = format!("skill-{i}");
            items.push(SearchResult {
                name: skill.clone(),
                source: "owner/repo".to_string(),
                skill: Some(skill.clone()),
                description: None,
                provider: SearchProvider::SkillsSh,
                providers: vec![SearchProvider::SkillsSh],
                url: String::new(),
                installs: Some(10),
                stars: None,
                change: None,
                official: false,
                already_installed: false,
                installed_scopes: Vec::new(),
                install_command: build_install_command("owner/repo", Some(&skill)),
            });
        }

        let merged = merge_and_deduplicate(items);
        assert!(merged.len() <= MAX_RESULTS);
        let total_desc_bytes: usize = merged
            .iter()
            .filter_map(|r| r.description.as_ref().map(String::len))
            .sum();
        assert!(total_desc_bytes <= MAX_TOTAL_DESCRIPTION_BYTES);
        for item in &merged {
            if let Some(d) = &item.description {
                assert!(d.chars().count() <= MAX_DESCRIPTION_CHARS);
            }
        }
    }
}
