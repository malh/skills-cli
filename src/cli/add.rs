use std::collections::BTreeMap;
use std::process::ExitCode;

use usage_rs::{Args, RunWith};

use crate::cli::{RunContext, short_sha};
use crate::error::{Result, SkillsError};
use crate::operations::{AddRepoOptions, add_repo};
use crate::types::LinkActionKind;

/// Add a skill repository from git or a local directory.
#[derive(Debug, Args)]
#[usage(effect = "write")]
pub struct Add {
    /// Source repository (owner/repo, owner/repo@skill, git URL, tree URL, or local path)
    #[usage(value_name = "SOURCE")]
    pub source: String,

    /// Override the derived <reponame> folder name
    #[usage(short = 'n', long, value_name = "REPONAME")]
    pub name: Option<String>,

    /// Pin to a git branch, tag, or commit SHA
    #[usage(short = 'r', long = "ref", value_name = "REF")]
    pub git_ref: Option<String>,

    /// Install only specific skill name(s) from the repository
    #[usage(short = 's', long = "skill", value_name = "NAME")]
    pub skills: Vec<String>,

    /// Exclude skill names or glob patterns
    #[usage(long = "exclude", value_name = "PATTERN")]
    pub exclude: Vec<String>,

    /// Rename installed skills using <from=to> mappings
    #[usage(long = "rename", value_name = "FROM=TO")]
    pub rename: Vec<String>,

    /// Do not update symlinks in .agents/skills after installing
    #[usage(long = "no-link")]
    pub no_link: bool,
}

fn parse_rename_args(values: &[String]) -> Result<Option<BTreeMap<String, String>>> {
    if values.is_empty() {
        return Ok(None);
    }
    let mut out = BTreeMap::new();
    for item in values {
        let Some((from, to)) = item.split_once('=') else {
            return Err(SkillsError::InvalidRenameFlag {
                value: item.clone(),
            });
        };
        if from.is_empty() || to.is_empty() {
            return Err(SkillsError::InvalidRenameFlag {
                value: item.clone(),
            });
        }
        if out.insert(from.to_string(), to.to_string()).is_some() {
            return Err(SkillsError::DuplicateRenameFlag {
                from: from.to_string(),
            });
        }
    }
    Ok(Some(out))
}

impl RunWith<&RunContext> for Add {
    type Output = Result<ExitCode>;

    fn run_with(self, ctx: &RunContext) -> Self::Output {
        let rename = parse_rename_args(&self.rename)?;
        let res = add_repo(
            &ctx.cwd,
            &self.source,
            AddRepoOptions {
                name: self.name.as_deref(),
                git_ref: self.git_ref.as_deref(),
                skills: (!self.skills.is_empty()).then_some(self.skills),
                exclude: (!self.exclude.is_empty()).then_some(self.exclude),
                rename,
                no_link: self.no_link,
                default_store_dir: Some(ctx.scope.default_store_dir()),
                default_link_dir: Some(ctx.scope.default_link_dir()),
            },
        )?;
        if !ctx.quiet {
            println!(
                "Added {} ({}): {}",
                res.repo_name,
                short_sha(res.locked_repo.commit.as_deref()),
                res.installed_skills.join(", ")
            );
            if let Some(link_res) = res.link_result {
                for a in link_res
                    .actions
                    .iter()
                    .filter(|a| a.action != LinkActionKind::Unchanged)
                {
                    println!(
                        "  link [{}] {} -> {}",
                        a.action, a.link_name, a.relative_target
                    );
                }
            }
        }
        Ok(ExitCode::SUCCESS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rename_args_rejects_duplicate_source_keys() {
        let err = parse_rename_args(&["a=x".to_string(), "a=y".to_string()]).unwrap_err();
        assert!(err.to_string().contains("Duplicate --rename"));
    }
}
