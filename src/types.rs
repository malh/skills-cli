use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use strum::{AsRefStr, Display, EnumString, VariantArray};
use usage_rs::ValueEnum;

pub const DEFAULT_STORE_DIR: &str = ".agent";
pub const DEFAULT_LINK_DIR: &str = ".agents/skills";
pub const DEFAULT_GLOBAL_STORE_DIR: &str = "store";
pub const DEFAULT_GLOBAL_LINK_DIR: &str = "skills";
pub const MANIFEST_FILE: &str = "skills-cli.toml";
pub const LOCK_FILE: &str = "skills-cli.lock";
pub const LOCK_VERSION: u32 = 1;

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Default,
    ValueEnum,
    Serialize,
    Deserialize,
    JsonSchema,
    Display,
    AsRefStr,
    EnumString,
    VariantArray,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case", ascii_case_insensitive)]
pub enum InstallScope {
    /// Current repository / project workspace (`./skills-cli.toml`)
    #[default]
    Project,
    /// Global user skills workspace (`~/.agents/skills-cli.toml`)
    Global,
}

impl InstallScope {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Project => "Project",
            Self::Global => "Global",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Project => "proj",
            Self::Global => "glob",
        }
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::Project => Self::Global,
            Self::Global => Self::Project,
        }
    }

    pub const fn default_store_dir(self) -> &'static str {
        match self {
            Self::Project => DEFAULT_STORE_DIR,
            Self::Global => DEFAULT_GLOBAL_STORE_DIR,
        }
    }

    pub const fn default_link_dir(self) -> &'static str {
        match self {
            Self::Project => DEFAULT_LINK_DIR,
            Self::Global => DEFAULT_GLOBAL_LINK_DIR,
        }
    }
}

fn default_store_dir() -> String {
    DEFAULT_STORE_DIR.to_string()
}

fn default_link_dir() -> String {
    DEFAULT_LINK_DIR.to_string()
}

fn default_lock_version() -> u32 {
    LOCK_VERSION
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Display, AsRefStr)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum SourceType {
    Github,
    Gitlab,
    #[default]
    Git,
    Local,
}

impl SourceType {
    pub const fn is_git(self) -> bool {
        matches!(self, Self::Github | Self::Gitlab | Self::Git)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoConfig {
    /// Source string (owner/repo, owner/repo@skill, git URL, tree URL, local path).
    pub source: String,
    /// Optional git branch, tag, or full commit SHA.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    /// Specific skills to install; omit or include '*' for all discovered skills.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    /// Skill names or glob patterns to exclude.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<String>>,
    /// Rename map: upstream skill name -> installed/linked name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rename: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsManifest {
    #[serde(default = "default_store_dir")]
    pub store_dir: String,
    #[serde(default = "default_link_dir")]
    pub link_dir: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repos: BTreeMap<String, RepoConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedSkill {
    #[serde(default)]
    pub source_name: String,
    #[serde(default)]
    pub link_name: String,
    #[serde(default)]
    pub computed_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedRepo {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub source_type: SourceType,
    #[serde(default)]
    pub url: String,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skills: BTreeMap<String, LockedSkill>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsLock {
    #[serde(default = "default_lock_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repos: BTreeMap<String, LockedRepo>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Display, AsRefStr,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum SkillHealth {
    Ok,
    Missing,
    Modified,
    Unlinked,
    BrokenLink,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillStatusEntry {
    pub repo: String,
    pub skill: String,
    #[serde(rename = "linkName")]
    pub link_name: String,
    #[serde(rename = "storePath")]
    pub store_path: String,
    #[serde(rename = "linkPath")]
    pub link_path: String,
    pub health: SkillHealth,
    #[serde(rename = "expectedHash", skip_serializing_if = "Option::is_none")]
    pub expected_hash: Option<String>,
    #[serde(rename = "actualHash", skip_serializing_if = "Option::is_none")]
    pub actual_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepoCheckStatus {
    pub repo: String,
    pub source: String,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    #[serde(rename = "lockedCommit", skip_serializing_if = "Option::is_none")]
    pub locked_commit: Option<String>,
    #[serde(rename = "remoteCommit", skip_serializing_if = "Option::is_none")]
    pub remote_commit: Option<String>,
    #[serde(rename = "updateAvailable")]
    pub update_available: bool,
    pub unlocked: bool,
    #[serde(rename = "remoteError", skip_serializing_if = "Option::is_none")]
    pub remote_error: Option<String>,
    pub skills: Vec<SkillStatusEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckReport {
    pub ok: bool,
    pub repos: Vec<RepoCheckStatus>,
    #[serde(rename = "staleLinks")]
    pub stale_links: Vec<String>,
    #[serde(rename = "linkError", skip_serializing_if = "Option::is_none")]
    pub link_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListReport {
    pub store_dir: String,
    pub link_dir: String,
    pub repos: Vec<RepoCheckStatus>,
    #[serde(rename = "staleLinks")]
    pub stale_links: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Display, AsRefStr)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum LinkActionKind {
    Created,
    Updated,
    Unchanged,
    Pruned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkAction {
    pub link_name: String,
    pub link_path: PathBuf,
    pub target_path: PathBuf,
    pub relative_target: String,
    pub action: LinkActionKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkResult {
    pub actions: Vec<LinkAction>,
    pub mise_skills_synced: bool,
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Default,
    ValueEnum,
    Serialize,
    Deserialize,
    JsonSchema,
    Display,
    AsRefStr,
    EnumString,
    VariantArray,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case", ascii_case_insensitive)]
pub enum SearchSource {
    /// Search all enabled registries (skills.sh and GitHub)
    #[default]
    All,
    /// Search the skills.sh Agent Skills registry
    SkillsSh,
    /// Search GitHub repositories for Agent Skills
    Github,
}

impl SearchSource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::SkillsSh => "skills.sh",
            Self::Github => "GitHub",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::SkillsSh,
            Self::SkillsSh => Self::Github,
            Self::Github => Self::All,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::All => Self::Github,
            Self::SkillsSh => Self::All,
            Self::Github => Self::SkillsSh,
        }
    }
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Default,
    ValueEnum,
    Serialize,
    Deserialize,
    JsonSchema,
    Display,
    AsRefStr,
    EnumString,
    VariantArray,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case", ascii_case_insensitive)]
pub enum BrowseFeed {
    /// Trending skills over the last 24 hours
    #[default]
    Trending,
    /// Top skills by all-time installs
    AllTime,
    /// Rising/hot skills with highest recent growth
    Hot,
}

impl BrowseFeed {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Trending => "Trending",
            Self::AllTime => "Top",
            Self::Hot => "Hot",
        }
    }

    pub const fn api_segment(self) -> &'static str {
        match self {
            Self::Trending => "trending",
            Self::AllTime => "all-time",
            Self::Hot => "hot",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Trending => Self::AllTime,
            Self::AllTime => Self::Hot,
            Self::Hot => Self::Trending,
        }
    }
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
    Display,
    AsRefStr,
)]
pub enum SearchProvider {
    #[serde(rename = "skills.sh")]
    #[strum(serialize = "skills.sh")]
    SkillsSh,
    #[serde(rename = "github")]
    #[strum(serialize = "github")]
    Github,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchResult {
    pub provider: SearchProvider,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<SearchProvider>,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stars: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<i64>,
    pub official: bool,
    #[serde(rename = "alreadyInstalled")]
    pub already_installed: bool,
    #[serde(
        rename = "installedScopes",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub installed_scopes: Vec<InstallScope>,
    #[serde(rename = "installCommand")]
    pub install_command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchWarning {
    pub provider: SearchProvider,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchReport {
    pub query: String,
    pub source: SearchSource,
    pub total: usize,
    pub results: Vec<SearchResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<SearchWarning>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillPreview {
    pub source: String,
    pub skill: Option<String>,
    pub file_path: String,
    pub raw_url: String,
    pub content: String,
    pub is_fallback: bool,
}
