use std::path::{Path, PathBuf};

use url::Url;

use crate::config::{assert_safe_git_ref, is_explicit_local_prefix, strip_git_suffix};
use crate::env;
use crate::error::{Result, SkillsError};
use crate::linker::normalize_lexical;
pub(crate) use crate::types::SourceType;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedSource {
    pub source_type: SourceType,
    pub url: String,
    /// Lossless filesystem path when `source_type == SourceType::Local`.
    pub local_path: Option<PathBuf>,
    pub git_ref: Option<String>,
    pub subpath: Option<String>,
    pub skill_filter: Option<String>,
    pub github_owner_repo: Option<(String, String)>,
}

fn is_explicit_remote_syntax(source: &str) -> bool {
    source.starts_with("github:")
        || source.starts_with("gitlab:")
        || source.starts_with("git@")
        || source.contains("://")
}

pub(crate) fn looks_like_local_path(source: &str, cwd: &Path) -> bool {
    if is_explicit_remote_syntax(source) {
        return false;
    }
    if is_explicit_local_prefix(source) {
        return true;
    }
    // Never let a workspace directory matching `owner/repo` shorthand silently
    // shadow a remote GitHub shorthand; require `./owner/repo` for local paths
    // with a slash.
    !source.contains('/') && !source.contains('\\') && cwd.join(source).exists()
}

fn expand_tilde(source: &str) -> PathBuf {
    if !env::HOME_DIR.as_os_str().is_empty() {
        if source == "~" {
            return env::HOME_DIR.clone();
        }
        if let Some(rest) = source
            .strip_prefix("~/")
            .or_else(|| source.strip_prefix("~\\"))
        {
            return env::HOME_DIR.join(rest);
        }
    }
    PathBuf::from(source)
}

/// Parses a skill repository source string into its canonical fetch URL, type,
/// optional ref, optional subpath (for GitHub/GitLab tree URLs), and optional `@skill` filter.
pub(crate) fn parse_source(input: &str, cwd: &Path) -> Result<ParsedSource> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err(SkillsError::InvalidSource {
            input: input.to_string(),
            reason: "source cannot be empty".to_string(),
        });
    }

    // 1. Local directory path
    if looks_like_local_path(raw, cwd) {
        let expanded = expand_tilde(raw);
        let abs = if expanded.is_absolute() {
            expanded
        } else {
            cwd.join(expanded)
        };
        let resolved = std::fs::canonicalize(&abs).unwrap_or_else(|_| normalize_lexical(&abs));
        return Ok(ParsedSource {
            source_type: SourceType::Local,
            url: resolved.to_string_lossy().into_owned(),
            local_path: Some(resolved),
            git_ref: None,
            subpath: None,
            skill_filter: None,
            github_owner_repo: None,
        });
    }

    // 2. `github:` / `gitlab:` shorthand prefix
    if let Some(rest) = raw.strip_prefix("github:") {
        return parse_host_shorthand(rest, "github.com", SourceType::Github);
    }
    if let Some(rest) = raw.strip_prefix("gitlab:") {
        return parse_host_shorthand(rest, "gitlab.com", SourceType::Gitlab);
    }

    // 3. SCP-style SSH URL: `git@host:owner/repo(.git)`
    if let Some(after_at) = raw.strip_prefix("git@")
        && let Some((host, path_part)) = after_at.split_once(':')
    {
        let host_lower = host.to_ascii_lowercase();
        let source_type = if host_lower == "github.com" {
            SourceType::Github
        } else if host_lower == "gitlab.com" {
            SourceType::Gitlab
        } else {
            SourceType::Git
        };
        let github_owner_repo = if source_type == SourceType::Github {
            parse_owner_repo_pair(path_part)
        } else {
            None
        };
        return Ok(ParsedSource {
            source_type,
            url: raw.to_string(),
            local_path: None,
            git_ref: None,
            subpath: None,
            skill_filter: None,
            github_owner_repo,
        });
    }

    // 4. URLs with a scheme (`https://`, `http://`, `ssh://`, `git://`, `file://`)
    if raw.contains("://") {
        let parsed = Url::parse(raw).map_err(|e| SkillsError::InvalidSource {
            input: raw.to_string(),
            reason: e.to_string(),
        })?;
        let scheme = parsed.scheme();

        if scheme == "file" {
            return Ok(ParsedSource {
                source_type: SourceType::Git,
                url: raw.to_string(),
                local_path: None,
                git_ref: None,
                subpath: None,
                skill_filter: None,
                github_owner_repo: None,
            });
        }

        let host_lower = parsed.host_str().unwrap_or("").to_ascii_lowercase();
        let is_github = host_lower == "github.com";
        let is_gitlab = host_lower == "gitlab.com";

        if matches!(scheme, "https" | "http") {
            let segments: Vec<&str> = parsed
                .path_segments()
                .map(|s| s.filter(|p| !p.is_empty()).collect())
                .unwrap_or_default();

            if let Some(dash_idx) = segments.iter().enumerate().skip(2).find_map(|(i, &seg)| {
                (seg == "-"
                    && matches!(segments.get(i + 1), Some(&("tree" | "blob")))
                    && segments.len() > i + 2)
                    .then_some(i)
            }) {
                let mut repo_segments: Vec<&str> = segments[..dash_idx].to_vec();
                if let Some(last) = repo_segments.last_mut() {
                    *last = strip_git_suffix(last);
                }
                let git_ref = assert_safe_git_ref(segments[dash_idx + 2])?.to_string();
                let subpath =
                    (segments.len() > dash_idx + 3).then(|| segments[dash_idx + 3..].join("/"));
                let origin = format!("{scheme}://{}", host_with_port(&parsed));
                let clone_url = format!("{origin}/{}.git", repo_segments.join("/"));
                let source_type = if is_gitlab {
                    SourceType::Gitlab
                } else {
                    SourceType::Git
                };
                return Ok(ParsedSource {
                    source_type,
                    url: clone_url,
                    local_path: None,
                    git_ref: Some(git_ref),
                    subpath,
                    skill_filter: None,
                    github_owner_repo: None,
                });
            }

            if segments.len() >= 4 && matches!(segments[2], "tree" | "blob") {
                let owner = segments[0];
                let repo = strip_git_suffix(segments[1]);
                let git_ref = assert_safe_git_ref(segments[3])?.to_string();
                let subpath = (segments.len() > 4).then(|| segments[4..].join("/"));
                let origin = format!("{scheme}://{}", host_with_port(&parsed));
                let clone_url = format!("{origin}/{owner}/{repo}.git");
                let source_type = if is_github {
                    SourceType::Github
                } else if is_gitlab {
                    SourceType::Gitlab
                } else {
                    SourceType::Git
                };
                return Ok(ParsedSource {
                    source_type,
                    url: clone_url,
                    local_path: None,
                    git_ref: Some(git_ref),
                    subpath,
                    skill_filter: None,
                    github_owner_repo: (source_type == SourceType::Github)
                        .then(|| (owner.to_string(), repo.to_string())),
                });
            }

            if is_github && segments.len() >= 2 {
                let owner = segments[0];
                let repo = strip_git_suffix(segments[1]);
                let origin = format!("{scheme}://{}", host_with_port(&parsed));
                let clone_url = format!("{origin}/{owner}/{repo}.git");
                let subpath = (segments.len() > 2).then(|| segments[2..].join("/"));
                return Ok(ParsedSource {
                    source_type: SourceType::Github,
                    url: clone_url,
                    local_path: None,
                    git_ref: None,
                    subpath,
                    skill_filter: None,
                    github_owner_repo: Some((owner.to_string(), repo.to_string())),
                });
            }

            if is_gitlab && segments.len() >= 2 {
                let mut repo_segments = segments.clone();
                if let Some(last) = repo_segments.last_mut() {
                    *last = strip_git_suffix(last);
                }
                let origin = format!("{scheme}://{}", host_with_port(&parsed));
                let clone_url = format!("{origin}/{}.git", repo_segments.join("/"));
                return Ok(ParsedSource {
                    source_type: SourceType::Gitlab,
                    url: clone_url,
                    local_path: None,
                    git_ref: None,
                    subpath: None,
                    skill_filter: None,
                    github_owner_repo: None,
                });
            }
        }

        let source_type = if is_github {
            SourceType::Github
        } else if is_gitlab {
            SourceType::Gitlab
        } else {
            SourceType::Git
        };
        let github_owner_repo = if source_type == SourceType::Github {
            parse_owner_repo_pair(parsed.path().trim_start_matches('/'))
        } else {
            None
        };
        return Ok(ParsedSource {
            source_type,
            url: raw.to_string(),
            local_path: None,
            git_ref: None,
            subpath: None,
            skill_filter: None,
            github_owner_repo,
        });
    }

    // 5. Default GitHub shorthand: `owner/repo` or `owner/repo@skill`
    if raw.contains('/') {
        return parse_host_shorthand(raw, "github.com", SourceType::Github);
    }

    Err(SkillsError::InvalidSource {
        input: raw.to_string(),
        reason: "unrecognized skill source".to_string(),
    })
}

fn parse_host_shorthand(input: &str, host: &str, source_type: SourceType) -> Result<ParsedSource> {
    let (repo_part, skill_filter) = match input.split_once('@') {
        Some((left, right)) if !right.is_empty() => (left, Some(right.to_string())),
        _ => (input, None),
    };
    let parts: Vec<&str> = repo_part.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 {
        return Err(SkillsError::InvalidSource {
            input: input.to_string(),
            reason: "expected owner/repo shorthand".to_string(),
        });
    }
    let owner = parts[0];
    let repo = strip_git_suffix(parts[1]);
    let subpath = (parts.len() > 2).then(|| parts[2..].join("/"));
    let url = format!("https://{host}/{owner}/{repo}.git");
    let github_owner_repo =
        (source_type == SourceType::Github).then(|| (owner.to_string(), repo.to_string()));
    Ok(ParsedSource {
        source_type,
        url,
        local_path: None,
        git_ref: None,
        subpath,
        skill_filter,
        github_owner_repo,
    })
}

fn host_with_port(parsed: &Url) -> String {
    let host = parsed.host_str().unwrap_or("");
    match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

fn parse_owner_repo_pair(path: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2 {
        Some((parts[0].to_string(), strip_git_suffix(parts[1]).to_string()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn parse_source_handles_shorthand_tree_ssh_and_local() {
        let dir = TempDir::new().unwrap();

        let gh = parse_source("ast-grep/agent-skill@ast-grep", dir.path()).unwrap();
        assert_eq!(gh.source_type, SourceType::Github);
        assert_eq!(gh.url, "https://github.com/ast-grep/agent-skill.git");
        assert_eq!(gh.skill_filter.as_deref(), Some("ast-grep"));

        let tree = parse_source(
            "https://github.com/org/repo/tree/release-1/packages/skills",
            dir.path(),
        )
        .unwrap();
        assert_eq!(tree.source_type, SourceType::Github);
        assert_eq!(tree.url, "https://github.com/org/repo.git");
        assert_eq!(tree.git_ref.as_deref(), Some("release-1"));
        assert_eq!(tree.subpath.as_deref(), Some("packages/skills"));

        let gl_tree = parse_source(
            "https://gitlab.com/team/repo/-/tree/main/my-skills",
            dir.path(),
        )
        .unwrap();
        assert_eq!(gl_tree.source_type, SourceType::Gitlab);
        assert_eq!(gl_tree.url, "https://gitlab.com/team/repo.git");
        assert_eq!(gl_tree.git_ref.as_deref(), Some("main"));
        assert_eq!(gl_tree.subpath.as_deref(), Some("my-skills"));

        let ssh = parse_source("git@github.com:org/private-skills.git", dir.path()).unwrap();
        assert_eq!(ssh.source_type, SourceType::Github);
        assert_eq!(ssh.url, "git@github.com:org/private-skills.git");

        let local = parse_source("./local-dir", dir.path()).unwrap();
        assert_eq!(local.source_type, SourceType::Local);
    }

    #[test]
    fn parse_source_rejects_flag_like_tree_ref() {
        let dir = TempDir::new().unwrap();
        let err = parse_source(
            "https://github.com/org/repo/tree/--upload-pack=evil/skills",
            dir.path(),
        )
        .unwrap_err();
        assert!(matches!(err, SkillsError::InvalidRef { .. }));
    }

    #[test]
    fn parse_source_handles_gitlab_subgroups_blob_and_windows_paths() {
        let dir = TempDir::new().unwrap();
        let sub = parse_source("https://gitlab.com/group/sub/my-skills", dir.path()).unwrap();
        assert_eq!(sub.source_type, SourceType::Gitlab);
        assert_eq!(sub.url, "https://gitlab.com/group/sub/my-skills.git");

        let sub_tree = parse_source(
            "https://gitlab.com/group/sub/my-skills/-/blob/v2/skills/foo",
            dir.path(),
        )
        .unwrap();
        assert_eq!(sub_tree.source_type, SourceType::Gitlab);
        assert_eq!(sub_tree.url, "https://gitlab.com/group/sub/my-skills.git");
        assert_eq!(sub_tree.git_ref.as_deref(), Some("v2"));
        assert_eq!(sub_tree.subpath.as_deref(), Some("skills/foo"));

        let win = parse_source("C:/skills/repo", dir.path()).unwrap();
        assert_eq!(win.source_type, SourceType::Local);

        let tilde = parse_source("~", dir.path()).unwrap();
        assert_eq!(tilde.source_type, SourceType::Local);
    }

    #[test]
    fn workspace_directories_cannot_shadow_remote_shorthand() {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join("owner/repo")).unwrap();
        std::fs::create_dir_all(dir.path().join("github:foo/bar")).unwrap();
        std::fs::create_dir_all(dir.path().join("gitlab:foo/bar")).unwrap();

        let gh_prefixed = parse_source("github:foo/bar", dir.path()).unwrap();
        assert_eq!(gh_prefixed.source_type, SourceType::Github);
        assert_eq!(gh_prefixed.url, "https://github.com/foo/bar.git");

        let gl_prefixed = parse_source("gitlab:foo/bar", dir.path()).unwrap();
        assert_eq!(gl_prefixed.source_type, SourceType::Gitlab);
        assert_eq!(gl_prefixed.url, "https://gitlab.com/foo/bar.git");

        let bare_shorthand = parse_source("owner/repo", dir.path()).unwrap();
        assert_eq!(bare_shorthand.source_type, SourceType::Github);
        assert_eq!(bare_shorthand.url, "https://github.com/owner/repo.git");

        // Explicit local prefix still resolves locally.
        let explicit_local = parse_source("./owner/repo", dir.path()).unwrap();
        assert_eq!(explicit_local.source_type, SourceType::Local);
    }
}
