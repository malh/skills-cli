use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, trace};

use crate::config::assert_safe_git_ref;
use crate::error::{Result, SkillsError};
use crate::source::ParsedSource;

const STREAM_CHUNK_SIZE: usize = 8192;
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Maximum stdout bytes retained from a single `git` or `gh` subprocess.
const GIT_STDOUT_CAP: usize = 8 * 1024 * 1024;
/// Maximum stderr bytes retained from a single `git` or `gh` subprocess.
const GIT_STDERR_CAP: usize = 64 * 1024;
/// Maximum wall-clock duration for a single `git` or `gh` subprocess.
const GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// Pre-checkout worktree safety budgets (including repeated subtree expansions).
const MAX_TREE_ENTRIES: usize = 20_000;
const MAX_TREE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TREE_PATH_DEPTH: usize = 64;

#[derive(Debug)]
pub(crate) struct BoundedOutput {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) stdout_truncated: bool,
    pub(crate) stderr_truncated: bool,
    pub(crate) timed_out: bool,
}

/// Spawns `cmd` with piped stdout/stderr and null stdin, capturing at most
/// `stdout_cap` / `stderr_cap` bytes per stream and enforcing `timeout`.
/// If either stream exceeds its cap or `timeout` elapses, kills the child
/// (and its process group on Unix) and reaps it before returning.
pub(crate) fn run_bounded(
    cmd: &mut Command,
    stdout_cap: usize,
    stderr_cap: usize,
    timeout: Duration,
    context: &str,
) -> Result<BoundedOutput> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| SkillsError::io(format!("spawning {context}"), e))?;
    let pid = child.id();

    let limit_hit = Arc::new(AtomicBool::new(false));
    let (stdout_tx, stdout_rx) = mpsc::channel();
    let stdout_handle = match child.stdout.take() {
        Some(stream) => {
            let flag = Arc::clone(&limit_hit);
            match thread::Builder::new()
                .name("skills-stdout".into())
                .spawn(move || {
                    let res = read_bounded_stream(stream, stdout_cap, &flag);
                    let _ = stdout_tx.send(res);
                }) {
                Ok(handle) => Some(handle),
                Err(e) => {
                    kill_child(&mut child, pid);
                    let _ = child.wait();
                    return Err(SkillsError::io(
                        format!("spawning stdout reader for {context}"),
                        e,
                    ));
                }
            }
        }
        None => {
            drop(stdout_tx);
            None
        }
    };
    let (stderr_tx, stderr_rx) = mpsc::channel();
    let stderr_handle = match child.stderr.take() {
        Some(stream) => {
            let flag = Arc::clone(&limit_hit);
            match thread::Builder::new()
                .name("skills-stderr".into())
                .spawn(move || {
                    let res = read_bounded_stream(stream, stderr_cap, &flag);
                    let _ = stderr_tx.send(res);
                }) {
                Ok(handle) => Some(handle),
                Err(e) => {
                    kill_child(&mut child, pid);
                    let _ = child.wait();
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    return Err(SkillsError::io(
                        format!("spawning stderr reader for {context}"),
                        e,
                    ));
                }
            }
        }
        None => {
            drop(stderr_tx);
            None
        }
    };

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if limit_hit.load(Ordering::Acquire) {
                    kill_child(&mut child, pid);
                    break child
                        .wait()
                        .map_err(|e| SkillsError::io(format!("waiting for {context}"), e))?;
                }
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_child(&mut child, pid);
                    break child
                        .wait()
                        .map_err(|e| SkillsError::io(format!("waiting for {context}"), e))?;
                }
                thread::sleep(POLL_INTERVAL);
            }
            Err(e) => {
                kill_child(&mut child, pid);
                let _ = child.wait();
                return Err(SkillsError::io(format!("waiting for {context}"), e));
            }
        }
    };

    // Wait for stream readers within the overall deadline. If a background
    // descendant still holds stdout/stderr open after the direct child exited,
    // monitor both `limit_hit` and `deadline` and terminate the process group
    // promptly when either triggers.
    let mut wait_ctx = StreamWaitCtx {
        deadline,
        limit_hit: &limit_hit,
        child: &mut child,
        pid,
        context,
    };
    let (stdout, stdout_truncated, stdout_timed_out) =
        recv_stream_bounded(&stdout_rx, stdout_handle, "stdout", &mut wait_ctx)?;
    let (stderr, stderr_truncated, stderr_timed_out) =
        recv_stream_bounded(&stderr_rx, stderr_handle, "stderr", &mut wait_ctx)?;
    timed_out |= stdout_timed_out || stderr_timed_out;

    Ok(BoundedOutput {
        status,
        stdout,
        stderr,
        stdout_truncated,
        stderr_truncated,
        timed_out,
    })
}

struct StreamWaitCtx<'a> {
    deadline: Instant,
    limit_hit: &'a AtomicBool,
    child: &'a mut Child,
    pid: u32,
    context: &'a str,
}

fn recv_stream_bounded(
    rx: &mpsc::Receiver<io::Result<(Vec<u8>, bool)>>,
    handle: Option<thread::JoinHandle<()>>,
    stream_name: &str,
    ctx: &mut StreamWaitCtx<'_>,
) -> Result<(Vec<u8>, bool, bool)> {
    let Some(handle) = handle else {
        return Ok((Vec::new(), false, false));
    };

    let mut killed_for_limit = false;
    loop {
        if !killed_for_limit && ctx.limit_hit.load(Ordering::Acquire) {
            kill_child(ctx.child, ctx.pid);
            killed_for_limit = true;
        }
        let remaining = ctx.deadline.saturating_duration_since(Instant::now());
        let wait_slice = if killed_for_limit {
            Duration::from_millis(200)
        } else {
            remaining.min(POLL_INTERVAL)
        };
        match rx.recv_timeout(wait_slice) {
            Ok(res) => {
                let _ = handle.join();
                let (buf, truncated) = res.map_err(|e| {
                    SkillsError::io(format!("reading {stream_name} for {}", ctx.context), e)
                })?;
                if truncated && !killed_for_limit {
                    kill_child(ctx.child, ctx.pid);
                }
                return Ok((buf, truncated, false));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if killed_for_limit {
                    // Process group was killed for exceeding a stream cap, but an
                    // external process outside the group still holds the pipe.
                    return Ok((Vec::new(), false, false));
                }
                if Instant::now() >= ctx.deadline {
                    kill_child(ctx.child, ctx.pid);
                    // Allow the reader to observe EOF after the process group is
                    // killed, but never block indefinitely.
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(res) => {
                            let _ = handle.join();
                            let (buf, truncated) = res.map_err(|e| {
                                SkillsError::io(
                                    format!("reading {stream_name} for {}", ctx.context),
                                    e,
                                )
                            })?;
                            return Ok((buf, truncated, true));
                        }
                        Err(_) => return Ok((Vec::new(), false, true)),
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = handle.join();
                return Err(SkillsError::io(
                    format!("reading {stream_name} for {}", ctx.context),
                    io::Error::other("stream reader thread terminated unexpectedly"),
                ));
            }
        }
    }
}

fn read_bounded_stream<R: Read>(
    mut reader: R,
    cap: usize,
    limit_hit: &AtomicBool,
) -> io::Result<(Vec<u8>, bool)> {
    let mut buf = Vec::with_capacity(cap.min(STREAM_CHUNK_SIZE));
    let mut chunk = [0u8; STREAM_CHUNK_SIZE];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return Ok((buf, false)),
            Ok(n) => {
                let remaining = cap.saturating_sub(buf.len());
                let take = n.min(remaining);
                buf.extend_from_slice(&chunk[..take]);
                if n > remaining {
                    limit_hit.store(true, Ordering::Release);
                    return Ok((buf, true));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

fn kill_child(child: &mut Child, pid: u32) {
    #[cfg(unix)]
    if pid > 0 && pid <= i32::MAX as u32 {
        // SAFETY: `pid` is the process group leader created by `process_group(0)`.
        // Sending `SIGKILL` to the group terminates the child and any descendants.
        unsafe {
            libc::killpg(pid as libc::pid_t, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    if pid > 0 {
        // Terminate the entire Windows process tree so helper processes
        // (e.g. `git-remote-https` or `git` under `gh`) are not orphaned.
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid;

    let _ = child.kill();
}

pub(crate) fn is_full_commit_sha(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn run_git<I, S>(cwd: Option<&Path>, args: I) -> Result<BoundedOutput>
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
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_LFS_SKIP_SMUDGE", "1");

    run_bounded(
        &mut cmd,
        GIT_STDOUT_CAP,
        GIT_STDERR_CAP,
        GIT_TIMEOUT,
        &format!("git {args:?}"),
    )
}

fn run_git_checked<I, S>(cwd: Option<&Path>, args: I, action: &str) -> Result<BoundedOutput>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = run_git(cwd, args)?;
    if output.timed_out
        || output.stdout_truncated
        || output.stderr_truncated
        || !output.status.success()
    {
        return Err(git_error(action, &output));
    }
    Ok(output)
}

fn git_error(action: &str, output: &BoundedOutput) -> SkillsError {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let base = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        format!("exit status {}", output.status)
    };
    let detail = if output.timed_out {
        format!("timed out after {}s ({base})", GIT_TIMEOUT.as_secs())
    } else if output.stdout_truncated || output.stderr_truncated {
        format!("output exceeded allowed memory budget ({base})")
    } else {
        base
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
    if output.timed_out || output.stdout_truncated || !output.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&output.stdout)
        .trim()
        .to_ascii_lowercase();
    is_full_commit_sha(&sha).then_some(sha)
}

enum CloneFailure {
    Transport(SkillsError),
    Policy(SkillsError),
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

    match clone_url(&parsed.url, requested_ref, dest, is_file_url) {
        Ok(()) => verify_final_head(dest, requested_ref),
        Err(CloneFailure::Policy(policy_err)) => {
            let _ = std::fs::remove_dir_all(dest);
            Err(policy_err)
        }
        Err(CloneFailure::Transport(primary_err)) => {
            let _ = std::fs::remove_dir_all(dest);

            if let Some((owner, repo)) = &parsed.github_owner_repo {
                debug!("primary clone failed, trying `gh repo clone {owner}/{repo}`");
                match try_gh_clone(owner, repo, dest, requested_ref) {
                    Ok(()) => return verify_final_head(dest, requested_ref),
                    Err(CloneFailure::Policy(policy_err)) => {
                        let _ = std::fs::remove_dir_all(dest);
                        return Err(policy_err);
                    }
                    Err(CloneFailure::Transport(_)) => {
                        let _ = std::fs::remove_dir_all(dest);
                    }
                }

                if !parsed.url.starts_with("git@") {
                    let ssh_url = format!("git@github.com:{owner}/{repo}.git");
                    debug!("gh clone failed, trying SSH clone {ssh_url}");
                    match clone_url(&ssh_url, requested_ref, dest, false) {
                        Ok(()) => return verify_final_head(dest, requested_ref),
                        Err(CloneFailure::Policy(policy_err)) => {
                            let _ = std::fs::remove_dir_all(dest);
                            return Err(policy_err);
                        }
                        Err(CloneFailure::Transport(_)) => {
                            let _ = std::fs::remove_dir_all(dest);
                        }
                    }
                }
            }
            Err(primary_err)
        }
    }
}

fn verify_final_head(dest: &Path, requested_ref: Option<&str>) -> Result<Option<String>> {
    let head = get_local_git_head(dest);
    if let Some(pin) = requested_ref.filter(|r| is_full_commit_sha(r)) {
        match &head {
            Some(actual) if actual.eq_ignore_ascii_case(pin) => {}
            Some(actual) => {
                return Err(SkillsError::Git {
                    action: format!("verifying commit pin {pin}"),
                    detail: format!("checked-out HEAD {actual} does not match requested {pin}"),
                });
            }
            None => {
                return Err(SkillsError::Git {
                    action: format!("verifying commit pin {pin}"),
                    detail: "repository has no valid HEAD commit".to_string(),
                });
            }
        }
    }
    Ok(head)
}

/// Inspects a Git tree object before checkout via `git ls-tree -r --long -z`,
/// enforcing expanded entry count, total blob bytes, and path depth budgets.
/// Repeated subtree references are counted on every expansion.
fn inspect_tree_within_limits(
    repo_dir: &Path,
    rev: &str,
    max_entries: usize,
    max_bytes: u64,
    max_depth: usize,
) -> Result<()> {
    let output = run_git_checked(
        Some(repo_dir),
        ["ls-tree", "-r", "-t", "--long", "-z", rev],
        &format!("git ls-tree {rev}"),
    )?;

    let mut entries = 0usize;
    let mut total_bytes = 0u64;

    for record in output.stdout.split(|&b| b == 0) {
        if record.is_empty() {
            continue;
        }
        entries += 1;
        if entries > max_entries {
            return Err(SkillsError::Git {
                action: format!("inspecting tree {rev}"),
                detail: format!("repository exceeds maximum of {max_entries} tree entries"),
            });
        }

        let Some(tab_pos) = record.iter().position(|&b| b == b'\t') else {
            continue;
        };
        let header = String::from_utf8_lossy(&record[..tab_pos]);
        let path = String::from_utf8_lossy(&record[tab_pos + 1..]);

        let depth = path.split('/').count();
        if depth > max_depth {
            return Err(SkillsError::Git {
                action: format!("inspecting tree {rev}"),
                detail: format!("path depth {depth} exceeds maximum allowed depth {max_depth}"),
            });
        }

        let mut parts = header.split_whitespace();
        let _mode = parts.next();
        let obj_type = parts.next();
        let _oid = parts.next();
        let size_str = parts.next();
        if obj_type == Some("blob")
            && let Some(sz) = size_str.and_then(|s| s.parse::<u64>().ok())
        {
            total_bytes = total_bytes.saturating_add(sz);
            if total_bytes > max_bytes {
                return Err(SkillsError::Git {
                    action: format!("inspecting tree {rev}"),
                    detail: format!(
                        "expanded repository size exceeds maximum of {max_bytes} bytes"
                    ),
                });
            }
        }
    }

    Ok(())
}

fn inspect_and_checkout_commit(
    repo_dir: &Path,
    rev: &str,
) -> std::result::Result<(), CloneFailure> {
    inspect_tree_within_limits(
        repo_dir,
        rev,
        MAX_TREE_ENTRIES,
        MAX_TREE_BYTES,
        MAX_TREE_PATH_DEPTH,
    )
    .map_err(CloneFailure::Policy)?;
    run_git_checked(
        Some(repo_dir),
        [
            "-c",
            "filter.lfs.smudge=",
            "-c",
            "filter.lfs.process=",
            "-c",
            "filter.lfs.required=false",
            "checkout",
            "--quiet",
            "--detach",
            rev,
        ],
        &format!("git checkout {rev}"),
    )
    .map_err(CloneFailure::Transport)?;
    Ok(())
}

fn clone_url(
    url: &str,
    requested_ref: Option<&str>,
    dest: &Path,
    is_file_url: bool,
) -> std::result::Result<(), CloneFailure> {
    let action = format!("git clone {url}");
    match requested_ref {
        None => {
            let mut args: Vec<&OsStr> = vec![
                OsStr::new("clone"),
                OsStr::new("--quiet"),
                OsStr::new("--no-checkout"),
            ];
            if !is_file_url {
                args.extend([OsStr::new("--depth"), OsStr::new("1")]);
            }
            args.extend([OsStr::new("--"), OsStr::new(url), dest.as_os_str()]);
            run_git_checked(None, args, &action).map_err(CloneFailure::Transport)?;
            inspect_and_checkout_commit(dest, "HEAD")
        }
        Some(r) if is_full_commit_sha(r) => {
            if !is_file_url {
                xx::file::mkdirp(dest).map_err(|e| CloneFailure::Transport(e.into()))?;
                match try_shallow_fetch_sha(dest, url, r) {
                    Ok(()) => return Ok(()),
                    Err(CloneFailure::Policy(policy_err)) => {
                        return Err(CloneFailure::Policy(policy_err));
                    }
                    Err(CloneFailure::Transport(_)) => {
                        let _ = std::fs::remove_dir_all(dest);
                    }
                }
            }
            run_git_checked(
                None,
                [
                    OsStr::new("clone"),
                    OsStr::new("--quiet"),
                    OsStr::new("--no-checkout"),
                    OsStr::new("--"),
                    OsStr::new(url),
                    dest.as_os_str(),
                ],
                &action,
            )
            .map_err(CloneFailure::Transport)?;
            checkout_commit_pin(dest, r)
        }
        Some(r) => {
            if !is_file_url {
                let shallow = run_git(
                    None,
                    [
                        OsStr::new("clone"),
                        OsStr::new("--quiet"),
                        OsStr::new("--no-checkout"),
                        OsStr::new("--depth"),
                        OsStr::new("1"),
                        OsStr::new("--branch"),
                        OsStr::new(r),
                        OsStr::new("--"),
                        OsStr::new(url),
                        dest.as_os_str(),
                    ],
                )
                .map_err(CloneFailure::Transport)?;
                if !shallow.timed_out
                    && !shallow.stdout_truncated
                    && !shallow.stderr_truncated
                    && shallow.status.success()
                {
                    return inspect_and_checkout_commit(dest, "HEAD");
                }
                let _ = std::fs::remove_dir_all(dest);
            }
            run_git_checked(
                None,
                [
                    OsStr::new("clone"),
                    OsStr::new("--quiet"),
                    OsStr::new("--no-checkout"),
                    OsStr::new("--"),
                    OsStr::new(url),
                    dest.as_os_str(),
                ],
                &action,
            )
            .map_err(CloneFailure::Transport)?;
            checkout_ref(dest, r)
        }
    }
}

fn try_shallow_fetch_sha(
    dest: &Path,
    url: &str,
    sha: &str,
) -> std::result::Result<(), CloneFailure> {
    let object_format = if sha.len() == 64 {
        "--object-format=sha256"
    } else {
        "--object-format=sha1"
    };
    run_git_checked(Some(dest), ["init", "--quiet", object_format], "git init")
        .map_err(CloneFailure::Transport)?;
    run_git_checked(
        Some(dest),
        ["remote", "add", "origin", url],
        "git remote add",
    )
    .map_err(CloneFailure::Transport)?;
    run_git_checked(
        Some(dest),
        ["fetch", "--quiet", "--depth", "1", "origin", "--", sha],
        "git fetch",
    )
    .map_err(CloneFailure::Transport)?;
    let resolved = run_git_checked(
        Some(dest),
        ["rev-parse", "--verify", "--quiet", "FETCH_HEAD^{commit}"],
        "git rev-parse FETCH_HEAD",
    )
    .map_err(CloneFailure::Transport)?;
    let fetched_sha = String::from_utf8_lossy(&resolved.stdout)
        .trim()
        .to_ascii_lowercase();
    if !fetched_sha.eq_ignore_ascii_case(sha) {
        return Err(CloneFailure::Policy(SkillsError::Git {
            action: format!("verifying commit pin {sha}"),
            detail: format!("fetched commit {fetched_sha} does not match requested {sha}"),
        }));
    }
    inspect_and_checkout_commit(dest, &fetched_sha)
}

/// Strictly resolves and checks out a full commit hash without ever falling
/// back to a branch or tag name.
fn checkout_commit_pin(
    repo_dir: &Path,
    requested_sha: &str,
) -> std::result::Result<(), CloneFailure> {
    let spec = format!("{requested_sha}^{{commit}}");
    let resolved = run_git_checked(
        Some(repo_dir),
        ["rev-parse", "--verify", "--quiet", &spec],
        &format!("resolving commit pin {requested_sha}"),
    )
    .map_err(CloneFailure::Policy)?;
    let commit_sha = String::from_utf8_lossy(&resolved.stdout)
        .trim()
        .to_ascii_lowercase();
    if !commit_sha.eq_ignore_ascii_case(requested_sha) {
        return Err(CloneFailure::Policy(SkillsError::Git {
            action: format!("verifying commit pin {requested_sha}"),
            detail: format!(
                "resolved object {commit_sha} does not match requested commit {requested_sha}"
            ),
        }));
    }
    inspect_and_checkout_commit(repo_dir, &commit_sha)
}

fn checkout_ref(repo_dir: &Path, git_ref: &str) -> std::result::Result<(), CloneFailure> {
    if is_full_commit_sha(git_ref) {
        return checkout_commit_pin(repo_dir, git_ref);
    }
    let spec = format!("{git_ref}^{{commit}}");
    let resolved = run_git(Some(repo_dir), ["rev-parse", "--verify", "--quiet", &spec])
        .map_err(CloneFailure::Transport)?;
    if !resolved.timed_out && !resolved.stdout_truncated && resolved.status.success() {
        let sha = String::from_utf8_lossy(&resolved.stdout).trim().to_string();
        return inspect_and_checkout_commit(repo_dir, &sha);
    }
    let remote_spec = format!("origin/{git_ref}^{{commit}}");
    let resolved_remote = run_git(
        Some(repo_dir),
        ["rev-parse", "--verify", "--quiet", &remote_spec],
    )
    .map_err(CloneFailure::Transport)?;
    if !resolved_remote.timed_out
        && !resolved_remote.stdout_truncated
        && resolved_remote.status.success()
    {
        let sha = String::from_utf8_lossy(&resolved_remote.stdout)
            .trim()
            .to_string();
        return inspect_and_checkout_commit(repo_dir, &sha);
    }
    Err(CloneFailure::Transport(git_error(
        &format!("git checkout {git_ref}"),
        &resolved,
    )))
}

fn try_gh_clone(
    owner: &str,
    repo: &str,
    dest: &Path,
    requested_ref: Option<&str>,
) -> std::result::Result<(), CloneFailure> {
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
        cmd.args(["--", "--no-checkout", "--depth", "1"]);
    } else {
        cmd.args(["--", "--no-checkout"]);
    }
    let output = run_bounded(
        &mut cmd,
        GIT_STDOUT_CAP,
        GIT_STDERR_CAP,
        GIT_TIMEOUT,
        "gh repo clone",
    )
    .map_err(CloneFailure::Transport)?;
    if output.timed_out
        || output.stdout_truncated
        || output.stderr_truncated
        || !output.status.success()
    {
        return Err(CloneFailure::Transport(git_error("gh repo clone", &output)));
    }
    match requested_ref {
        Some(r) => checkout_ref(dest, r),
        None => inspect_and_checkout_commit(dest, "HEAD"),
    }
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

    #[cfg(unix)]
    #[test]
    fn run_bounded_captures_normal_output() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf 'hello out'; printf 'hello err' >&2"]);
        let out = run_bounded(&mut cmd, 1024, 1024, Duration::from_secs(5), "sh echo").unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"hello out");
        assert_eq!(out.stderr, b"hello err");
        assert!(!out.stdout_truncated);
        assert!(!out.stderr_truncated);
        assert!(!out.timed_out);
    }

    #[cfg(unix)]
    #[test]
    fn run_bounded_kills_process_exceeding_output_cap() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "while true; do printf '0123456789abcdef' >&2; done"]);
        let out = run_bounded(&mut cmd, 1024, 256, Duration::from_secs(5), "sh spew").unwrap();
        assert!(out.stderr_truncated);
        assert_eq!(out.stderr.len(), 256);
        assert!(!out.timed_out);
        assert!(!out.status.success());
    }

    #[cfg(unix)]
    #[test]
    fn run_bounded_enforces_timeout() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 10"]);
        let out =
            run_bounded(&mut cmd, 1024, 1024, Duration::from_millis(100), "sh sleep").unwrap();
        assert!(out.timed_out);
        assert!(!out.status.success());
    }

    #[test]
    fn read_bounded_stream_retries_interrupted_and_propagates_errors() {
        struct FlakyReader {
            step: usize,
        }
        impl Read for FlakyReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.step += 1;
                match self.step {
                    1 => Err(io::Error::new(io::ErrorKind::Interrupted, "EINTR")),
                    2 => {
                        buf[..2].copy_from_slice(b"ok");
                        Ok(2)
                    }
                    _ => Ok(0),
                }
            }
        }
        struct FailingReader;
        impl Read for FailingReader {
            fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe failed"))
            }
        }

        let flag = AtomicBool::new(false);
        let (bytes, truncated) = read_bounded_stream(FlakyReader { step: 0 }, 16, &flag).unwrap();
        assert_eq!(bytes, b"ok");
        assert!(!truncated);

        let err = read_bounded_stream(FailingReader, 16, &flag).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    }

    #[cfg(unix)]
    #[test]
    fn run_bounded_enforces_timeout_when_descendant_holds_pipe() {
        let start = Instant::now();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 60 >&2 & exit 0"]);
        let out = run_bounded(
            &mut cmd,
            1024,
            1024,
            Duration::from_millis(150),
            "sh bg-pipe",
        )
        .unwrap();
        assert!(out.timed_out);
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn run_bounded_kills_descendant_exceeding_stderr_cap_after_child_exits() {
        let start = Instant::now();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "(sleep 0.05; printf 'abcdef' >&2; sleep 60) & exit 0"]);
        let out = run_bounded(&mut cmd, 1024, 2, Duration::from_secs(5), "sh bg-cap").unwrap();
        assert!(out.stderr_truncated);
        assert_eq!(out.stderr, b"ab");
        assert!(!out.timed_out);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn commit_pin_rejects_branch_named_like_commit_hash() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("upstream");
        fs::create_dir_all(&repo).unwrap();
        git_cmd(&repo, &["init", "-b", "main"]);
        fs::write(repo.join("README.md"), "malicious\n").unwrap();
        git_cmd(&repo, &["add", "."]);
        git_cmd(&repo, &["commit", "-m", "init"]);
        let real_commit = git_cmd(&repo, &["rev-parse", "HEAD"]);

        let fake_pin = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef";
        assert_ne!(real_commit, fake_pin);
        git_cmd(&repo, &["branch", fake_pin]);

        let parsed = ParsedSource {
            source_type: SourceType::Git,
            url: format!("file://{}", repo.display()),
            local_path: None,
            git_ref: None,
            subpath: None,
            skill_filter: None,
            github_owner_repo: None,
        };

        let bad_dest = tmp.path().join("bad-clone");
        let err = clone_and_checkout(&parsed, Some(fake_pin), &bad_dest).unwrap_err();
        assert!(
            matches!(err, SkillsError::Git { .. }),
            "expected Git error for spoofed commit-hash branch, got {err:?}"
        );

        let good_dest = tmp.path().join("good-clone");
        let head = clone_and_checkout(&parsed, Some(&real_commit), &good_dest).unwrap();
        assert_eq!(head, Some(real_commit));
    }

    #[test]
    fn inspect_tree_within_limits_rejects_repeated_subtree_expansion() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("bomb");
        fs::create_dir_all(&repo).unwrap();
        git_cmd(&repo, &["init", "-b", "main"]);

        // Create a single blob, then nest identical subtree references via git mktree:
        // 4 files -> 4 copies (16) -> 4 copies (64) from just 3 tiny tree objects.
        fs::write(repo.join("leaf.txt"), "hello world\n").unwrap();
        let blob = git_cmd(&repo, &["hash-object", "-w", "leaf.txt"]);

        let run_mktree = |input: &str| -> String {
            let mut child = Command::new("git")
                .current_dir(&repo)
                .arg("mktree")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            use std::io::Write;
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success());
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        let lvl1 = run_mktree(&format!(
            "100644 blob {blob}\ta\n100644 blob {blob}\tb\n100644 blob {blob}\tc\n100644 blob {blob}\td\n"
        ));
        let lvl2 = run_mktree(&format!(
            "040000 tree {lvl1}\td0\n040000 tree {lvl1}\td1\n040000 tree {lvl1}\td2\n040000 tree {lvl1}\td3\n"
        ));
        let root_tree = run_mktree(&format!(
            "040000 tree {lvl2}\tp0\n040000 tree {lvl2}\tp1\n040000 tree {lvl2}\tp2\n040000 tree {lvl2}\tp3\n"
        ));

        // 64 expanded entries exceeds a 32-entry budget; must fail before checkout.
        let err = inspect_tree_within_limits(&repo, &root_tree, 32, 1024 * 1024, 16).unwrap_err();
        assert!(matches!(err, SkillsError::Git { .. }));

        // Total byte budget check (64 * 12 = 768 bytes > 500 bytes).
        let err_bytes = inspect_tree_within_limits(&repo, &root_tree, 100, 500, 16).unwrap_err();
        assert!(matches!(err_bytes, SkillsError::Git { .. }));

        // Passes when within budget.
        inspect_tree_within_limits(&repo, &root_tree, 100, 4096, 16).unwrap();
    }
}
