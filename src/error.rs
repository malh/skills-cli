use std::path::{Path, PathBuf};

use miette::{Diagnostic, NamedSource, SourceSpan};
use thiserror::Error;

pub type Result<T, E = SkillsError> = std::result::Result<T, E>;

#[derive(Debug, Error, Diagnostic)]
#[error("TOML parse error in {}", path.display())]
#[diagnostic(
    code(skills::config::toml_parse),
    help("Check the TOML syntax in this file")
)]
pub struct TomlParseError {
    pub path: PathBuf,
    #[source_code]
    pub src: NamedSource<String>,
    #[label("{message}")]
    pub span: SourceSpan,
    pub message: String,
}

#[derive(Debug, Error, Diagnostic)]
#[error("TOML edit error in {}", path.display())]
#[diagnostic(
    code(skills::config::toml_edit),
    help("Check the TOML syntax in this file before running write commands")
)]
pub struct TomlEditError {
    pub path: PathBuf,
    #[source_code]
    pub src: NamedSource<String>,
    #[label("{message}")]
    pub span: SourceSpan,
    pub message: String,
}

#[derive(Debug, Error, Diagnostic)]
#[error(
    "Skill link collision for \"{link_name}\": provided by both \"{existing_repo}/{existing_skill}\" and \"{new_repo}/{new_skill}\""
)]
#[diagnostic(
    code(skills::link::collision),
    help("Add a rename mapping in `[repos.{new_repo}.rename]` in skills-cli.toml")
)]
pub struct LinkCollisionError {
    pub link_name: String,
    pub existing_repo: String,
    pub existing_skill: String,
    pub new_repo: String,
    pub new_skill: String,
}

#[derive(Debug, Error, Diagnostic)]
pub enum SkillsError {
    #[error("No skills-cli.toml found in {}", dir.display())]
    #[diagnostic(
        code(skills::manifest::not_found),
        help("Run `skills init` or `skills add <repo>` first")
    )]
    ManifestNotFound { dir: PathBuf },

    #[error("Invalid working directory for --cd ({}): {reason}", path.display())]
    #[diagnostic(
        code(skills::cli::invalid_working_dir),
        help("Ensure the directory passed to `-C` / `--cd` exists and is accessible")
    )]
    InvalidWorkingDir { path: PathBuf, reason: String },

    #[error("Invalid {kind} \"{name}\"")]
    #[diagnostic(
        code(skills::config::invalid_name),
        help(
            "Must start with an ASCII letter or digit and contain only letters, digits, '.', '_', or '-'"
        )
    )]
    InvalidName { kind: String, name: String },

    #[error("Invalid configuration in {field}: {reason}")]
    #[diagnostic(
        code(skills::config::invalid_field),
        help("Check the `[repos.<name>]` entries in skills-cli.toml")
    )]
    InvalidManifestField { field: String, reason: String },

    #[error("Invalid skill source \"{input}\": {reason}")]
    #[diagnostic(
        code(skills::source::invalid),
        help("Expected owner/repo, owner/repo@skill, git URL, tree URL, or local directory path")
    )]
    InvalidSource { input: String, reason: String },

    #[error("Invalid git ref \"{git_ref}\"")]
    #[diagnostic(
        code(skills::config::invalid_ref),
        help(
            "Git refs cannot start with '-' or contain whitespace, control characters, or glob wildcards (*, ?, [)"
        )
    )]
    InvalidRef { git_ref: String },

    #[error("Invalid repository subpath \"{subpath}\"")]
    #[diagnostic(
        code(skills::source::invalid_subpath),
        help("Subpaths must be relative paths inside the repository root without '..' traversal")
    )]
    SubpathOutsideRepo { subpath: String },

    #[error("Subpath \"{subpath}\" does not exist in repository")]
    #[diagnostic(
        code(skills::source::subpath_not_found),
        help("Verify the repository subpath exists at the pinned branch, tag, or commit")
    )]
    SubpathNotFound { subpath: String },

    #[error("Local skill source \"{source_spec}\" does not exist or is not a directory")]
    #[diagnostic(
        code(skills::source::local_not_found),
        help("Check that the local directory path exists relative to the project root")
    )]
    LocalSourceNotFound { source_spec: String },

    #[error("No valid skills found in \"{repo}\" ({source_spec})")]
    #[diagnostic(
        code(skills::discovery::no_skills_found),
        help(
            "Skills require a SKILL.md with YAML frontmatter containing `name` and `description`"
        )
    )]
    NoSkillsFound { repo: String, source_spec: String },

    #[error("Duplicate skill name \"{skill}\" found in repository at \"{first}\" and \"{second}\"")]
    #[diagnostic(
        code(skills::discovery::duplicate_skill),
        help("Ensure each SKILL.md inside a repository declares a unique frontmatter `name`")
    )]
    DuplicateSkillName {
        skill: String,
        first: PathBuf,
        second: PathBuf,
    },

    #[error("Cannot rewrite skill name in SKILL.md: {reason}")]
    #[diagnostic(
        code(skills::discovery::invalid_frontmatter),
        help("SKILL.md must begin with a closed YAML frontmatter block delimited by `---`")
    )]
    InvalidSkillFrontmatter { reason: String },

    #[error("Invalid exclude glob \"{pattern}\"")]
    #[diagnostic(
        code(skills::config::invalid_glob),
        help("Use standard glob syntax such as `draft-*` or `experimental/*`")
    )]
    InvalidExcludeGlob {
        pattern: String,
        #[source]
        source: globset::Error,
    },

    #[error("Failed to compile exclude patterns")]
    #[diagnostic(code(skills::config::invalid_glob))]
    ExcludeGlobSet {
        #[source]
        source: globset::Error,
    },

    #[error("All skills from \"{repo}\" were excluded by patterns: {patterns}")]
    #[diagnostic(
        code(skills::config::all_excluded),
        help("Adjust `[repos.{repo}].exclude` in skills-cli.toml so at least one skill remains")
    )]
    AllSkillsExcluded { repo: String, patterns: String },

    #[error("Rename source \"{from}\" in [repos.{repo}.rename] does not match any selected skill")]
    #[diagnostic(
        code(skills::config::rename_source_not_found),
        help("Verify \"{from}\" is discovered and not excluded in `[repos.{repo}]`")
    )]
    RenameSourceNotSelected { repo: String, from: String },

    #[error("Duplicate target skill name \"{target}\" after applying rename rules in \"{repo}\"")]
    #[diagnostic(
        code(skills::config::duplicate_rename_target),
        help("Map each skill in `[repos.{repo}.rename]` to a distinct target name")
    )]
    DuplicateRenameTarget { repo: String, target: String },

    #[error("Invalid --rename \"{value}\"")]
    #[diagnostic(
        code(skills::cli::invalid_rename),
        help("Pass `--rename <source-name>=<new-name>` with non-empty names")
    )]
    InvalidRenameFlag { value: String },

    #[error("Duplicate --rename mapping for source skill \"{from}\"")]
    #[diagnostic(
        code(skills::cli::duplicate_rename),
        help("Specify each source skill at most once in `--rename`")
    )]
    DuplicateRenameFlag { from: String },

    #[error(transparent)]
    #[diagnostic(transparent)]
    TomlParse(#[from] Box<TomlParseError>),

    #[error("TOML parse error in {}: {source}", path.display())]
    #[diagnostic(code(skills::config::toml_parse))]
    TomlParseSimple {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },

    #[error(transparent)]
    #[diagnostic(transparent)]
    TomlEditSpanned(#[from] Box<TomlEditError>),

    #[error("TOML edit error in {}: {source}", path.display())]
    #[diagnostic(code(skills::config::toml_edit))]
    TomlEdit {
        path: PathBuf,
        #[source]
        source: toml_edit::TomlError,
    },

    #[error("Unsupported skills-cli.lock version {version} (supported: {supported})")]
    #[diagnostic(
        code(skills::lock::unsupported_version),
        help("Upgrade `skills` or regenerate skills-cli.lock with `skills install`")
    )]
    UnsupportedLockVersion { version: u32, supported: u32 },

    #[error("TOML serialize error: {0}")]
    #[diagnostic(code(skills::config::toml_serialize))]
    TomlSerialize(#[from] toml::ser::Error),

    #[error("JSON error: {0}")]
    #[diagnostic(code(skills::json))]
    Json(#[from] serde_json::Error),

    #[error(
        "Repository name \"{repo}\" is already used by \"{existing_source}\" in skills-cli.toml"
    )]
    #[diagnostic(
        code(skills::repo::collision),
        help("Pass `--name <alias>` to avoid a repository name collision")
    )]
    RepoCollision {
        repo: String,
        existing_source: String,
    },

    #[error("Repository \"{repo}\" is not declared in skills-cli.toml")]
    #[diagnostic(
        code(skills::repo::not_declared),
        help("Run `skills list` to inspect declared repositories")
    )]
    RepoNotDeclared { repo: String },

    #[error("Skill \"{skill}\" not found in \"{repo}\"")]
    #[diagnostic(
        code(skills::skill::not_found),
        help("Available skills in \"{repo}\": {available}")
    )]
    SkillNotFound {
        repo: String,
        skill: String,
        available: String,
    },

    #[error(transparent)]
    #[diagnostic(transparent)]
    LinkCollision(#[from] Box<LinkCollisionError>),

    #[error("Cannot link \"{link_name}\": store path \"{store_path}\" does not exist")]
    #[diagnostic(
        code(skills::link::missing_store),
        help("Run `skills install` first to populate the local skill store")
    )]
    MissingStorePath {
        link_name: String,
        store_path: String,
    },

    #[error("Cannot link \"{link_name}\": \"{path}\" already exists as a real file/directory")]
    #[diagnostic(
        code(skills::link::path_occupied),
        help("Remove or rename \"{path}\", or add a rename mapping in skills-cli.toml")
    )]
    LinkPathOccupied { link_name: String, path: String },

    #[error(
        "Cannot link \"{link_name}\": \"{path}\" is an unmanaged symlink pointing to \"{}\"",
        target.display()
    )]
    #[diagnostic(
        code(skills::link::unmanaged_symlink),
        help("Remove the unmanaged symlink or add a rename mapping in skills-cli.toml")
    )]
    UnmanagedSymlinkCollision {
        link_name: String,
        path: String,
        target: PathBuf,
    },

    #[error("Malformed managed skills marker block in {}", path.display())]
    #[diagnostic(
        code(skills::mise::malformed_markers),
        help("Ensure `{begin}` appears before `{end}` in mise.toml, or remove both markers")
    )]
    MalformedMiseMarkers {
        path: PathBuf,
        begin: &'static str,
        end: &'static str,
    },

    #[error("Updating {} would produce invalid TOML: {source}", path.display())]
    #[diagnostic(
        code(skills::mise::invalid_toml),
        help(
            "If mise.toml already defines `[hooks]` or `[settings.skills]`, run `skills mise init --print` and merge manually"
        )
    )]
    MiseTomlMerge {
        path: PathBuf,
        #[source]
        source: toml_edit::TomlError,
    },

    #[error("Refusing to overwrite locally modified skill(s) in \"{repo}\": {skills}")]
    #[diagnostic(
        code(skills::update::local_drift),
        help("Commit or discard local edits, or re-run with `--force`")
    )]
    LocalDrift { repo: String, skills: String },

    #[error("Frozen lockfile mismatch: {reason}")]
    #[diagnostic(
        code(skills::install::frozen),
        help("Run `skills install` locally and commit the updated skills-cli.lock")
    )]
    FrozenLockfile { reason: String },

    #[error(
        "Refusing symlink at \"{}\": symlinks inside fetched skills are rejected for safety",
        path.display()
    )]
    #[diagnostic(code(skills::security::symlink_rejected))]
    SymlinkRejected { path: PathBuf },

    #[error("Refusing to traverse or write through symlink at \"{}\"", path.display())]
    #[diagnostic(
        code(skills::security::unsafe_symlink),
        help("Replace the symlink with a regular file or directory")
    )]
    UnsafeSymlink { path: PathBuf },

    #[error(
        "Expected a real directory at \"{}\", but found a non-directory entry",
        path.display()
    )]
    #[diagnostic(
        code(skills::security::not_a_directory),
        help("Remove or rename the non-directory entry before retrying")
    )]
    NotADirectory { path: PathBuf },

    #[error(
        "Refusing special permission bits ({mode:#o}) on \"{}\"",
        path.display()
    )]
    #[diagnostic(
        code(skills::security::privileged_mode_rejected),
        help("Setuid, setgid, and sticky bits are stripped and disallowed in installed skills")
    )]
    PrivilegedModeRejected { path: PathBuf, mode: u32 },

    #[error("Non-UTF-8 path encountered in {}", path.display())]
    #[diagnostic(
        code(skills::hash::non_utf8_path),
        help("Skill directory file names must be valid UTF-8 for deterministic hashing")
    )]
    NonUtf8Path { path: PathBuf },

    #[error("Path {} is not inside {}", path.display(), root.display())]
    #[diagnostic(code(skills::hash::path_outside_root))]
    PathOutsideRoot { path: PathBuf, root: PathBuf },

    #[error("Destination {} has no parent directory", path.display())]
    #[diagnostic(code(skills::store::invalid_destination))]
    InvalidDestinationPath { path: PathBuf },

    #[error("{action} failed: {detail}")]
    #[diagnostic(
        code(skills::git::failed),
        help(
            "Verify git is installed, the repository URL/ref is valid, and credentials are configured"
        )
    )]
    Git { action: String, detail: String },

    #[error("Cannot {action} while offline")]
    #[diagnostic(
        code(skills::network::offline),
        help("Unset SKILLS_OFFLINE or omit --offline to query online skill registries")
    )]
    OfflineMode { action: String },

    #[error("Search query \"{query}\" is too short (minimum {min_len} characters)")]
    #[diagnostic(
        code(skills::search::query_too_short),
        help("Provide at least {min_len} non-whitespace characters, e.g. `skills search rust`")
    )]
    SearchQueryTooShort { query: String, min_len: usize },

    #[error("Search request to {provider} failed: {detail}")]
    #[diagnostic(
        code(skills::search::request_failed),
        help(
            "Check network connectivity, registry availability, or try `--source skills-sh` / `--source github`"
        )
    )]
    RegistryRequest { provider: String, detail: String },

    #[error("Rate limit exceeded on {provider}: {detail}")]
    #[diagnostic(
        code(skills::search::rate_limited),
        help("Set GITHUB_TOKEN or GH_TOKEN to increase GitHub API rate limits, or retry shortly")
    )]
    RateLimited { provider: String, detail: String },

    #[error("Failed to generate shell completions: {detail}")]
    #[diagnostic(
        code(skills::cli::completion_failed),
        help("Run `skills-cli completion --help` for supported shells and installation options")
    )]
    CompletionFailed { detail: String },

    #[error(transparent)]
    #[diagnostic(code(skills::io))]
    Xx(#[from] xx::XXError),

    #[error("I/O error ({context}): {source}")]
    #[diagnostic(code(skills::io))]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },
}

impl SkillsError {
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    pub fn toml_parse(path: &Path, content: &str, err: toml::de::Error) -> Self {
        if let Some(span) = err.span() {
            let len = span.end.saturating_sub(span.start).max(1);
            Self::TomlParse(Box::new(TomlParseError {
                path: path.to_path_buf(),
                src: NamedSource::new(path.display().to_string(), content.to_string()),
                span: (span.start, len).into(),
                message: err.message().to_string(),
            }))
        } else {
            Self::TomlParseSimple {
                path: path.to_path_buf(),
                source: err,
            }
        }
    }

    pub fn toml_edit(path: &Path, content: &str, err: toml_edit::TomlError) -> Self {
        if let Some(span) = err.span() {
            let len = span.end.saturating_sub(span.start).max(1);
            Self::TomlEditSpanned(Box::new(TomlEditError {
                path: path.to_path_buf(),
                src: NamedSource::new(path.display().to_string(), content.to_string()),
                span: (span.start, len).into(),
                message: err.message().to_string(),
            }))
        } else {
            Self::TomlEdit {
                path: path.to_path_buf(),
                source: err,
            }
        }
    }
}
