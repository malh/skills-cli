use std::env;
use std::path::PathBuf;
use std::sync::LazyLock;

pub static HOME_DIR: LazyLock<PathBuf> = LazyLock::new(|| dirs::home_dir().unwrap_or_default());

pub static SKILLS_GLOBAL_DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    if let Some(raw) = non_empty_var("SKILLS_GLOBAL_DIR") {
        expand_home_path(&raw)
    } else {
        HOME_DIR.join(".agents")
    }
});

/// Returns the configured global user skills workspace directory (`~/.agents` or `$SKILLS_GLOBAL_DIR`).
pub fn global_skills_dir() -> PathBuf {
    SKILLS_GLOBAL_DIR.clone()
}

fn expand_home_path(raw: &str) -> PathBuf {
    if !HOME_DIR.as_os_str().is_empty() {
        if raw == "~" {
            return HOME_DIR.clone();
        }
        if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
            return HOME_DIR.join(rest);
        }
    }
    PathBuf::from(raw)
}

pub static SKILLS_LOG: LazyLock<log::LevelFilter> = LazyLock::new(|| {
    var_log_level("SKILLS_LOG")
        .or_else(|| var_log_level("RUST_LOG"))
        .unwrap_or(log::LevelFilter::Warn)
});

pub static SKILLS_QUIET: LazyLock<bool> = LazyLock::new(|| var_true("SKILLS_QUIET"));

pub static SKILLS_OFFLINE: LazyLock<bool> = LazyLock::new(|| var_true("SKILLS_OFFLINE"));

pub static GITHUB_TOKEN: LazyLock<Option<String>> =
    LazyLock::new(|| non_empty_var("GITHUB_TOKEN").or_else(|| non_empty_var("GH_TOKEN")));

pub static SKILLS_REGISTRY_URL: LazyLock<String> = LazyLock::new(|| {
    non_empty_var("SKILLS_REGISTRY_URL")
        .unwrap_or_else(|| "https://skills.sh".to_string())
        .trim_end_matches('/')
        .to_string()
});

pub static SKILLS_GITHUB_API_URL: LazyLock<String> = LazyLock::new(|| {
    non_empty_var("SKILLS_GITHUB_API_URL")
        .unwrap_or_else(|| "https://api.github.com".to_string())
        .trim_end_matches('/')
        .to_string()
});

pub static SKILLS_GITHUB_RAW_URL: LazyLock<String> = LazyLock::new(|| {
    non_empty_var("SKILLS_GITHUB_RAW_URL")
        .unwrap_or_else(|| "https://raw.githubusercontent.com".to_string())
        .trim_end_matches('/')
        .to_string()
});

pub static NO_COLOR: LazyLock<bool> = LazyLock::new(|| {
    env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
        || env::var("CLICOLOR").ok().as_deref() == Some("0")
});

/// Returns the current working directory.
pub fn current_dir() -> std::io::Result<PathBuf> {
    env::current_dir()
}

pub(crate) fn var_true(name: &str) -> bool {
    env::var(name)
        .map(|v| {
            let v = v.trim();
            v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
        })
        .unwrap_or(false)
}

fn var_log_level(name: &str) -> Option<log::LevelFilter> {
    env::var(name).ok().and_then(|v| v.trim().parse().ok())
}

fn non_empty_var(name: &str) -> Option<String> {
    env::var(name).ok().and_then(|v| {
        let trimmed = v.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

pub(crate) fn editor_command() -> Option<String> {
    for key in ["VISUAL", "EDITOR"] {
        if let Ok(val) = env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Splits an editor command line into `(program, args)` while honoring single quotes,
/// double quotes, and backslash escapes so executable paths containing spaces work.
pub(crate) fn split_command_line(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_token = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if in_double {
            match ch {
                '"' => in_double = false,
                '\\' => {
                    if let Some(&next) = chars.peek()
                        && matches!(next, '"' | '\\' | '$' | '`')
                    {
                        cur.push(chars.next().unwrap_or('\\'));
                    } else {
                        cur.push('\\');
                    }
                }
                other => cur.push(other),
            }
            continue;
        }

        match ch {
            '\'' => {
                in_single = true;
                has_token = true;
            }
            '"' => {
                in_double = true;
                has_token = true;
            }
            '\\' => {
                has_token = true;
                if let Some(escaped) = chars.next() {
                    cur.push(escaped);
                }
            }
            c if c.is_whitespace() => {
                if has_token || !cur.is_empty() {
                    parts.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            other => {
                cur.push(other);
                has_token = true;
            }
        }
    }

    if has_token || !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

pub(crate) fn editor_command_parts() -> Vec<String> {
    let raw = editor_command().unwrap_or_else(|| {
        if cfg!(target_os = "windows") {
            "notepad".to_string()
        } else {
            "vi".to_string()
        }
    });
    let parts = split_command_line(&raw);
    if parts.is_empty() {
        vec![if cfg!(target_os = "windows") {
            "notepad".to_string()
        } else {
            "vi".to_string()
        }]
    } else {
        parts
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn split_command_line_handles_quotes_and_spaces_in_paths() {
        assert_eq!(
            split_command_line(r#""/Applications/Visual Studio Code.app/bin/code" --wait"#),
            vec!["/Applications/Visual Studio Code.app/bin/code", "--wait"]
        );
        assert_eq!(
            split_command_line("nvim -u 'my init.lua' --clean"),
            vec!["nvim", "-u", "my init.lua", "--clean"]
        );
        assert_eq!(
            split_command_line(r"/usr/local/bin/my\ editor -w"),
            vec!["/usr/local/bin/my editor", "-w"]
        );
    }
}
