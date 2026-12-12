use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::{Command, Output};

use log::{debug, trace};

use crate::config::assert_safe_git_ref;
use crate::error::{Result, SkillsError};
use crate::source::ParsedSource;

pub(crate) fn is_full_commit_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn run_git<I, S>(cwd: Option<&Path>, args: I) -> Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<OsString> = args
        .into_iter()
        .map(|s| s.as_ref().to_os_string())
        .collect();
    trace!("git {:?}", args);
    let mut cmd = Command::new("git");
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.args(&args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never");

    cmd.output()
        .map_err(|e| SkillsError::io(format!("spawning git {args:?}"), e))
}

fn run_git_checked<I, S>(cwd: Option<&Path>, args: I, action: &str) -> Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = run_git(cwd, args)?;
    if !output.status.success() {
        return Err(git_error(action, &output));
    }
    Ok(output)
}

fn git_error(action: &str, output: &Output) -> SkillsError {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        format!("exit status {}", output.status)
    };
    SkillsError::Git {
        action: action.to_string(),
        detail,
    }
}

/// Resolves the latest commit SHA for a remote git URL and optional ref
/// using `git ls-remote` (fast, no clone required).
pub(crate) fn resolve_remote_commit(
    url: &str,
    git_ref: Option<&str>,
    github_owner_repo: Option<&(String, String)>,
) -> Result<Option<String>> {
    if let Some(r) = git_ref {
        assert_safe_git_ref(r)?;
        if is_full_commit_sha(r) {
            return Ok(Some(r.to_ascii_lowercase()));
        }
    }

    match ls_remote_once(url, git_ref) {
        Ok(commit) => Ok(commit),
        Err(primary_err) => {
            if let Some((owner, repo)) = github_owner_repo
                && url.starts_with("https://github.com/")
            {
                let ssh_url = format!("git@github.com:{owner}/{repo}.git");
                debug!("https ls-remote failed for {url}, retrying over SSH");
                if let Ok(commit) = ls_remote_once(&ssh_url, git_ref) {
                    return Ok(commit);
                }
            }
            Err(primary_err)
        }
    }
}

fn ls_remote_once(url: &str, git_ref: Option<&str>) -> Result<Option<String>> {
    let mut args = vec!["ls-remote".to_string(), "--".to_string(), url.to_string()];
    if let Some(r) = git_ref {
        args.push(format!("refs/heads/{r}"));
        args.push(format!("refs/tags/{r}^{{}}"));
        args.push(format!("refs/tags/{r}"));
        args.push(r.to_string());
    } else {
        args.push("HEAD".to_string());
    }

    let output = run_git_checked(None, &args, &format!("git ls-remote {url}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let entries: Vec<(String, &str)> = stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|line| {
            let mut split = line.split_whitespace();
            let sha = split.next()?.to_ascii_lowercase();
            let name = split.next()?;
            Some((sha, name))
        })
        .collect();

    if entries.is_empty() {
        return Ok(None);
    }

    if let Some(r) = git_ref {
        let peeled_tag = format!("refs/tags/{r}^{{}}");
        if let Some((sha, _)) = entries.iter().find(|(_, n)| *n == peeled_tag) {
            return Ok(Some(sha.clone()));
        }
        let branch = format!("refs/heads/{r}");
        if let Some((sha, _)) = entries.iter().find(|(_, n)| *n == branch) {
            return Ok(Some(sha.clone()));
        }
        let tag = format!("refs/tags/{r}");
        if let Some((sha, _)) = entries.iter().find(|(_, n)| *n == tag) {
            return Ok(Some(sha.clone()));
        }
        if let Some((sha, _)) = entries.iter().find(|(_, n)| *n == r) {
            return Ok(Some(sha.clone()));
        }
        return Ok(None);
    }

    if let Some((sha, _)) = entries.iter().find(|(_, n)| *n == "HEAD") {
        return Ok(Some(sha.clone()));
    }
    Ok(Some(entries[0].0.clone()))
}

/// If `dir` is inside a git repository, returns its current HEAD commit SHA.
pub(crate) fn get_local_git_head(dir: &Path) -> Option<String> {
    let output = run_git(Some(dir), ["rev-parse", "HEAD"]).ok()?;
    if !output.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&output.stdout)
        .trim()
        .to_ascii_lowercase();
    is_full_commit_sha(&sha).then_some(sha)
}

/// Clones `parsed` into `dest` and checks out `requested_ref` (branch, tag, or commit SHA).
/// Respects system git credentials (`GIT_TERMINAL_PROMPT=0`), falling back to `gh repo clone`
/// and SSH for private GitHub repositories.
pub(crate) fn clone_and_checkout(
    parsed: &ParsedSource,
    requested_ref: Option<&str>,
    dest: &Path,
) -> Result<Option<String>> {
    if let Some(r) = requested_ref {
        assert_safe_git_ref(r)?;
    }
    let is_file_url = parsed.url.starts_with("file://");
    debug!("cloning {} into {}", parsed.url, dest.display());

    if let Err(primary_err) = clone_url(&parsed.url, requested_ref, dest, is_file_url) {
        let _ = std::fs::remove_dir_all(dest);

        if let Some((owner, repo)) = &parsed.github_owner_repo {
            debug!("primary clone failed, trying `gh repo clone {owner}/{repo}`");
            if try_gh_clone(owner, repo, dest, requested_ref).is_ok() {
                return Ok(get_local_git_head(dest));
            }
            let _ = std::fs::remove_dir_all(dest);

            if !parsed.url.starts_with("git@") {
                let ssh_url = format!("git@github.com:{owner}/{repo}.git");
                debug!("gh clone failed, trying SSH clone {ssh_url}");
                if clone_url(&ssh_url, requested_ref, dest, false).is_ok() {
                    return Ok(get_local_git_head(dest));
                }
                let _ = std::fs::remove_dir_all(dest);
            }
        }
        return Err(primary_err);
    }

    Ok(get_local_git_head(dest))
}

fn clone_url(url: &str, requested_ref: Option<&str>, dest: &Path, is_file_url: bool) -> Result<()> {
    let action = format!("git clone {url}");
    match requested_ref {
        None => {
            let mut args: Vec<&OsStr> = vec![OsStr::new("clone"), OsStr::new("--quiet")];
            if !is_file_url {
                args.extend([OsStr::new("--depth"), OsStr::new("1")]);
            }
            args.extend([OsStr::new("--"), OsStr::new(url), dest.as_os_str()]);
            run_git_checked(None, args, &action)?;
            Ok(())
        }
        Some(r) if is_full_commit_sha(r) => {
            if !is_file_url {
                xx::file::mkdirp(dest)?;
                if try_shallow_fetch_sha(dest, url, r).is_ok() {
                    return Ok(());
                }
                let _ = std::fs::remove_dir_all(dest);
            }
            run_git_checked(
                None,
                [
                    OsStr::new("clone"),
                    OsStr::new("--quiet"),
                    OsStr::new("--"),
                    OsStr::new(url),
                    dest.as_os_str(),
                ],
                &action,
            )?;
            checkout_ref(dest, r)
        }
        Some(r) => {
            if !is_file_url {
                let shallow = run_git(
                    None,
                    [
                        OsStr::new("clone"),
                        OsStr::new("--quiet"),
                        OsStr::new("--depth"),
                        OsStr::new("1"),
                        OsStr::new("--branch"),
                        OsStr::new(r),
                        OsStr::new("--"),
                        OsStr::new(url),
                        dest.as_os_str(),
                    ],
                )?;
                if shallow.status.success() {
                    return Ok(());
                }
                let _ = std::fs::remove_dir_all(dest);
            }
            run_git_checked(
                None,
                [
                    OsStr::new("clone"),
                    OsStr::new("--quiet"),
                    OsStr::new("--"),
                    OsStr::new(url),
                    dest.as_os_str(),
                ],
                &action,
            )?;
            checkout_ref(dest, r)
        }
    }
}

fn try_shallow_fetch_sha(dest: &Path, url: &str, sha: &str) -> Result<()> {
    run_git_checked(Some(dest), ["init", "--quiet"], "git init")?;
    run_git_checked(
        Some(dest),
        ["remote", "add", "origin", url],
        "git remote add",
    )?;
    run_git_checked(
        Some(dest),
        ["fetch", "--quiet", "--depth", "1", "origin", "--", sha],
        "git fetch",
    )?;
    run_git_checked(
        Some(dest),
        ["checkout", "--quiet", "--detach", "FETCH_HEAD"],
        "git checkout",
    )?;
    Ok(())
}

fn checkout_ref(repo_dir: &Path, git_ref: &str) -> Result<()> {
    let co = run_git(Some(repo_dir), ["checkout", "--quiet", "--detach", git_ref])?;
    if co.status.success() {
        return Ok(());
    }
    let remote_ref = format!("origin/{git_ref}");
    let co_remote = run_git(
        Some(repo_dir),
        ["checkout", "--quiet", "--detach", &remote_ref],
    )?;
    if co_remote.status.success() {
        return Ok(());
    }
    Err(git_error(&format!("git checkout {git_ref}"), &co))
}

fn try_gh_clone(owner: &str, repo: &str, dest: &Path, requested_ref: Option<&str>) -> Result<()> {
    let slug = format!("{owner}/{repo}");
    let mut cmd = Command::new("gh");
    cmd.args([
        OsStr::new("repo"),
        OsStr::new("clone"),
        OsStr::new(&slug),
        dest.as_os_str(),
    ])
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GCM_INTERACTIVE", "never");
    if requested_ref.is_none() {
        cmd.args(["--", "--depth", "1"]);
    }
    let output = cmd
        .output()
        .map_err(|e| SkillsError::io("spawning gh repo clone", e))?;
    if !output.status.success() {
        return Err(git_error("gh repo clone", &output));
    }
    if let Some(r) = requested_ref {
        checkout_ref(dest, r)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    use super::*;
    use crate::source::SourceType;

    fn git_cmd(cwd: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(cwd)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("git must spawn");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn resolve_and_clone_handle_branches_annotated_tags_and_shas() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("upstream");
        fs::create_dir_all(&repo).unwrap();
        git_cmd(&repo, &["init", "-b", "main"]);
        fs::write(repo.join("README.md"), "v1\n").unwrap();
        git_cmd(&repo, &["add", "."]);
        git_cmd(&repo, &["commit", "-m", "init"]);
        let c1 = git_cmd(&repo, &["rev-parse", "HEAD"]);
        git_cmd(&repo, &["tag", "-a", "v1.0", "-m", "Release 1.0"]);

        fs::write(repo.join("README.md"), "v2\n").unwrap();
        git_cmd(&repo, &["add", "."]);
        git_cmd(&repo, &["commit", "-m", "second"]);
        let c2 = git_cmd(&repo, &["rev-parse", "HEAD"]);

        let url = format!("file://{}", repo.display());
        assert_eq!(
            resolve_remote_commit(&url, None, None).unwrap(),
            Some(c2.clone())
        );
        assert_eq!(
            resolve_remote_commit(&url, Some("main"), None).unwrap(),
            Some(c2)
        );
        // Annotated tag must resolve to peeled commit SHA, not tag object SHA.
        assert_eq!(
            resolve_remote_commit(&url, Some("v1.0"), None).unwrap(),
            Some(c1.clone())
        );
        assert_eq!(
            resolve_remote_commit(&url, Some(&c1), None).unwrap(),
            Some(c1.clone())
        );
        assert_eq!(
            resolve_remote_commit(&url, Some("does-not-exist"), None).unwrap(),
            None
        );

        let parsed = ParsedSource {
            source_type: SourceType::Git,
            url,
            local_path: None,
            git_ref: None,
            subpath: None,
            skill_filter: None,
            github_owner_repo: None,
        };
        let clone_dir = tmp.path().join("cloned");
        let checked_out = clone_and_checkout(&parsed, Some("v1.0"), &clone_dir).unwrap();
        assert_eq!(checked_out, Some(c1));
        assert_eq!(
            fs::read_to_string(clone_dir.join("README.md")).unwrap(),
            "v1\n"
        );
    }
}
