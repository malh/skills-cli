use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rat_menu::menubar::MenubarState;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::ListState;
use ratatui_markdown::theme::{Generation, RichTextTheme};
use strum::{AsRefStr, Display, VariantArray};

use crate::config::{assert_safe_git_ref, assert_safe_name, derive_repo_name};
use crate::env;
use crate::error::SkillsError;
use crate::mise::MiseIntegrationMode;
use crate::search::{
    DEFAULT_SEARCH_LIMIT, MAX_FEED_LIMIT, MIN_SEARCH_QUERY_LEN, annotate_installed_scopes,
};
use crate::source::{SourceType, parse_source};
use crate::store::compile_exclude_set;
use crate::types::{
    BrowseFeed, CheckReport, InstallScope, RepoCheckStatus, RepoConfig, SearchResult, SearchSource,
    SearchWarning, SkillHealth, SkillPreview, SkillStatusEntry,
};

use super::TuiOptions;
use super::markdown::{
    DocCodeBlock, DocHeading, ParsedSkillDoc, highlight_lines_for_search, parse_skill_doc,
    render_numbered_file_with_metadata, render_skill_doc_with_metadata,
};
use super::theme::Theme;
use super::worker::{
    AddRepoJob, EditRepoJob, ErrorRecord, InitJob, ModalFailureTarget, WorkerEvent, WorkerHandle,
    WorkerOutcome, WorkerRequest, WorkspaceSnapshot, collect_snapshot_for_scope, spawn_worker,
};

pub(crate) const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const DISCOVER_DEBOUNCE: Duration = Duration::from_millis(280);
const MAX_PREVIEW_FILE_BYTES: u64 = 256 * 1024;
const MAX_PACKAGE_FILES: usize = 512;
const IGNORED_PACKAGE_DIRS: &[&str] = &[".git", "__pycache__", "__pypackages__", "node_modules"];
const IGNORED_PACKAGE_FILES: &[&str] = &[".DS_Store"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Display, AsRefStr)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum ActiveView {
    #[default]
    Installed,
    Discover,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Display, AsRefStr)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum PaneFocus {
    #[default]
    Tree,
    Preview,
}

impl PaneFocus {
    pub(crate) const fn toggle(self) -> Self {
        match self {
            Self::Tree => Self::Preview,
            Self::Preview => Self::Tree,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Display, AsRefStr)]
pub(crate) enum QuickFilter {
    #[default]
    All,
    Issues,
    Updates,
}

impl QuickFilter {
    pub(crate) const ALL: &[Self] = &[Self::All, Self::Issues, Self::Updates];

    pub(crate) const fn next(self) -> Self {
        match self {
            Self::All => Self::Issues,
            Self::Issues => Self::Updates,
            Self::Updates => Self::All,
        }
    }

    pub(crate) const fn prev(self) -> Self {
        match self {
            Self::All => Self::Updates,
            Self::Issues => Self::All,
            Self::Updates => Self::Issues,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct TextInput {
    pub(crate) value: String,
    pub(crate) cursor: usize,
}

impl TextInput {
    pub(crate) fn with_value(val: impl Into<String>) -> Self {
        let value = val.into();
        let cursor = value.len();
        Self { value, cursor }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.value.clear();
        self.cursor = 0;
    }
    pub(crate) fn insert_char(&mut self, ch: char) {
        self.value.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
    }

    pub(crate) fn backspace(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        if let Some((prev_idx, _)) = self.value[..self.cursor].char_indices().next_back() {
            self.value.drain(prev_idx..self.cursor);
            self.cursor = prev_idx;
            true
        } else {
            false
        }
    }

    pub(crate) fn delete_char(&mut self) -> bool {
        if self.cursor >= self.value.len() {
            return false;
        }
        if let Some(ch) = self.value[self.cursor..].chars().next() {
            self.value.drain(self.cursor..self.cursor + ch.len_utf8());
            true
        } else {
            false
        }
    }

    pub(crate) fn move_left(&mut self) {
        if self.cursor > 0
            && let Some((prev_idx, _)) = self.value[..self.cursor].char_indices().next_back()
        {
            self.cursor = prev_idx;
        }
    }

    pub(crate) fn move_right(&mut self) {
        if self.cursor < self.value.len()
            && let Some(ch) = self.value[self.cursor..].chars().next()
        {
            self.cursor += ch.len_utf8();
        }
    }

    pub(crate) fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub(crate) fn move_end(&mut self) {
        self.cursor = self.value.len();
    }

    pub(crate) fn delete_prev_word(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let before = &self.value[..self.cursor];
        let trimmed_end = before.trim_end().len();
        let word_start = self.value[..trimmed_end]
            .rfind(|c: char| c.is_whitespace() || matches!(c, '/' | ',' | '@'))
            .map(|idx| {
                let ch_len = self.value[idx..].chars().next().map_or(1, char::len_utf8);
                idx + ch_len
            })
            .unwrap_or(0);
        let target = if word_start == trimmed_end && trimmed_end > 0 {
            trimmed_end.saturating_sub(1)
        } else {
            word_start
        };
        let safe_target = floor_char_boundary(&self.value, target);
        self.value.drain(safe_target..self.cursor);
        self.cursor = safe_target;
    }
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AddField {
    #[default]
    Source,
    GitRef,
    Name,
    Skills,
    Exclude,
    Rename,
    Scope,
}

impl AddField {
    pub(crate) const fn next(self, is_edit: bool) -> Self {
        match self {
            Self::Source => Self::GitRef,
            Self::GitRef => Self::Name,
            Self::Name => Self::Skills,
            Self::Skills => Self::Exclude,
            Self::Exclude => Self::Rename,
            Self::Rename => {
                if is_edit {
                    Self::Source
                } else {
                    Self::Scope
                }
            }
            Self::Scope => Self::Source,
        }
    }

    pub(crate) const fn prev(self, is_edit: bool) -> Self {
        match self {
            Self::Source => {
                if is_edit {
                    Self::Rename
                } else {
                    Self::Scope
                }
            }
            Self::GitRef => Self::Source,
            Self::Name => Self::GitRef,
            Self::Skills => Self::Name,
            Self::Exclude => Self::Skills,
            Self::Rename => Self::Exclude,
            Self::Scope => Self::Rename,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum RepoFormMode {
    #[default]
    Add,
    Edit {
        original_name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct AddRepoForm {
    pub(crate) mode: RepoFormMode,
    pub(crate) target_scope: InstallScope,
    pub(crate) source: TextInput,
    pub(crate) git_ref: TextInput,
    pub(crate) name: TextInput,
    pub(crate) skills: TextInput,
    pub(crate) exclude: TextInput,
    pub(crate) rename: TextInput,
    pub(crate) active_field: AddField,
    pub(crate) inline_error: Option<String>,
    pub(crate) submitting: bool,
}

impl AddRepoForm {
    pub(crate) fn for_scope(target_scope: InstallScope) -> Self {
        Self {
            target_scope,
            ..Self::default()
        }
    }

    pub(crate) fn prefilled_for_discover(
        source: &str,
        skill: Option<&str>,
        target_scope: InstallScope,
    ) -> Self {
        Self {
            mode: RepoFormMode::Add,
            target_scope,
            source: TextInput::with_value(source),
            git_ref: TextInput::default(),
            name: TextInput::default(),
            skills: TextInput::with_value(skill.unwrap_or_default()),
            exclude: TextInput::default(),
            rename: TextInput::default(),
            active_field: AddField::Source,
            inline_error: None,
            submitting: false,
        }
    }

    pub(crate) fn prefilled_for_edit(
        repo_name: &str,
        status: &RepoCheckStatus,
        cfg: Option<&RepoConfig>,
        target_scope: InstallScope,
    ) -> Self {
        let source = cfg
            .map(|c| c.source.clone())
            .unwrap_or_else(|| status.source.clone());
        let git_ref = cfg
            .and_then(|c| c.git_ref.clone())
            .or_else(|| status.git_ref.clone())
            .unwrap_or_default();
        let skills = cfg
            .and_then(|c| c.skills.as_ref())
            .map(|v| v.join(", "))
            .unwrap_or_default();
        let exclude = cfg
            .and_then(|c| c.exclude.as_ref())
            .map(|v| v.join(", "))
            .unwrap_or_default();
        let rename = cfg
            .and_then(|c| c.rename.as_ref())
            .map(|m| {
                m.iter()
                    .map(|(from, to)| format!("{from}={to}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();

        Self {
            mode: RepoFormMode::Edit {
                original_name: repo_name.to_string(),
            },
            target_scope,
            source: TextInput::with_value(source),
            git_ref: TextInput::with_value(git_ref),
            name: TextInput::with_value(repo_name),
            skills: TextInput::with_value(skills),
            exclude: TextInput::with_value(exclude),
            rename: TextInput::with_value(rename),
            active_field: AddField::Source,
            inline_error: None,
            submitting: false,
        }
    }

    pub(crate) fn is_edit(&self) -> bool {
        matches!(self.mode, RepoFormMode::Edit { .. })
    }

    pub(crate) fn active_input_mut(&mut self) -> Option<&mut TextInput> {
        match self.active_field {
            AddField::Source => Some(&mut self.source),
            AddField::GitRef => Some(&mut self.git_ref),
            AddField::Name => Some(&mut self.name),
            AddField::Skills => Some(&mut self.skills),
            AddField::Exclude => Some(&mut self.exclude),
            AddField::Rename => Some(&mut self.rename),
            AddField::Scope => None,
        }
    }

    pub(crate) fn validate(&self, cwd: &Path) -> Result<AddRepoJob, String> {
        let source = self.source.value.trim();
        if source.is_empty() {
            return Err("Source is required (e.g. owner/repo, git URL, or ./local/path)".into());
        }

        parse_source(source, cwd).map_err(|e| concise_error_with_help(&e))?;

        let name_trimmed = self.name.value.trim();
        let name = if name_trimmed.is_empty() {
            if !self.is_edit() {
                derive_repo_name(source).map_err(|e| concise_error_with_help(&e))?;
            }
            None
        } else {
            assert_safe_name(name_trimmed, "repository name")
                .map_err(|e| concise_error_with_help(&e))?;
            Some(name_trimmed.to_string())
        };

        let ref_trimmed = self.git_ref.value.trim();
        let git_ref = if ref_trimmed.is_empty() {
            None
        } else {
            assert_safe_git_ref(ref_trimmed).map_err(|e| concise_error_with_help(&e))?;
            Some(ref_trimmed.to_string())
        };

        let skills_trimmed = self.skills.value.trim();
        let skills = if skills_trimmed.is_empty() {
            None
        } else {
            let mut parsed = Vec::new();
            for token in skills_trimmed.split([',', ' ']) {
                let s = token.trim();
                if s.is_empty() {
                    continue;
                }
                if s != "*" {
                    assert_safe_name(s, "skill name").map_err(|e| concise_error_with_help(&e))?;
                }
                if !parsed.iter().any(|existing| existing == s) {
                    parsed.push(s.to_string());
                }
            }
            (!parsed.is_empty()).then_some(parsed)
        };

        let exclude_trimmed = self.exclude.value.trim();
        let exclude = if exclude_trimmed.is_empty() {
            None
        } else {
            let mut patterns = Vec::new();
            for token in exclude_trimmed.split([',', ' ']) {
                let pat = token.trim();
                if pat.is_empty() {
                    continue;
                }
                if !patterns.iter().any(|existing| existing == pat) {
                    patterns.push(pat.to_string());
                }
            }
            if patterns.is_empty() {
                None
            } else {
                compile_exclude_set(&patterns).map_err(|e| concise_error_with_help(&e))?;
                Some(patterns)
            }
        };

        let rename_trimmed = self.rename.value.trim();
        let rename = if rename_trimmed.is_empty() {
            None
        } else {
            let mut map = BTreeMap::new();
            let mut seen_targets = BTreeSet::new();
            for token in rename_trimmed.split([',', ' ']) {
                let pair = token.trim();
                if pair.is_empty() {
                    continue;
                }
                let Some((raw_from, raw_to)) = pair.split_once('=') else {
                    return Err(format!(
                        "Invalid rename \"{pair}\" — expected <from>=<to> (e.g. old-skill=new-skill)"
                    ));
                };
                let from = raw_from.trim();
                let to = raw_to.trim();
                assert_safe_name(from, "rename source skill")
                    .map_err(|e| concise_error_with_help(&e))?;
                assert_safe_name(to, "renamed target skill")
                    .map_err(|e| concise_error_with_help(&e))?;
                if map.contains_key(from) {
                    return Err(format!("Duplicate rename mapping for \"{from}\""));
                }
                if !seen_targets.insert(to.to_string()) {
                    return Err(format!("Duplicate rename target \"{to}\""));
                }
                map.insert(from.to_string(), to.to_string());
            }
            (!map.is_empty()).then_some(map)
        };

        Ok(AddRepoJob {
            source: source.to_string(),
            name,
            git_ref,
            skills,
            exclude,
            rename,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum InitField {
    #[default]
    StoreDir,
    LinkDir,
    MiseToggle,
    MiseMode,
}

impl InitField {
    pub(crate) const fn next(self) -> Self {
        match self {
            Self::StoreDir => Self::LinkDir,
            Self::LinkDir => Self::MiseToggle,
            Self::MiseToggle => Self::MiseMode,
            Self::MiseMode => Self::StoreDir,
        }
    }

    pub(crate) const fn prev(self) -> Self {
        match self {
            Self::StoreDir => Self::MiseMode,
            Self::LinkDir => Self::StoreDir,
            Self::MiseToggle => Self::LinkDir,
            Self::MiseMode => Self::MiseToggle,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InitProjectForm {
    pub(crate) store_dir: TextInput,
    pub(crate) link_dir: TextInput,
    pub(crate) mise: bool,
    pub(crate) mise_mode: MiseIntegrationMode,
    pub(crate) active_field: InitField,
    pub(crate) inline_error: Option<String>,
    pub(crate) submitting: bool,
}

impl InitProjectForm {
    pub(crate) fn new(store_dir: &str, link_dir: &str, default_mise: bool) -> Self {
        Self {
            store_dir: TextInput::with_value(store_dir),
            link_dir: TextInput::with_value(link_dir),
            mise: default_mise,
            mise_mode: MiseIntegrationMode::Hooks,
            active_field: InitField::MiseToggle,
            inline_error: None,
            submitting: false,
        }
    }

    pub(crate) fn cycle_mode(&mut self, forward: bool) {
        let variants = MiseIntegrationMode::VARIANTS;
        let idx = variants
            .iter()
            .position(|&m| m == self.mise_mode)
            .unwrap_or(0);
        let next = if forward {
            (idx + 1) % variants.len()
        } else {
            (idx + variants.len() - 1) % variants.len()
        };
        self.mise_mode = variants[next];
    }

    pub(crate) fn validate(&self) -> Result<InitJob, String> {
        let store = self.store_dir.value.trim();
        let link = self.link_dir.value.trim();
        if store.is_empty() {
            return Err("Store directory cannot be empty (default: .agent)".into());
        }
        if link.is_empty() {
            return Err("Link directory cannot be empty (default: .agents/skills)".into());
        }
        if store == link {
            return Err("Store directory and link directory must differ".into());
        }
        Ok(InitJob {
            store_dir: Some(store.to_string()),
            link_dir: Some(link.to_string()),
            mise: self.mise,
            mise_mode: self.mise_mode,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, AsRefStr)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum PaletteAction {
    DiscoverSkills,
    ShowInstalled,
    ToggleScope,
    AddRepository,
    EditRepository,
    InitProject,
    InstallSkills,
    UpdateSelected,
    ForceUpdateSelected,
    UpdateAll,
    SyncLinks,
    CheckUpstream,
    RefreshOffline,
    RemoveSelected,
    OpenReader,
    OpenInEditor,
    CopyPath,
    CopyCodeBlock,
    OpenUpstreamUrl,
    BrowseSkillFiles,
    JumpToHeading,
    NextSkillFile,
    PrevSkillFile,
    SearchTree,
    SearchDocument,
    CycleQuickFilter,
    ToggleCollapseAll,
    ToggleExpandAllSkills,
    WidenTreePanel,
    NarrowTreePanel,
    ResetPanelSplit,
    ToggleSkillDetailsCollapse,
    ToggleSkillDetailsVisible,
    GrowSkillDetailsPanel,
    ShrinkSkillDetailsPanel,
    ToggleDiagnosticsDrawer,
    TogglePaneFocus,
    ShowHelp,
    Quit,
}

impl PaletteAction {
    pub(crate) const ALL: &[Self] = &[
        Self::DiscoverSkills,
        Self::ShowInstalled,
        Self::ToggleScope,
        Self::AddRepository,
        Self::EditRepository,
        Self::InitProject,
        Self::InstallSkills,
        Self::UpdateSelected,
        Self::ForceUpdateSelected,
        Self::UpdateAll,
        Self::SyncLinks,
        Self::CheckUpstream,
        Self::RefreshOffline,
        Self::RemoveSelected,
        Self::OpenReader,
        Self::OpenInEditor,
        Self::CopyPath,
        Self::CopyCodeBlock,
        Self::OpenUpstreamUrl,
        Self::BrowseSkillFiles,
        Self::JumpToHeading,
        Self::NextSkillFile,
        Self::PrevSkillFile,
        Self::SearchTree,
        Self::SearchDocument,
        Self::CycleQuickFilter,
        Self::ToggleCollapseAll,
        Self::ToggleExpandAllSkills,
        Self::WidenTreePanel,
        Self::NarrowTreePanel,
        Self::ResetPanelSplit,
        Self::ToggleSkillDetailsCollapse,
        Self::ToggleSkillDetailsVisible,
        Self::GrowSkillDetailsPanel,
        Self::ShrinkSkillDetailsPanel,
        Self::ToggleDiagnosticsDrawer,
        Self::TogglePaneFocus,
        Self::ShowHelp,
        Self::Quit,
    ];

    pub(crate) const fn title(self) -> &'static str {
        match self {
            Self::DiscoverSkills => "Discover skills online (Trending & Search)",
            Self::ShowInstalled => "Show installed workspace",
            Self::ToggleScope => "Switch scope (Project / Global)",
            Self::AddRepository => "Add skill repository",
            Self::EditRepository => "Edit selected repository (skills-cli.toml)",
            Self::InitProject => "Initialize project (skills-cli.toml & mise.toml)",
            Self::InstallSkills => "Install locked skills",
            Self::UpdateSelected => "Update selected repository",
            Self::ForceUpdateSelected => "Force-update selected repository",
            Self::UpdateAll => "Update all configured repositories",
            Self::SyncLinks => "Sync and prune symlinks",
            Self::CheckUpstream => "Check upstream commits (online)",
            Self::RefreshOffline => "Refresh workspace status (offline)",
            Self::RemoveSelected => "Remove selected repository or skill",
            Self::OpenReader => "Open fullscreen file reader",
            Self::OpenInEditor => "Open selected file in $VISUAL / $EDITOR",
            Self::CopyPath => "Copy selected path to clipboard",
            Self::CopyCodeBlock => "Copy visible code block to clipboard",
            Self::OpenUpstreamUrl => "Open upstream repository URL in browser",
            Self::BrowseSkillFiles => "Browse all files in selected skill",
            Self::JumpToHeading => "Jump to document heading (Outline)",
            Self::NextSkillFile => "Preview next file in skill package",
            Self::PrevSkillFile => "Preview previous file in skill package",
            Self::SearchTree => "Filter repositories and skills",
            Self::SearchDocument => "Search inside preview document",
            Self::CycleQuickFilter => "Cycle view filter (All / Issues / Updates)",
            Self::ToggleCollapseAll => "Collapse or expand all repositories",
            Self::ToggleExpandAllSkills => "Expand or collapse all skill files",
            Self::WidenTreePanel => "Widen Repositories panel",
            Self::NarrowTreePanel => "Narrow Repositories panel",
            Self::ResetPanelSplit => "Reset panel split to default",
            Self::ToggleSkillDetailsCollapse => "Collapse or expand Skill Details panel",
            Self::ToggleSkillDetailsVisible => "Hide or show Skill Details panel",
            Self::GrowSkillDetailsPanel => "Grow Skill Details panel height",
            Self::ShrinkSkillDetailsPanel => "Shrink Skill Details panel height",
            Self::ToggleDiagnosticsDrawer => "Toggle Diagnostics & Activity Log drawer",
            Self::TogglePaneFocus => "Switch active pane (Tree / Preview)",
            Self::ShowHelp => "Show keyboard shortcuts help",
            Self::Quit => "Quit skills TUI",
        }
    }

    pub(crate) const fn key_hint(self) -> &'static str {
        match self {
            Self::DiscoverSkills => "2",
            Self::ShowInstalled => "1",
            Self::ToggleScope => "Ctrl-G",
            Self::AddRepository => "a",
            Self::EditRepository => "E",
            Self::InitProject => "I",
            Self::InstallSkills => "i",
            Self::UpdateSelected => "u",
            Self::ForceUpdateSelected => "U",
            Self::UpdateAll => "A",
            Self::SyncLinks => "L",
            Self::CheckUpstream => "c",
            Self::RefreshOffline => "r",
            Self::RemoveSelected => "d",
            Self::OpenReader => "o",
            Self::OpenInEditor => "v",
            Self::CopyPath => "y",
            Self::CopyCodeBlock => "Y",
            Self::OpenUpstreamUrl => "O",
            Self::BrowseSkillFiles => "p",
            Self::JumpToHeading => "t",
            Self::NextSkillFile => "]",
            Self::PrevSkillFile => "[",
            Self::SearchTree => "/",
            Self::SearchDocument => "Tab /",
            Self::CycleQuickFilter => "f",
            Self::ToggleCollapseAll => "z",
            Self::ToggleExpandAllSkills => "Z",
            Self::WidenTreePanel => ">",
            Self::NarrowTreePanel => "<",
            Self::ResetPanelSplit => "=",
            Self::ToggleSkillDetailsCollapse => "m",
            Self::ToggleSkillDetailsVisible => "M",
            Self::GrowSkillDetailsPanel => "}",
            Self::ShrinkSkillDetailsPanel => "{",
            Self::ToggleDiagnosticsDrawer => "e",
            Self::TogglePaneFocus => "Tab",
            Self::ShowHelp => "?",
            Self::Quit => "q",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct CommandPaletteState {
    pub(crate) query: TextInput,
    pub(crate) selected: usize,
}

impl CommandPaletteState {
    pub(crate) fn filtered_actions(&self) -> Vec<(PaletteAction, Vec<usize>)> {
        let q = self.query.value.trim();
        if q.is_empty() {
            return PaletteAction::ALL
                .iter()
                .map(|&a| (a, Vec::new()))
                .collect();
        }
        let mut scored: Vec<(i32, usize, PaletteAction, Vec<usize>)> = Vec::new();
        for (order, &action) in PaletteAction::ALL.iter().enumerate() {
            if let Some((score, matches)) = match_query(action.title(), q) {
                scored.push((score, order, action, matches));
            } else if let Some((score, _)) = match_query(action.key_hint(), q) {
                scored.push((score - 20, order, action, Vec::new()));
            } else if let Some((score, _)) = match_query(action.as_ref(), q) {
                scored.push((score - 40, order, action, Vec::new()));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, a, m)| (a, m)).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Display, AsRefStr)]
pub(crate) enum DrawerTab {
    #[default]
    Diagnostics,
    Activity,
}

impl DrawerTab {
    pub(crate) const fn toggle(self) -> Self {
        match self {
            Self::Diagnostics => Self::Activity,
            Self::Activity => Self::Diagnostics,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, AsRefStr)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum ActivityKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActivityEntry {
    pub(crate) timestamp: String,
    pub(crate) kind: ActivityKind,
    pub(crate) summary: String,
    pub(crate) error: Option<ErrorRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkillPackageFile {
    pub(crate) rel_path: String,
    pub(crate) size_bytes: u64,
    pub(crate) is_markdown: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PreviewContent {
    Markdown(ParsedSkillDoc),
    Code { rel_path: String, content: String },
    Skipped { reason: String },
}

fn concise_error_with_help(err: &SkillsError) -> String {
    use miette::Diagnostic;
    match err.help() {
        Some(help) => format!("{err} — {help}"),
        None => err.to_string(),
    }
}

fn current_hms_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let day_secs = secs % 86_400;
    let hh = day_secs / 3_600;
    let mm = (day_secs % 3_600) / 60;
    let ss = day_secs % 60;
    format!("{hh:02}:{mm:02}:{ss:02}")
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct FilePickerState {
    pub(crate) query: TextInput,
    pub(crate) selected: usize,
}

impl FilePickerState {
    pub(crate) fn filtered_files<'a>(
        &self,
        files: &'a [SkillPackageFile],
    ) -> Vec<(usize, &'a SkillPackageFile, Vec<usize>)> {
        let q = self.query.value.trim();
        if q.is_empty() {
            return files
                .iter()
                .enumerate()
                .map(|(i, f)| (i, f, Vec::new()))
                .collect();
        }
        let mut scored: Vec<(i32, usize, &'a SkillPackageFile, Vec<usize>)> = Vec::new();
        for (idx, file) in files.iter().enumerate() {
            if let Some((score, matches)) = match_query(&file.rel_path, q) {
                scored.push((score, idx, file, matches));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, i, f, m)| (i, f, m)).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct OutlinePickerState {
    pub(crate) query: TextInput,
    pub(crate) selected: usize,
    pub(crate) return_to_reader: bool,
}

impl OutlinePickerState {
    pub(crate) fn filtered_headings<'a>(
        &self,
        headings: &'a [DocHeading],
    ) -> Vec<(usize, &'a DocHeading, Vec<usize>)> {
        let q = self.query.value.trim();
        if q.is_empty() {
            return headings
                .iter()
                .enumerate()
                .map(|(i, h)| (i, h, Vec::new()))
                .collect();
        }
        let mut scored: Vec<(i32, usize, &'a DocHeading, Vec<usize>)> = Vec::new();
        for (idx, h) in headings.iter().enumerate() {
            if let Some((score, matches)) = match_query(&h.title, q) {
                scored.push((score, idx, h, matches));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, i, h, m)| (i, h, m)).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TreeEntry {
    Repo {
        repo_idx: usize,
        name_matches: Vec<usize>,
    },
    Skill {
        repo_idx: usize,
        skill_idx: usize,
        file_count: usize,
        is_last: bool,
        name_matches: Vec<usize>,
    },
    File {
        repo_idx: usize,
        skill_idx: usize,
        file_idx: usize,
        rel_path: String,
        size_bytes: u64,
        is_markdown: bool,
        parent_is_last: bool,
        is_last: bool,
        name_matches: Vec<usize>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum DiscoverPreviewState {
    #[default]
    Idle,
    Loading {
        source: String,
        skill: Option<String>,
    },
    Loaded(Box<SkillPreview>),
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiscoverRenderedPreviewKey {
    pub(crate) content_hash: u64,
    pub(crate) content_len: usize,
    pub(crate) pane_width: usize,
    pub(crate) theme_gen: Generation,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct DiscoverRenderedPreviewCache {
    pub(crate) key: Option<DiscoverRenderedPreviewKey>,
    pub(crate) lines: Vec<Line<'static>>,
}

impl DiscoverRenderedPreviewCache {
    /// Returns cached pre-wrapped Markdown preview lines for `(content, theme, pane_width)`,
    /// avoiding repeated parsing and layout on unchanged Discover redraws.
    pub(crate) fn get_or_render(
        &mut self,
        content: &str,
        theme: Theme,
        pane_width: usize,
    ) -> &[Line<'static>] {
        let mut hasher = DefaultHasher::new();
        content.hash(&mut hasher);
        let key = DiscoverRenderedPreviewKey {
            content_hash: hasher.finish(),
            content_len: content.len(),
            pane_width,
            theme_gen: theme.generation(),
        };
        if self.key.as_ref() != Some(&key) {
            let parsed = parse_skill_doc(content);
            let rendered = render_skill_doc_with_metadata(&parsed, theme, pane_width);
            self.lines = rendered.lines;
            self.key = Some(key);
        }
        &self.lines
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiscoverState {
    pub(crate) query: TextInput,
    pub(crate) search_focused: bool,
    pub(crate) feed: BrowseFeed,
    pub(crate) source: SearchSource,
    pub(crate) feed_items: Vec<SearchResult>,
    pub(crate) feed_cache: BTreeMap<(BrowseFeed, SearchSource), Vec<SearchResult>>,
    pub(crate) results: Vec<SearchResult>,
    pub(crate) warnings: Vec<SearchWarning>,
    pub(crate) selected: usize,
    pub(crate) preview_scroll: u16,
    pub(crate) max_preview_scroll: u16,
    pub(crate) preview: DiscoverPreviewState,
    pub(crate) preview_cache: BTreeMap<(String, Option<String>), Result<SkillPreview, String>>,
    pub(crate) rendered_preview_cache: DiscoverRenderedPreviewCache,
    pub(crate) searching: bool,
    pub(crate) showing_remote_results: bool,
    pub(crate) spinner_tick: usize,
    pub(crate) last_searched_query: String,
    pub(crate) last_searched_source: SearchSource,
    pub(crate) pending_search_at: Option<Instant>,
    pub(crate) active_search_id: u64,
    pub(crate) active_preview_id: u64,
    pub(crate) error: Option<String>,
    pub(crate) installing: Option<String>,
    pub(crate) preview_pane_rect: Rect,
}

impl Default for DiscoverState {
    fn default() -> Self {
        Self {
            query: TextInput::default(),
            search_focused: false,
            feed: BrowseFeed::Trending,
            source: SearchSource::All,
            feed_items: Vec::new(),
            feed_cache: BTreeMap::new(),
            results: Vec::new(),
            warnings: Vec::new(),
            selected: 0,
            preview_scroll: 0,
            max_preview_scroll: 0,
            preview: DiscoverPreviewState::Idle,
            preview_cache: BTreeMap::new(),
            rendered_preview_cache: DiscoverRenderedPreviewCache::default(),
            searching: false,
            showing_remote_results: false,
            spinner_tick: 0,
            last_searched_query: String::new(),
            last_searched_source: SearchSource::All,
            pending_search_at: None,
            active_search_id: 0,
            active_preview_id: 0,
            error: None,
            installing: None,
            preview_pane_rect: Rect::default(),
        }
    }
}

impl DiscoverState {
    pub(crate) fn selected_result(&self) -> Option<&SearchResult> {
        self.results.get(self.selected)
    }

    pub(crate) fn is_query_dirty(&self) -> bool {
        let q = self.query.value.trim();
        q.chars().count() >= MIN_SEARCH_QUERY_LEN
            && (!self.showing_remote_results
                || q != self.last_searched_query
                || self.source != self.last_searched_source)
    }

    pub(crate) fn is_preview_loading(&self) -> bool {
        matches!(self.preview, DiscoverPreviewState::Loading { .. })
    }

    pub(crate) fn spinner_frame(&self) -> &'static str {
        SPINNER_FRAMES[self.spinner_tick % SPINNER_FRAMES.len()]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum ModalState {
    #[default]
    None,
    Help {
        scroll: u16,
        max_scroll: u16,
    },
    ConfirmRemove {
        repo: String,
        skill: Option<String>,
    },
    AddRepo(Box<AddRepoForm>),
    InitProject(Box<InitProjectForm>),
    CommandPalette(CommandPaletteState),
    FilePicker(FilePickerState),
    DocumentOutline(OutlinePickerState),
    FullscreenReader {
        scroll: u16,
        max_scroll: u16,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActiveJob {
    pub(crate) label: String,
    pub(crate) tick: usize,
}

impl ActiveJob {
    pub(crate) fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            tick: 0,
        }
    }

    pub(crate) fn spinner_frame(&self) -> &'static str {
        SPINNER_FRAMES[self.tick % SPINNER_FRAMES.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FooterAction {
    Palette(PaletteAction),
    OpenCommandPalette,
    ToggleFold,
    DismissError,
    CloseDrawer,
    SwitchDrawerTab,
    ClearSearch,
    DiscoverFocusSearch,
    DiscoverCycleFeed,
    DiscoverCycleSource,
    DiscoverInstall,
    DiscoverCustomize,
    DiscoverOpenUrl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FooterButton {
    pub(crate) rect: Rect,
    pub(crate) action: FooterAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeaderAction {
    SetScope(InstallScope),
    ToggleDiagnostics,
    FilterAll,
    FilterUpdates,
    FilterIssues,
    CheckUpstream,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InlineAction {
    CopyText {
        label: String,
        value: String,
    },
    CopyCodeBlock {
        lang: String,
        content: String,
        header_line_idx: u16,
    },
    OpenUrl(String),
    OpenInEditor(PathBuf),
    PrevFile,
    NextFile,
    OpenFilePicker,
    OpenOutline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToastKind {
    Success,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToastNotice {
    pub(crate) kind: ToastKind,
    pub(crate) message: String,
    pub(crate) created_at: Instant,
    pub(crate) duration: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CopiedCodeFeedback {
    pub(crate) preview_rev: u64,
    pub(crate) header_line_idx: u16,
    pub(crate) copied_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InlineButton {
    pub(crate) rect: Rect,
    pub(crate) action: InlineAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Display, AsRefStr)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum SkillDetailsMode {
    #[default]
    Expanded,
    Collapsed,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SkillDetailsControl {
    ToggleCollapse,
    ToggleHide,
    ShowDetails,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HoveredPane {
    Tree,
    SkillDetails,
    SkillDetailsSplitHandle,
    Inspector,
    SplitHandle,
    DrawerResizeHandle,
    Drawer,
    StatusRow,
    Modal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ModalHitAction {
    PaletteExecute {
        index: usize,
        action: PaletteAction,
    },
    PickFile {
        index: usize,
        file_idx: usize,
    },
    JumpHeading {
        index: usize,
        line_idx: u16,
    },
    ConfirmYes,
    ConfirmNo,
    SelectAddField(AddField),
    SetAddScope(InstallScope),
    SelectInitField(InitField),
    ToggleInitMise,
    SetInitMiseMode(MiseIntegrationMode),
    SelectFileTab(usize),
    CopyCodeBlock {
        lang: String,
        content: String,
        header_line_idx: u16,
    },
    CloseModal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DiscoverHitAction {
    FocusSearch,
    SelectFeed(BrowseFeed),
    SelectSource(SearchSource),
    SetTargetScope(InstallScope),
    SelectResult(usize),
    InstallSelected,
    CustomizeSelected,
    OpenUrl(String),
    GoOnline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiscoverHitTarget {
    pub(crate) rect: Rect,
    pub(crate) action: DiscoverHitAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModalHitTarget {
    pub(crate) rect: Rect,
    pub(crate) action: ModalHitAction,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct LayoutRegions {
    pub(crate) body_area: Rect,
    pub(crate) split_handle: Rect,
    pub(crate) tree_outer: Rect,
    pub(crate) tree_list_inner: Rect,
    pub(crate) tree_row_entries: Vec<Option<usize>>,
    pub(crate) detail_outer: Rect,
    pub(crate) skill_details_outer: Option<Rect>,
    pub(crate) skill_details_split_handle: Option<Rect>,
    pub(crate) skill_details_controls: Vec<(Rect, SkillDetailsControl)>,
    pub(crate) preview_outer: Rect,
    pub(crate) status_row: Rect,
    pub(crate) error_drawer: Option<Rect>,
    pub(crate) drawer_resize_handle: Option<Rect>,
    pub(crate) drawer_tabs: Vec<(Rect, DrawerTab)>,
    pub(crate) header_buttons: Vec<(Rect, HeaderAction)>,
    pub(crate) filter_buttons: Vec<(Rect, QuickFilter)>,
    pub(crate) file_tab_buttons: Vec<(Rect, usize)>,
    pub(crate) repo_skill_rows: Vec<(Rect, String, String)>,
    pub(crate) footer_buttons: Vec<FooterButton>,
    pub(crate) inline_buttons: Vec<InlineButton>,
    pub(crate) link_targets: Vec<(Rect, InlineAction)>,
    pub(crate) modal_outer: Option<Rect>,
    pub(crate) modal_targets: Vec<ModalHitTarget>,
    pub(crate) discover_targets: Vec<DiscoverHitTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SelectionKey {
    Repo(String),
    Skill(String, String),
    File(String, String, String),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ResolvedRepoMeta {
    pub(crate) upstream_url: Option<String>,
    pub(crate) browse_url: Option<String>,
    pub(crate) subpath: Option<String>,
    pub(crate) is_local: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PreviewBaseKey {
    rev: u64,
    pane_width: usize,
    theme_gen: Generation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PreviewSearchKey {
    base: PreviewBaseKey,
    query: String,
    match_idx: usize,
}

#[derive(Debug, Default)]
pub(crate) struct PreviewRenderCache {
    base_key: Option<PreviewBaseKey>,
    base_lines: Vec<Line<'static>>,
    pub(crate) base_headings: Vec<DocHeading>,
    pub(crate) base_code_blocks: Vec<DocCodeBlock>,
    search_key: Option<PreviewSearchKey>,
    highlighted_lines: Vec<Line<'static>>,
    match_lines: Vec<u16>,
}

pub(crate) struct TuiApp {
    pub(crate) project_dir: PathBuf,
    pub(crate) global_dir: PathBuf,
    pub(crate) active_scope: InstallScope,
    pub(crate) discover_target_scope: InstallScope,
    pub(crate) cwd: PathBuf,
    pub(crate) theme: Theme,
    pub(crate) store_dir: String,
    pub(crate) link_dir: String,
    pub(crate) has_manifest: bool,
    pub(crate) manifest_repos: BTreeMap<String, RepoConfig>,
    pub(crate) report: CheckReport,
    pub(crate) repo_meta: BTreeMap<String, ResolvedRepoMeta>,
    pub(crate) active_view: ActiveView,
    pub(crate) menubar: MenubarState,
    pub(crate) menubar_focused: bool,
    pub(crate) discover: DiscoverState,
    pub(crate) focus: PaneFocus,
    pub(crate) split_ratio_pct: Option<u16>,
    pub(crate) dragging_split: bool,
    pub(crate) last_split_click: Option<Instant>,
    pub(crate) skill_details_mode: SkillDetailsMode,
    pub(crate) skill_details_height: Option<u16>,
    pub(crate) skill_details_scroll: u16,
    pub(crate) max_skill_details_scroll: u16,
    pub(crate) dragging_skill_details: bool,
    pub(crate) last_skill_details_split_click: Option<Instant>,
    pub(crate) drawer_height_rows: Option<u16>,
    pub(crate) dragging_drawer: bool,
    pub(crate) quick_filter: QuickFilter,
    pub(crate) search_active: bool,
    pub(crate) search_input: TextInput,
    pub(crate) preview_search_active: bool,
    pub(crate) preview_search_input: TextInput,
    pub(crate) preview_match_lines: Vec<u16>,
    pub(crate) preview_match_idx: usize,
    pub(crate) preview_search_needs_jump: bool,
    pub(crate) collapsed_repos: BTreeSet<String>,
    pub(crate) expanded_skills: BTreeSet<(String, String)>,
    pub(crate) skill_file_cache: BTreeMap<(String, String), Vec<SkillPackageFile>>,
    pub(crate) entries: Vec<TreeEntry>,
    pub(crate) visible_repo_count: usize,
    pub(crate) list_state: ListState,
    pub(crate) preview_scroll: u16,
    pub(crate) max_preview_scroll: u16,
    pub(crate) last_preview_viewport_h: u16,
    pub(crate) last_reader_viewport_h: u16,
    pub(crate) cached_skill_dir: Option<String>,
    pub(crate) skill_files: Vec<SkillPackageFile>,
    pub(crate) selected_file_idx: usize,
    pub(crate) preview_content: Option<PreviewContent>,
    pub(crate) preview_load_error: Option<String>,
    pub(crate) preview_rev: u64,
    pub(crate) preview_cache: PreviewRenderCache,
    pub(crate) offline_mode: bool,
    pub(crate) status_message: String,
    pub(crate) status_is_error: bool,
    pub(crate) toast: Option<ToastNotice>,
    pub(crate) copied_code_feedback: Option<CopiedCodeFeedback>,
    #[cfg(test)]
    pub(crate) test_clipboard_log: Option<Vec<String>>,
    #[cfg(test)]
    pub(crate) test_clipboard_error: Option<String>,
    pub(crate) last_error: Option<ErrorRecord>,
    pub(crate) activity_log: Vec<ActivityEntry>,
    pub(crate) drawer_tab: DrawerTab,
    pub(crate) error_drawer_open: bool,
    pub(crate) error_scroll: u16,
    pub(crate) max_error_scroll: u16,
    pub(crate) modal: ModalState,
    pub(crate) active_job: Option<ActiveJob>,
    pub(crate) regions: LayoutRegions,
    pub(crate) hovered_pane: Option<HoveredPane>,
    pub(crate) hovered_header_button: Option<usize>,
    pub(crate) hovered_tree_row: Option<usize>,
    pub(crate) hovered_footer_button: Option<usize>,
    pub(crate) hovered_inline_button: Option<usize>,
    pub(crate) hovered_link_target: Option<usize>,
    pub(crate) hovered_skill_details_control: Option<usize>,
    pub(crate) hovered_filter_button: Option<QuickFilter>,
    pub(crate) hovered_file_tab: Option<usize>,
    pub(crate) hovered_repo_skill_row: Option<usize>,
    pub(crate) hovered_drawer_tab: Option<DrawerTab>,
    pub(crate) hovered_status_row: bool,
    pub(crate) hovered_menubar_item: Option<usize>,
    pub(crate) hovered_modal_target: Option<usize>,
    pub(crate) hovered_discover_target: Option<usize>,
    pub(crate) pending_editor_path: Option<PathBuf>,
    pub(crate) should_quit: bool,
    next_discover_request_id: u64,
    worker: WorkerHandle,
    discover_worker: WorkerHandle,
}

impl TuiApp {
    #[cfg(test)]
    pub(crate) fn load(cwd: &Path, options: TuiOptions) -> Self {
        let global_dir = cwd.join(".test-global-skills");
        Self::load_with_scope(cwd, &global_dir, InstallScope::Project, options)
    }

    pub(crate) fn load_with_scope(
        project_dir: &Path,
        global_dir: &Path,
        initial_scope: InstallScope,
        options: TuiOptions,
    ) -> Self {
        let no_color = options.no_color || *env::NO_COLOR;
        let worker = spawn_worker();
        let discover_worker = spawn_worker();
        let active_dir = match initial_scope {
            InstallScope::Project => project_dir.to_path_buf(),
            InstallScope::Global => global_dir.to_path_buf(),
        };
        let mut app = Self {
            project_dir: project_dir.to_path_buf(),
            global_dir: global_dir.to_path_buf(),
            active_scope: initial_scope,
            discover_target_scope: initial_scope,
            cwd: active_dir,
            theme: Theme::new(no_color),
            store_dir: initial_scope.default_store_dir().to_string(),
            link_dir: initial_scope.default_link_dir().to_string(),
            has_manifest: false,
            manifest_repos: BTreeMap::new(),
            report: CheckReport {
                ok: true,
                repos: Vec::new(),
                stale_links: Vec::new(),
                link_error: None,
            },
            repo_meta: BTreeMap::new(),
            active_view: ActiveView::Installed,
            menubar: MenubarState::new(),
            menubar_focused: false,
            discover: DiscoverState::default(),
            focus: PaneFocus::Tree,
            split_ratio_pct: None,
            dragging_split: false,
            last_split_click: None,
            skill_details_mode: SkillDetailsMode::Expanded,
            skill_details_height: None,
            skill_details_scroll: 0,
            max_skill_details_scroll: 0,
            dragging_skill_details: false,
            last_skill_details_split_click: None,
            drawer_height_rows: None,
            dragging_drawer: false,
            quick_filter: QuickFilter::All,
            search_active: false,
            search_input: TextInput::default(),
            preview_search_active: false,
            preview_search_input: TextInput::default(),
            preview_match_lines: Vec::new(),
            preview_match_idx: 0,
            preview_search_needs_jump: false,
            collapsed_repos: BTreeSet::new(),
            expanded_skills: BTreeSet::new(),
            skill_file_cache: BTreeMap::new(),
            entries: Vec::new(),
            visible_repo_count: 0,
            list_state: ListState::default(),
            preview_scroll: 0,
            max_preview_scroll: 0,
            last_preview_viewport_h: 20,
            last_reader_viewport_h: 20,
            cached_skill_dir: None,
            skill_files: Vec::new(),
            selected_file_idx: 0,
            preview_content: None,
            preview_load_error: None,
            preview_rev: 0,
            preview_cache: PreviewRenderCache::default(),
            offline_mode: options.offline,
            status_message: String::new(),
            status_is_error: false,
            toast: None,
            copied_code_feedback: None,
            #[cfg(test)]
            test_clipboard_log: None,
            #[cfg(test)]
            test_clipboard_error: None,
            last_error: None,
            activity_log: Vec::new(),
            drawer_tab: DrawerTab::Diagnostics,
            error_drawer_open: false,
            error_scroll: 0,
            max_error_scroll: 0,
            modal: ModalState::None,
            active_job: None,
            regions: LayoutRegions::default(),
            hovered_pane: None,
            hovered_header_button: None,
            hovered_tree_row: None,
            hovered_footer_button: None,
            hovered_inline_button: None,
            hovered_link_target: None,
            hovered_skill_details_control: None,
            hovered_filter_button: None,
            hovered_file_tab: None,
            hovered_repo_skill_row: None,
            hovered_drawer_tab: None,
            hovered_status_row: false,
            hovered_menubar_item: None,
            hovered_modal_target: None,
            hovered_discover_target: None,
            pending_editor_path: None,
            should_quit: false,
            next_discover_request_id: 0,
            worker,
            discover_worker,
        };

        // Load initial local snapshot immediately so Frame 1 renders without waiting on git network I/O.
        let initial_cwd = app.cwd.clone();
        match collect_snapshot_for_scope(&initial_cwd, initial_scope, true) {
            Ok(snapshot) => {
                app.apply_snapshot(snapshot);
                if !app.has_manifest {
                    app.status_message =
                        "No skills-cli.toml found — press `I` to init or `a` to add a repository"
                            .to_string();
                } else if options.offline {
                    let health = if app.report.ok {
                        "all clean"
                    } else {
                        "attention needed"
                    };
                    app.status_message = format!("Ready (offline) — {health}");
                } else {
                    app.request_refresh(false);
                }
            }
            Err(err) => {
                app.record_error(err);
            }
        }

        app
    }

    pub(crate) fn dir_for_scope(&self, scope: InstallScope) -> &Path {
        match scope {
            InstallScope::Project => &self.project_dir,
            InstallScope::Global => &self.global_dir,
        }
    }

    pub(crate) fn switch_scope(&mut self, scope: InstallScope) {
        if self.active_scope == scope {
            return;
        }
        self.clear_hover();
        self.active_scope = scope;
        self.discover_target_scope = scope;
        self.cwd = self.dir_for_scope(scope).to_path_buf();
        self.collapsed_repos.clear();
        self.expanded_skills.clear();
        self.cached_skill_dir = None;
        self.preview_scroll = 0;

        let target_cwd = self.cwd.clone();
        match collect_snapshot_for_scope(&target_cwd, scope, true) {
            Ok(snapshot) => {
                self.apply_snapshot(snapshot);
                self.status_is_error = false;
                if !self.has_manifest {
                    self.status_message = format!(
                        "{} scope ({}) has no skills-cli.toml yet — press `I` to init or `a` to add",
                        scope.label(),
                        self.cwd.display()
                    );
                } else {
                    self.status_message =
                        format!("Scope: {} ({})", scope.label(), self.cwd.display());
                    if !self.offline_mode {
                        self.request_refresh(false);
                    }
                }
            }
            Err(err) => {
                self.record_error(err);
            }
        }
    }

    pub(crate) fn toggle_active_scope(&mut self) {
        if self.active_view == ActiveView::Discover {
            self.discover_toggle_target_scope();
        } else {
            self.switch_scope(self.active_scope.toggle());
        }
    }

    pub(crate) fn discover_set_target_scope(&mut self, scope: InstallScope) {
        self.discover_target_scope = scope;
        self.status_is_error = false;
        self.status_message = format!(
            "Discover install target: {} ({})",
            scope.label(),
            self.dir_for_scope(scope).display()
        );
    }

    pub(crate) fn discover_toggle_target_scope(&mut self) {
        self.discover_set_target_scope(self.discover_target_scope.toggle());
    }

    pub(crate) fn is_busy(&self) -> bool {
        if self.active_job.is_some() {
            return true;
        }
        if self.active_view == ActiveView::Discover {
            return self.discover.searching
                || self.discover.is_preview_loading()
                || self.discover.pending_search_at.is_some();
        }
        false
    }

    pub(crate) fn tick_spinner(&mut self) {
        if let Some(job) = &mut self.active_job {
            job.tick = job.tick.wrapping_add(1);
        }
        if self.active_view == ActiveView::Discover
            && (self.discover.searching || self.discover.is_preview_loading())
        {
            self.discover.spinner_tick = self.discover.spinner_tick.wrapping_add(1);
        }
        self.flush_pending_discover_search();
    }

    pub(crate) fn poll_worker(&mut self) -> bool {
        let mut updated = self.flush_pending_discover_search();
        while let Ok(evt) = self.worker.try_recv() {
            self.apply_worker_event(evt);
            updated = true;
        }
        while let Ok(evt) = self.discover_worker.try_recv() {
            self.apply_discover_event(evt);
            updated = true;
        }
        updated
    }

    fn flush_pending_discover_search(&mut self) -> bool {
        let should_fire = self.active_view == ActiveView::Discover
            && self
                .discover
                .pending_search_at
                .is_some_and(|at| Instant::now() >= at);
        if should_fire {
            self.discover_trigger_search_now();
            true
        } else {
            false
        }
    }

    pub(crate) fn apply_discover_event(&mut self, event: WorkerEvent) {
        let WorkerEvent::Finished(outcome) = event else {
            return;
        };
        match *outcome {
            WorkerOutcome::LeaderboardLoaded {
                request_id,
                feed,
                source,
                result,
            } => {
                if let Ok(report) = &result {
                    self.discover
                        .feed_cache
                        .insert((feed, source), report.results.clone());
                }
                if request_id != self.discover.active_search_id {
                    return;
                }
                self.discover.searching = false;
                let mut should_fetch_preview = false;
                match result {
                    Ok(report) => {
                        self.discover.feed_items = report.results;
                        self.discover.warnings = report.warnings;
                        self.discover.error = None;
                        self.discover.showing_remote_results = false;
                        let q = self.discover.query.value.trim().to_string();
                        if q.is_empty() {
                            self.discover.results = self.discover.feed_items.clone();
                        } else {
                            self.discover.results =
                                fuzzy_filter_results(&self.discover.feed_items, &q);
                        }
                        self.discover.selected = 0;
                        self.discover.preview_scroll = 0;
                        self.discover.max_preview_scroll = 0;
                        if self.discover.results.is_empty() {
                            self.discover.preview = DiscoverPreviewState::Idle;
                        } else {
                            should_fetch_preview = true;
                        }
                    }
                    Err(err) => {
                        let detail = match &err.help {
                            Some(help) => format!("{} — {help}", err.summary),
                            None => err.summary,
                        };
                        self.discover.error = Some(detail);
                        self.discover.results.clear();
                        self.discover.warnings.clear();
                        self.discover.selected = 0;
                        self.discover.preview = DiscoverPreviewState::Idle;
                    }
                }
                if should_fetch_preview {
                    self.discover_request_preview_for_selected();
                }
            }
            WorkerOutcome::SearchCompleted {
                request_id,
                query,
                source,
                result,
            } => {
                if request_id != self.discover.active_search_id {
                    return;
                }
                self.discover.searching = false;
                self.discover.last_searched_query = query;
                self.discover.last_searched_source = source;
                let mut should_fetch_preview = false;
                match result {
                    Ok(report) => {
                        self.discover.results = report.results;
                        self.discover.warnings = report.warnings;
                        self.discover.error = None;
                        self.discover.showing_remote_results = true;
                        self.discover.selected = 0;
                        self.discover.preview_scroll = 0;
                        self.discover.max_preview_scroll = 0;
                        if self.discover.results.is_empty() {
                            self.discover.preview = DiscoverPreviewState::Idle;
                        } else {
                            should_fetch_preview = true;
                        }
                    }
                    Err(err) => {
                        let detail = match &err.help {
                            Some(help) => format!("{} — {help}", err.summary),
                            None => err.summary,
                        };
                        self.discover.error = Some(detail);
                        self.discover.showing_remote_results = false;
                        if self.discover.feed_items.is_empty() {
                            self.discover.results.clear();
                            self.discover.selected = 0;
                            self.discover.preview = DiscoverPreviewState::Idle;
                        }
                        self.discover.warnings.clear();
                    }
                }
                if should_fetch_preview {
                    self.discover_request_preview_for_selected();
                }
            }
            WorkerOutcome::PreviewFetched {
                request_id,
                source,
                skill,
                result,
            } => {
                self.discover
                    .preview_cache
                    .insert((source, skill), result.clone());
                if request_id != self.discover.active_preview_id {
                    return;
                }
                self.discover.preview_scroll = 0;
                self.discover.max_preview_scroll = 0;
                self.discover.preview = match result {
                    Ok(preview) => DiscoverPreviewState::Loaded(Box::new(preview)),
                    Err(msg) => DiscoverPreviewState::Unavailable(msg),
                };
            }
            _ => {}
        }
    }

    #[cfg(test)]
    pub(crate) fn wait_for_worker_idle(&mut self, timeout: std::time::Duration) -> bool {
        use std::sync::mpsc::RecvTimeoutError;
        let deadline = std::time::Instant::now() + timeout;
        while self.is_busy() {
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            match self.worker.recv_timeout(deadline - now) {
                Ok(evt) => self.apply_worker_event(evt),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return false,
            }
        }
        self.poll_worker();
        true
    }

    pub(crate) fn apply_worker_event(&mut self, event: WorkerEvent) {
        match event {
            WorkerEvent::Progress { message } => {
                if let Some(job) = &mut self.active_job {
                    job.label = message;
                    job.tick = job.tick.wrapping_add(1);
                } else {
                    self.active_job = Some(ActiveJob::new(message));
                }
            }
            WorkerEvent::Finished(outcome) => {
                self.active_job = None;
                match *outcome {
                    WorkerOutcome::Refreshed { offline, result } => {
                        self.offline_mode = offline;
                        match result {
                            Ok(snapshot) => {
                                self.apply_snapshot(snapshot);
                                self.status_is_error = false;
                                if !self.has_manifest {
                                    self.status_message =
                                        "No skills-cli.toml found — press `I` to init or `a` to add a repository"
                                            .to_string();
                                } else {
                                    let mode = if offline { "offline" } else { "online" };
                                    let health = if self.report.ok {
                                        "all clean"
                                    } else {
                                        "attention needed"
                                    };
                                    self.status_message = format!("Refreshed ({mode}) — {health}");
                                }
                                self.log_activity(
                                    ActivityKind::Info,
                                    self.status_message.clone(),
                                    None,
                                );
                            }
                            Err(error) => {
                                self.record_error(error);
                            }
                        }
                    }
                    WorkerOutcome::Initialized { summary, snapshot } => {
                        if matches!(self.modal, ModalState::InitProject(_)) {
                            self.modal = ModalState::None;
                        }
                        self.apply_snapshot(snapshot);
                        self.status_is_error = false;
                        self.log_activity(ActivityKind::Success, summary.clone(), None);
                        self.status_message = summary;
                    }
                    WorkerOutcome::Installed { summary, snapshot }
                    | WorkerOutcome::Updated { summary, snapshot }
                    | WorkerOutcome::Linked { summary, snapshot }
                    | WorkerOutcome::Removed { summary, snapshot } => {
                        self.apply_snapshot(snapshot);
                        self.status_is_error = false;
                        self.log_activity(ActivityKind::Success, summary.clone(), None);
                        self.status_message = summary;
                    }
                    WorkerOutcome::Added {
                        repo_name,
                        skill_count,
                        scope,
                        snapshot,
                    } => {
                        let from_discover = self.discover.installing.take().is_some()
                            || self.active_view == ActiveView::Discover;
                        if matches!(self.modal, ModalState::AddRepo(_)) {
                            self.modal = ModalState::None;
                        }
                        if scope == self.active_scope {
                            self.collapsed_repos.remove(&repo_name);
                            self.apply_snapshot(snapshot);
                            self.select_repo_by_name(&repo_name);
                        } else {
                            self.sync_discover_installed_flags();
                        }
                        self.status_is_error = false;
                        let summary = if scope == InstallScope::Global {
                            format!("Added {repo_name} ({skill_count} skill(s)) [Global]")
                        } else {
                            format!("Added {repo_name} ({skill_count} skill(s))")
                        };
                        self.log_activity(ActivityKind::Success, summary.clone(), None);
                        self.status_message = summary;
                        if from_discover || scope != self.active_scope {
                            self.show_toast(
                                ToastKind::Success,
                                format!(
                                    "Installed {repo_name} to {} ({skill_count} skill(s))",
                                    scope.label()
                                ),
                            );
                        }
                    }
                    WorkerOutcome::Edited {
                        repo_name,
                        skill_count,
                        snapshot,
                    } => {
                        if matches!(self.modal, ModalState::AddRepo(_)) {
                            self.modal = ModalState::None;
                        }
                        self.collapsed_repos.remove(&repo_name);
                        self.apply_snapshot(snapshot);
                        self.select_repo_by_name(&repo_name);
                        self.status_is_error = false;
                        let summary = format!("Updated {repo_name} ({skill_count} skill(s))");
                        self.log_activity(ActivityKind::Success, summary.clone(), None);
                        self.status_message = summary;
                    }
                    WorkerOutcome::ActionFailed {
                        modal_target,
                        error,
                        snapshot,
                    } => {
                        if let Some(snap) = snapshot {
                            self.apply_snapshot(snap);
                        }
                        let inline = match &error.help {
                            Some(help) => format!("{} — {help}", error.summary),
                            None => error.summary.clone(),
                        };
                        match (modal_target, &mut self.modal) {
                            (ModalFailureTarget::RepoForm, ModalState::AddRepo(form)) => {
                                form.submitting = false;
                                form.inline_error = Some(inline);
                            }
                            (ModalFailureTarget::InitForm, ModalState::InitProject(form)) => {
                                form.submitting = false;
                                form.inline_error = Some(inline);
                            }
                            (ModalFailureTarget::Discover, _) => {
                                self.discover.installing = None;
                                self.discover.error = Some(inline);
                            }
                            _ => {}
                        }
                        if modal_target == ModalFailureTarget::Discover {
                            self.show_toast(ToastKind::Error, error.summary.clone());
                        }
                        self.record_error(error);
                    }
                    WorkerOutcome::SearchCompleted { .. }
                    | WorkerOutcome::LeaderboardLoaded { .. }
                    | WorkerOutcome::PreviewFetched { .. } => {}
                }
            }
        }
    }

    pub(crate) fn apply_snapshot(&mut self, snapshot: WorkspaceSnapshot) {
        self.store_dir = snapshot.store_dir;
        self.link_dir = snapshot.link_dir;
        self.has_manifest = snapshot.has_manifest;
        self.manifest_repos = snapshot.manifest_repos;
        self.repo_meta = snapshot
            .report
            .repos
            .iter()
            .map(|r| (r.repo.clone(), resolve_repo_meta(&r.source, &self.cwd)))
            .collect();
        self.skill_file_cache.clear();
        for repo in &snapshot.report.repos {
            for skill in &repo.skills {
                let abs_dir = self.cwd.join(&skill.store_path);
                let files = scan_skill_package_files(&abs_dir);
                self.skill_file_cache
                    .insert((repo.repo.clone(), skill.skill.clone()), files);
            }
        }
        self.report = snapshot.report;
        self.sync_discover_installed_flags();
        // Force rescan of package files in case install/update modified companion files on disk.
        self.cached_skill_dir = None;
        self.rebuild_entries();
    }

    /// Non-allocating check used by the footer status bar on every render.
    pub(crate) fn has_diagnostics(&self) -> bool {
        self.last_error.is_some()
            || self.report.link_error.is_some()
            || !self.report.stale_links.is_empty()
            || self.report.repos.iter().any(|r| {
                r.remote_error.is_some()
                    || r.unlocked
                    || r.skills.iter().any(|s| s.health != SkillHealth::Ok)
            })
    }

    pub(crate) fn log_activity(
        &mut self,
        kind: ActivityKind,
        summary: String,
        error: Option<ErrorRecord>,
    ) {
        self.activity_log.push(ActivityEntry {
            timestamp: current_hms_utc(),
            kind,
            summary,
            error,
        });
    }

    pub(crate) fn record_error(&mut self, error: ErrorRecord) {
        let summary = format!("{}: {}", error.title, error.summary);
        self.status_is_error = true;
        self.status_message.clone_from(&summary);
        self.log_activity(ActivityKind::Error, summary, Some(error.clone()));
        self.last_error = Some(error);
        self.drawer_tab = DrawerTab::Diagnostics;
        self.error_scroll = 0;
    }

    pub(crate) fn diagnostic_error_for_drawer(&self) -> Option<ErrorRecord> {
        if let Some(err) = &self.last_error {
            return Some(err.clone());
        }

        let mut sections = Vec::new();
        if let Some(link_err) = &self.report.link_error {
            sections.push(format!("Link error:\n  {link_err}"));
        }
        if !self.report.stale_links.is_empty() {
            sections.push(format!(
                "Stale managed symlinks (press `L` to prune/sync):\n  {}",
                self.report.stale_links.join(", ")
            ));
        }
        for repo in &self.report.repos {
            if let Some(rem_err) = &repo.remote_error {
                sections.push(format!("Remote error ({}):\n  {rem_err}", repo.repo));
            }
            if repo.unlocked {
                sections.push(format!(
                    "Unlocked repository ({}):\n  skills-cli.toml and skills-cli.lock differ — press `i` to install",
                    repo.repo
                ));
            }
            for skill in &repo.skills {
                if skill.health != SkillHealth::Ok {
                    sections.push(format!(
                        "Skill {}/{} is {} (store: {}, link: {})",
                        repo.repo, skill.skill, skill.health, skill.store_path, skill.link_path
                    ));
                }
            }
        }

        if sections.is_empty() {
            None
        } else {
            Some(ErrorRecord::custom(
                "Workspace Diagnostics",
                format!("{} issue(s) detected in workspace", sections.len()),
                sections.join("\n\n"),
            ))
        }
    }

    fn current_selection_key(&self) -> Option<SelectionKey> {
        match self.selected_entry()? {
            TreeEntry::Repo { repo_idx, .. } => self
                .report
                .repos
                .get(*repo_idx)
                .map(|r| SelectionKey::Repo(r.repo.clone())),
            TreeEntry::Skill {
                repo_idx,
                skill_idx,
                ..
            } => {
                let repo = self.report.repos.get(*repo_idx)?;
                let skill = repo.skills.get(*skill_idx)?;
                Some(SelectionKey::Skill(repo.repo.clone(), skill.skill.clone()))
            }
            TreeEntry::File {
                repo_idx,
                skill_idx,
                rel_path,
                ..
            } => {
                let repo = self.report.repos.get(*repo_idx)?;
                let skill = repo.skills.get(*skill_idx)?;
                Some(SelectionKey::File(
                    repo.repo.clone(),
                    skill.skill.clone(),
                    rel_path.clone(),
                ))
            }
        }
    }

    pub(crate) fn rebuild_entries(&mut self) {
        let prev_key = self.current_selection_key();
        let prev_idx = self.list_state.selected().unwrap_or(0);
        let prev_skill_path = self.selected_skill().map(|s| s.store_path.clone());

        self.entries.clear();
        self.visible_repo_count = 0;

        let query = self.search_input.value.trim();
        let has_query = !query.is_empty();

        struct MatchedSkill {
            skill_idx: usize,
            name_matches: Vec<usize>,
            file_count: usize,
            matching_files: Vec<(usize, String, u64, bool, Vec<usize>)>,
        }

        for (repo_idx, repo) in self.report.repos.iter().enumerate() {
            let repo_has_issue = repo.unlocked || repo.remote_error.is_some();
            let repo_name_match = if has_query {
                match_query(&repo.repo, query)
            } else {
                Some((0, Vec::new()))
            };
            let repo_source_match = if has_query && repo_name_match.is_none() {
                match_query(&repo.source, query).map(|(s, _)| (s, Vec::new()))
            } else {
                None
            };
            let repo_direct_match = repo_name_match.clone().or(repo_source_match);

            let mut matching_skills: Vec<MatchedSkill> = Vec::new();
            for (skill_idx, skill) in repo.skills.iter().enumerate() {
                let qf_ok = match self.quick_filter {
                    QuickFilter::All => true,
                    QuickFilter::Updates => repo.update_available,
                    QuickFilter::Issues => repo_has_issue || skill.health != SkillHealth::Ok,
                };
                if !qf_ok {
                    continue;
                }

                let skill_files = self
                    .skill_file_cache
                    .get(&(repo.repo.clone(), skill.skill.clone()));
                let file_count = skill_files.map_or(1, Vec::len).max(1);

                let mut matched_files = Vec::new();
                if has_query
                    && let Some(files) = skill_files
                    && !files.is_empty()
                {
                    for (f_idx, f) in files.iter().enumerate() {
                        if let Some((_, f_indices)) = match_query(&f.rel_path, query) {
                            matched_files.push((
                                f_idx,
                                f.rel_path.clone(),
                                f.size_bytes,
                                f.is_markdown,
                                f_indices,
                            ));
                        }
                    }
                }

                if has_query {
                    if let Some((_, indices)) = match_query(&skill.skill, query) {
                        matching_skills.push(MatchedSkill {
                            skill_idx,
                            name_matches: indices,
                            file_count,
                            matching_files: matched_files,
                        });
                    } else if (skill.link_name != skill.skill
                        && match_query(&skill.link_name, query).is_some())
                        || repo_direct_match.is_some()
                        || !matched_files.is_empty()
                    {
                        matching_skills.push(MatchedSkill {
                            skill_idx,
                            name_matches: Vec::new(),
                            file_count,
                            matching_files: matched_files,
                        });
                    }
                } else {
                    matching_skills.push(MatchedSkill {
                        skill_idx,
                        name_matches: Vec::new(),
                        file_count,
                        matching_files: Vec::new(),
                    });
                }
            }

            let repo_passes_qf = match self.quick_filter {
                QuickFilter::All => true,
                QuickFilter::Updates => repo.update_available,
                QuickFilter::Issues => repo_has_issue || !matching_skills.is_empty(),
            };

            let include_repo = if !matching_skills.is_empty() {
                true
            } else {
                repo_passes_qf && (!has_query || repo_direct_match.is_some())
            };

            if !include_repo {
                continue;
            }

            self.visible_repo_count += 1;
            self.entries.push(TreeEntry::Repo {
                repo_idx,
                name_matches: repo_name_match.map(|(_, m)| m).unwrap_or_default(),
            });

            let is_collapsed = self.collapsed_repos.contains(&repo.repo);
            let show_children = !is_collapsed || (has_query && !matching_skills.is_empty());
            if show_children {
                let total_children = matching_skills.len();
                for (pos, ms) in matching_skills.into_iter().enumerate() {
                    let skill_is_last = pos + 1 == total_children;
                    let skill_name = &repo.skills[ms.skill_idx].skill;
                    let skill_expanded = self
                        .expanded_skills
                        .contains(&(repo.repo.clone(), skill_name.clone()));

                    self.entries.push(TreeEntry::Skill {
                        repo_idx,
                        skill_idx: ms.skill_idx,
                        file_count: ms.file_count,
                        is_last: skill_is_last,
                        name_matches: ms.name_matches,
                    });

                    if has_query && !ms.matching_files.is_empty() {
                        let total_files = ms.matching_files.len();
                        for (fpos, (file_idx, rel_path, size_bytes, is_markdown, f_matches)) in
                            ms.matching_files.into_iter().enumerate()
                        {
                            self.entries.push(TreeEntry::File {
                                repo_idx,
                                skill_idx: ms.skill_idx,
                                file_idx,
                                rel_path,
                                size_bytes,
                                is_markdown,
                                parent_is_last: skill_is_last,
                                is_last: fpos + 1 == total_files,
                                name_matches: f_matches,
                            });
                        }
                    } else if skill_expanded
                        && let Some(files) = self
                            .skill_file_cache
                            .get(&(repo.repo.clone(), skill_name.clone()))
                        && !files.is_empty()
                    {
                        let total_files = files.len();
                        for (file_idx, f) in files.iter().enumerate() {
                            self.entries.push(TreeEntry::File {
                                repo_idx,
                                skill_idx: ms.skill_idx,
                                file_idx,
                                rel_path: f.rel_path.clone(),
                                size_bytes: f.size_bytes,
                                is_markdown: f.is_markdown,
                                parent_is_last: skill_is_last,
                                is_last: file_idx + 1 == total_files,
                                name_matches: Vec::new(),
                            });
                        }
                    }
                }
            }
        }

        if self.entries.is_empty() {
            self.list_state.select(None);
        } else {
            let restored = prev_key
                .as_ref()
                .and_then(|key| self.find_entry_for_key(key))
                .unwrap_or_else(|| prev_idx.min(self.entries.len() - 1));
            self.list_state.select(Some(restored));
        }

        let current_skill_path = self.selected_skill().map(|s| s.store_path.clone());
        if current_skill_path != prev_skill_path {
            self.preview_scroll = 0;
        }
        self.reload_preview();
    }

    fn find_entry_for_key(&self, key: &SelectionKey) -> Option<usize> {
        match key {
            SelectionKey::Repo(target_repo) => self.entries.iter().position(|entry| {
                matches!(entry, TreeEntry::Repo { repo_idx, .. }
                    if self.report.repos.get(*repo_idx).is_some_and(|r| &r.repo == target_repo))
            }),
            SelectionKey::Skill(target_repo, target_skill) => self
                .entries
                .iter()
                .position(|entry| {
                    matches!(entry, TreeEntry::Skill { repo_idx, skill_idx, .. }
                        if self.report.repos.get(*repo_idx).is_some_and(|r| {
                            &r.repo == target_repo
                                && r.skills.get(*skill_idx).is_some_and(|s| &s.skill == target_skill)
                        }))
                })
                .or_else(|| {
                    self.entries.iter().position(|entry| {
                        matches!(entry, TreeEntry::Repo { repo_idx, .. }
                            if self.report.repos.get(*repo_idx).is_some_and(|r| &r.repo == target_repo))
                    })
                }),
            SelectionKey::File(target_repo, target_skill, target_file) => self
                .entries
                .iter()
                .position(|entry| {
                    matches!(entry, TreeEntry::File { repo_idx, skill_idx, rel_path, .. }
                        if rel_path == target_file
                            && self.report.repos.get(*repo_idx).is_some_and(|r| {
                                &r.repo == target_repo
                                    && r.skills.get(*skill_idx).is_some_and(|s| &s.skill == target_skill)
                            }))
                })
                .or_else(|| {
                    self.find_entry_for_key(&SelectionKey::Skill(
                        target_repo.clone(),
                        target_skill.clone(),
                    ))
                }),
        }
    }

    pub(crate) fn select_repo_by_name(&mut self, repo_name: &str) {
        if let Some(idx) = self.entries.iter().position(|entry| {
            matches!(entry, TreeEntry::Repo { repo_idx, .. }
                if self.report.repos.get(*repo_idx).is_some_and(|r| r.repo == repo_name))
        }) {
            self.list_state.select(Some(idx));
            self.preview_scroll = 0;
            self.reload_preview();
        }
    }

    pub(crate) fn select_skill_by_name(&mut self, repo_name: &str, skill_name: &str) {
        if self.collapsed_repos.remove(repo_name) {
            self.rebuild_entries();
        }
        if let Some(idx) = self.entries.iter().position(|entry| {
            matches!(entry, TreeEntry::Skill { repo_idx, skill_idx, .. }
            if self.report.repos.get(*repo_idx).is_some_and(|r| {
                r.repo == repo_name
                    && r.skills.get(*skill_idx).is_some_and(|s| s.skill == skill_name)
            }))
        }) {
            self.list_state.select(Some(idx));
            self.preview_scroll = 0;
            self.reload_preview();
        }
    }

    pub(crate) fn clear_hover(&mut self) {
        self.hovered_pane = None;
        self.hovered_header_button = None;
        self.hovered_tree_row = None;
        self.hovered_footer_button = None;
        self.hovered_inline_button = None;
        self.hovered_link_target = None;
        self.hovered_skill_details_control = None;
        self.hovered_filter_button = None;
        self.hovered_file_tab = None;
        self.hovered_repo_skill_row = None;
        self.hovered_drawer_tab = None;
        self.hovered_status_row = false;
        self.hovered_menubar_item = None;
        self.hovered_modal_target = None;
        self.hovered_discover_target = None;
    }

    pub(crate) fn toggle_skill_details_collapse(&mut self) {
        self.skill_details_mode = match self.skill_details_mode {
            SkillDetailsMode::Expanded => SkillDetailsMode::Collapsed,
            SkillDetailsMode::Collapsed | SkillDetailsMode::Hidden => SkillDetailsMode::Expanded,
        };
        self.skill_details_scroll = 0;
        self.status_is_error = false;
        self.status_message = format!("Skill Details panel: {}", self.skill_details_mode);
    }

    pub(crate) fn toggle_skill_details_visible(&mut self) {
        self.skill_details_mode = match self.skill_details_mode {
            SkillDetailsMode::Hidden => SkillDetailsMode::Expanded,
            SkillDetailsMode::Expanded | SkillDetailsMode::Collapsed => SkillDetailsMode::Hidden,
        };
        self.skill_details_scroll = 0;
        self.status_is_error = false;
        self.status_message = format!("Skill Details panel: {}", self.skill_details_mode);
    }

    pub(crate) fn execute_skill_details_control(&mut self, control: SkillDetailsControl) {
        match control {
            SkillDetailsControl::ToggleCollapse => self.toggle_skill_details_collapse(),
            SkillDetailsControl::ToggleHide => {
                self.skill_details_mode = SkillDetailsMode::Hidden;
                self.status_is_error = false;
                self.status_message = "Skill Details panel hidden (press M to restore)".to_string();
            }
            SkillDetailsControl::ShowDetails => {
                self.skill_details_mode = SkillDetailsMode::Expanded;
                self.status_is_error = false;
                self.status_message = "Skill Details panel restored".to_string();
            }
        }
    }

    pub(crate) fn adjust_skill_details_height(&mut self, delta_rows: i16) {
        self.skill_details_mode = SkillDetailsMode::Expanded;
        let cur = i16::try_from(
            self.skill_details_height
                .or_else(|| self.regions.skill_details_outer.map(|r| r.height))
                .unwrap_or(7),
        )
        .unwrap_or(7);
        let max_h = i16::try_from(
            self.regions
                .detail_outer
                .height
                .saturating_sub(6)
                .clamp(4, 22),
        )
        .unwrap_or(14);
        let next = u16::try_from((cur + delta_rows).clamp(4, max_h)).unwrap_or(7);
        self.skill_details_height = Some(next);
        self.status_is_error = false;
        self.status_message = format!("Skill Details height: {next} rows (= to reset)");
    }

    pub(crate) fn reset_skill_details_height(&mut self) {
        self.skill_details_height = None;
        self.skill_details_scroll = 0;
        self.status_is_error = false;
        self.status_message = "Skill Details height reset to auto-fit".to_string();
    }

    pub(crate) fn set_skill_details_height_from_pointer(&mut self, y: u16) {
        let right = self.regions.detail_outer;
        if right.height < 10 {
            return;
        }
        self.skill_details_mode = SkillDetailsMode::Expanded;
        let max_h = right.height.saturating_sub(6).clamp(4, 22);
        let desired = y.saturating_sub(right.y).saturating_add(1).clamp(4, max_h);
        self.skill_details_height = Some(desired);
    }

    pub(crate) fn scroll_skill_details(&mut self, delta: i16) {
        if delta >= 0 {
            self.skill_details_scroll = self
                .skill_details_scroll
                .saturating_add(delta.unsigned_abs())
                .min(self.max_skill_details_scroll);
        } else {
            self.skill_details_scroll = self
                .skill_details_scroll
                .saturating_sub(delta.unsigned_abs());
        }
    }

    pub(crate) fn adjust_split_ratio(&mut self, delta_pct: i16) {
        let base = i16::try_from(self.effective_split_pct()).unwrap_or(38);
        let next = u16::try_from((base + delta_pct).clamp(22, 72)).unwrap_or(38);
        self.split_ratio_pct = Some(next);
        self.status_is_error = false;
        self.status_message = format!("Panel split: {next}% / {}% (= to reset)", 100 - next);
    }

    pub(crate) fn reset_split_ratio(&mut self) {
        self.split_ratio_pct = None;
        self.skill_details_height = None;
        self.drawer_height_rows = None;
        self.status_is_error = false;
        self.status_message = "Panel layout reset to default".to_string();
    }

    pub(crate) fn effective_split_pct(&self) -> u16 {
        if let Some(pct) = self.split_ratio_pct {
            return pct.clamp(22, 72);
        }
        let body = self.regions.body_area;
        if body.width > 0 && body.width < 88 {
            if self.focus == PaneFocus::Tree {
                46
            } else {
                36
            }
        } else if body.width >= 88 && self.regions.tree_outer.width > 0 {
            let pct = u32::from(self.regions.tree_outer.width) * 100 / u32::from(body.width);
            u16::try_from(pct).unwrap_or(38).clamp(22, 72)
        } else {
            38
        }
    }

    pub(crate) fn set_split_from_pointer(&mut self, x: u16, y: u16) {
        let body = self.regions.body_area;
        if body.width < 10 || body.height < 6 {
            return;
        }
        let pct = if body.width < 88 {
            let rel_y = u32::from(y.saturating_sub(body.y) + 1);
            u16::try_from((rel_y * 100) / u32::from(body.height)).unwrap_or(46)
        } else {
            let rel_x = u32::from(x.saturating_sub(body.x) + 1);
            u16::try_from((rel_x * 100) / u32::from(body.width)).unwrap_or(38)
        };
        let clamped = pct.clamp(22, 72);
        self.split_ratio_pct = Some(clamped);
    }

    pub(crate) fn set_drawer_height_from_pointer(&mut self, y: u16) {
        let body = self.regions.body_area;
        if body.height < 8 {
            return;
        }
        let bottom = body.y.saturating_add(body.height);
        let desired = bottom
            .saturating_sub(y)
            .clamp(6, body.height.saturating_sub(4).max(6));
        self.drawer_height_rows = Some(desired);
    }

    pub(crate) fn open_document_outline(&mut self) {
        if self.selected_skill().is_none() {
            self.status_is_error = false;
            self.status_message = "Select a skill to browse its Markdown outline".to_string();
            return;
        }
        if self.preview_cache.base_headings.is_empty() {
            self.status_is_error = false;
            self.status_message = "No Markdown headings in the active file".to_string();
            return;
        }
        let (cur_scroll, return_to_reader) = match self.modal {
            ModalState::FullscreenReader { scroll, .. } => (scroll, true),
            _ => (self.preview_scroll, false),
        };
        let active_idx = self
            .preview_cache
            .base_headings
            .iter()
            .rposition(|h| h.line_idx <= cur_scroll)
            .unwrap_or(0);
        self.modal = ModalState::DocumentOutline(OutlinePickerState {
            query: TextInput::default(),
            selected: active_idx,
            return_to_reader,
        });
    }

    pub(crate) fn jump_to_outline_line(&mut self, line_idx: u16, return_to_reader: bool) {
        self.preview_scroll = line_idx.min(self.max_preview_scroll);
        if return_to_reader {
            self.modal = ModalState::FullscreenReader {
                scroll: line_idx,
                max_scroll: self.max_preview_scroll,
            };
        } else {
            self.modal = ModalState::None;
            self.focus = PaneFocus::Preview;
        }
    }

    pub(crate) fn doc_headings(&self) -> &[DocHeading] {
        &self.preview_cache.base_headings
    }

    pub(crate) fn doc_code_blocks(&self) -> &[DocCodeBlock] {
        &self.preview_cache.base_code_blocks
    }

    pub(crate) fn show_toast(&mut self, kind: ToastKind, message: impl Into<String>) {
        let duration = match kind {
            ToastKind::Success => Duration::from_millis(2400),
            ToastKind::Error => Duration::from_millis(3600),
        };
        self.toast = Some(ToastNotice {
            kind,
            message: message.into(),
            created_at: Instant::now(),
            duration,
        });
    }

    pub(crate) fn has_active_toast(&self) -> bool {
        self.toast.is_some() || self.copied_code_feedback.is_some()
    }

    pub(crate) fn expire_toast_if_needed(&mut self) -> bool {
        let now = Instant::now();
        let mut changed = false;
        if let Some(toast) = &self.toast
            && now.saturating_duration_since(toast.created_at) >= toast.duration
        {
            self.toast = None;
            changed = true;
        }
        if let Some(fb) = self.copied_code_feedback
            && now.saturating_duration_since(fb.copied_at) >= Duration::from_millis(2400)
        {
            self.copied_code_feedback = None;
            changed = true;
        }
        changed
    }

    pub(crate) fn is_code_block_recently_copied(&self, header_line_idx: u16) -> bool {
        self.copied_code_feedback.is_some_and(|fb| {
            fb.preview_rev == self.preview_rev
                && fb.header_line_idx == header_line_idx
                && fb.copied_at.elapsed() < Duration::from_millis(2400)
        })
    }

    pub(crate) fn active_doc_heading(&self, scroll: u16) -> Option<&DocHeading> {
        let headings = &self.preview_cache.base_headings;
        if headings.is_empty() {
            return None;
        }
        headings
            .iter()
            .rfind(|h| h.line_idx <= scroll)
            .or_else(|| headings.first())
    }

    pub(crate) fn execute_header_action(&mut self, action: HeaderAction) {
        match action {
            HeaderAction::SetScope(scope) => self.switch_scope(scope),
            HeaderAction::ToggleDiagnostics => self.toggle_diagnostics_drawer(),
            HeaderAction::FilterAll => {
                self.active_view = ActiveView::Installed;
                self.set_quick_filter(QuickFilter::All);
            }
            HeaderAction::FilterUpdates => {
                self.active_view = ActiveView::Installed;
                self.set_quick_filter(QuickFilter::Updates);
            }
            HeaderAction::FilterIssues => {
                self.active_view = ActiveView::Installed;
                if self.report.repos.iter().any(|r| {
                    r.unlocked
                        || r.remote_error.is_some()
                        || r.skills.iter().any(|s| s.health != SkillHealth::Ok)
                }) {
                    self.set_quick_filter(QuickFilter::Issues);
                } else {
                    self.toggle_diagnostics_drawer();
                }
            }
            HeaderAction::CheckUpstream => self.request_refresh(false),
        }
    }

    pub(crate) fn set_quick_filter(&mut self, filter: QuickFilter) {
        if self.quick_filter != filter {
            self.quick_filter = filter;
            self.rebuild_entries();
        }
        self.status_is_error = false;
        self.status_message = format!("Filter: {}", self.quick_filter);
    }

    pub(crate) fn select_skill_file(&mut self, idx: usize) {
        if idx >= self.skill_files.len() || idx == self.selected_file_idx {
            return;
        }
        self.selected_file_idx = idx;
        self.preview_scroll = 0;
        if let ModalState::FullscreenReader { scroll, .. } = &mut self.modal {
            *scroll = 0;
        }
        if !self.preview_search_input.is_empty() {
            self.preview_match_idx = 0;
            self.preview_search_needs_jump = true;
        }
        self.load_active_skill_file();
        self.sync_tree_selection_to_file_idx(idx);
        if let Some(rel_path) = self.active_skill_file().map(|f| f.rel_path.clone()) {
            self.status_is_error = false;
            self.status_message = format!(
                "File [{}/{}]: {rel_path}",
                self.selected_file_idx + 1,
                self.skill_files.len(),
            );
        }
    }

    fn sync_tree_selection_to_file_idx(&mut self, file_idx: usize) {
        let coords = match self.selected_entry() {
            Some(TreeEntry::File {
                repo_idx,
                skill_idx,
                ..
            }) => Some((*repo_idx, *skill_idx)),
            _ => None,
        };
        if let Some((repo_idx, skill_idx)) = coords
            && let Some(pos) = self.entries.iter().position(|e| {
                matches!(e, TreeEntry::File { repo_idx: r, skill_idx: s, file_idx: f, .. }
                    if *r == repo_idx && *s == skill_idx && *f == file_idx)
            })
        {
            self.list_state.select(Some(pos));
        }
    }

    pub(crate) fn open_file_picker(&mut self) {
        if self.selected_skill().is_none() {
            self.status_is_error = false;
            self.status_message = "Select a skill to browse its files".to_string();
            return;
        }
        self.modal = ModalState::FilePicker(FilePickerState {
            query: TextInput::default(),
            selected: self.selected_file_idx,
        });
    }

    pub(crate) fn execute_modal_hit(&mut self, action: ModalHitAction) {
        match action {
            ModalHitAction::PaletteExecute { action: pa, .. } => {
                self.hovered_modal_target = None;
                self.execute_palette_action(pa);
            }
            ModalHitAction::PickFile { file_idx, .. } => {
                self.hovered_modal_target = None;
                self.modal = ModalState::None;
                self.select_skill_file(file_idx);
            }
            ModalHitAction::JumpHeading { line_idx, .. } => {
                self.hovered_modal_target = None;
                let return_to_reader = match &self.modal {
                    ModalState::DocumentOutline(st) => st.return_to_reader,
                    _ => false,
                };
                self.jump_to_outline_line(line_idx, return_to_reader);
            }
            ModalHitAction::ConfirmYes => {
                self.hovered_modal_target = None;
                self.confirm_remove();
            }
            ModalHitAction::ConfirmNo => {
                self.hovered_modal_target = None;
                self.modal = ModalState::None;
                self.status_is_error = false;
                self.status_message = "Removal cancelled".to_string();
            }
            ModalHitAction::SelectAddField(field) => {
                if let ModalState::AddRepo(form) = &mut self.modal
                    && !form.submitting
                {
                    form.active_field = field;
                }
            }
            ModalHitAction::SetAddScope(scope) => {
                if let ModalState::AddRepo(form) = &mut self.modal
                    && !form.submitting
                    && !form.is_edit()
                {
                    form.active_field = AddField::Scope;
                    form.target_scope = scope;
                    form.inline_error = None;
                }
            }
            ModalHitAction::SelectInitField(field) => {
                if let ModalState::InitProject(form) = &mut self.modal
                    && !form.submitting
                {
                    form.active_field = field;
                }
            }
            ModalHitAction::ToggleInitMise => {
                if let ModalState::InitProject(form) = &mut self.modal
                    && !form.submitting
                {
                    form.active_field = InitField::MiseToggle;
                    form.mise = !form.mise;
                    form.inline_error = None;
                }
            }
            ModalHitAction::SetInitMiseMode(mode) => {
                if let ModalState::InitProject(form) = &mut self.modal
                    && !form.submitting
                {
                    form.active_field = InitField::MiseMode;
                    form.mise = true;
                    form.mise_mode = mode;
                    form.inline_error = None;
                }
            }
            ModalHitAction::SelectFileTab(idx) => {
                self.select_skill_file(idx);
            }
            ModalHitAction::CopyCodeBlock {
                lang,
                content,
                header_line_idx,
            } => {
                self.copy_code_block(&lang, &content, header_line_idx);
            }
            ModalHitAction::CloseModal => {
                let can_close = match &self.modal {
                    ModalState::AddRepo(f) => !f.submitting,
                    ModalState::InitProject(f) => !f.submitting,
                    _ => true,
                };
                if can_close {
                    if let ModalState::FullscreenReader { scroll, .. } = self.modal {
                        self.preview_scroll = scroll.min(self.max_preview_scroll);
                    }
                    if let ModalState::DocumentOutline(st) = &self.modal
                        && st.return_to_reader
                    {
                        self.modal = ModalState::FullscreenReader {
                            scroll: self.preview_scroll,
                            max_scroll: self.max_preview_scroll,
                        };
                        self.hovered_modal_target = None;
                        return;
                    }
                    self.modal = ModalState::None;
                    self.hovered_modal_target = None;
                }
            }
        }
    }
    pub(crate) fn active_skill_file(&self) -> Option<&SkillPackageFile> {
        self.skill_files.get(self.selected_file_idx)
    }

    pub(crate) fn cycle_skill_file(&mut self, forward: bool) {
        if self.selected_skill().is_none() {
            self.status_is_error = false;
            self.status_message = "Select a skill to browse its package files".to_string();
            return;
        }
        if self.skill_files.len() <= 1 {
            self.status_is_error = false;
            self.status_message = "No companion files alongside SKILL.md".to_string();
            return;
        }
        let total = self.skill_files.len();
        self.selected_file_idx = if forward {
            (self.selected_file_idx + 1) % total
        } else {
            (self.selected_file_idx + total - 1) % total
        };
        self.preview_scroll = 0;
        if let ModalState::FullscreenReader { scroll, .. } = &mut self.modal {
            *scroll = 0;
        }
        if !self.preview_search_input.is_empty() {
            self.preview_match_idx = 0;
            self.preview_search_needs_jump = true;
        }
        self.load_active_skill_file();
        self.sync_tree_selection_to_file_idx(self.selected_file_idx);
        if let Some(rel_path) = self.active_skill_file().map(|f| f.rel_path.clone()) {
            self.status_is_error = false;
            self.status_message = format!(
                "File [{}/{}]: {rel_path}",
                self.selected_file_idx + 1,
                total,
            );
        }
    }

    fn bump_preview_rev(&mut self) {
        self.preview_rev = self.preview_rev.wrapping_add(1);
    }

    /// Returns cached, pre-wrapped (and optionally search-highlighted) preview lines for `pane_width`.
    /// Avoids re-parsing Markdown, re-wrapping paragraphs/tables, and rescanning search terms per frame.
    pub(crate) fn cached_preview_lines(
        &mut self,
        pane_width: usize,
        wrap_fallback: fn(&[Line<'_>], usize) -> Vec<Line<'static>>,
    ) -> &[Line<'static>] {
        let theme = self.theme;
        let base_key = PreviewBaseKey {
            rev: self.preview_rev,
            pane_width,
            theme_gen: theme.generation(),
        };

        if self.preview_cache.base_key.as_ref() != Some(&base_key) {
            let (lines, headings, code_blocks) = match &self.preview_content {
                Some(PreviewContent::Markdown(doc)) => {
                    let rendered = render_skill_doc_with_metadata(doc, theme, pane_width);
                    (rendered.lines, rendered.headings, rendered.code_blocks)
                }
                Some(PreviewContent::Code { rel_path, content }) => {
                    let rendered =
                        render_numbered_file_with_metadata(rel_path, content, theme, pane_width);
                    (rendered.lines, rendered.headings, rendered.code_blocks)
                }
                Some(PreviewContent::Skipped { reason }) => (
                    wrap_fallback(
                        &[Line::from(ratatui::text::Span::styled(
                            reason.clone(),
                            theme.warn(),
                        ))],
                        pane_width,
                    ),
                    Vec::new(),
                    Vec::new(),
                ),
                None => {
                    let fallback = if let Some(err) = &self.preview_load_error {
                        wrap_fallback(
                            &[Line::from(ratatui::text::Span::styled(
                                err.clone(),
                                theme.warn(),
                            ))],
                            pane_width,
                        )
                    } else {
                        vec![Line::from(ratatui::text::Span::styled(
                            "(No SKILL.md)",
                            theme.muted(),
                        ))]
                    };
                    (fallback, Vec::new(), Vec::new())
                }
            };
            self.preview_cache.base_lines = lines;
            self.preview_cache.base_headings = headings;
            self.preview_cache.base_code_blocks = code_blocks;
            self.preview_cache.base_key = Some(base_key.clone());
            self.preview_cache.search_key = None;
        }

        let query = self.preview_search_input.value.trim();
        if query.is_empty() {
            if !self.preview_match_lines.is_empty() {
                self.preview_match_lines.clear();
            }
            self.preview_match_idx = 0;
            return &self.preview_cache.base_lines;
        }

        let search_key = PreviewSearchKey {
            base: base_key,
            query: query.to_string(),
            match_idx: self.preview_match_idx,
        };
        if self.preview_cache.search_key.as_ref() != Some(&search_key) {
            let (mut highlighted, mut matches) = highlight_lines_for_search(
                &self.preview_cache.base_lines,
                query,
                self.preview_match_idx,
                theme,
            );
            if !matches.is_empty() && self.preview_match_idx >= matches.len() {
                self.preview_match_idx = 0;
                let (rehighlighted, rematches) =
                    highlight_lines_for_search(&self.preview_cache.base_lines, query, 0, theme);
                highlighted = rehighlighted;
                matches = rematches;
            }
            self.preview_cache.highlighted_lines = highlighted;
            self.preview_cache.match_lines = matches;
            self.preview_cache.search_key = Some(PreviewSearchKey {
                base: search_key.base,
                query: search_key.query,
                match_idx: self.preview_match_idx,
            });
            self.preview_match_lines
                .clone_from(&self.preview_cache.match_lines);
        }

        &self.preview_cache.highlighted_lines
    }

    pub(crate) fn reload_preview(&mut self) {
        let Some((repo_name, skill_name, store_rel)) = self
            .selected_skill()
            .map(|s| (s.repo.clone(), s.skill.clone(), s.store_path.clone()))
        else {
            self.cached_skill_dir = None;
            self.skill_files.clear();
            self.selected_file_idx = 0;
            self.preview_content = None;
            self.preview_load_error = None;
            self.bump_preview_rev();
            return;
        };

        let explicit_file_idx = match self.selected_entry() {
            Some(TreeEntry::File { file_idx, .. }) => Some(*file_idx),
            _ => None,
        };

        if self.cached_skill_dir.as_deref() != Some(store_rel.as_str()) {
            let prev_rel = self.active_skill_file().map(|f| f.rel_path.clone());
            let abs_dir = self.cwd.join(&store_rel);
            let scanned = scan_skill_package_files(&abs_dir);
            self.skill_file_cache
                .insert((repo_name, skill_name), scanned.clone());
            self.skill_files = scanned;
            self.cached_skill_dir = Some(store_rel);
            self.selected_file_idx = explicit_file_idx
                .filter(|&i| i < self.skill_files.len())
                .or_else(|| {
                    prev_rel.and_then(|rel| self.skill_files.iter().position(|f| f.rel_path == rel))
                })
                .unwrap_or(0);
            self.preview_match_idx = 0;
            if !self.preview_search_input.is_empty() {
                self.preview_search_needs_jump = true;
            }
        } else if let Some(fidx) = explicit_file_idx
            && fidx < self.skill_files.len()
        {
            self.selected_file_idx = fidx;
        }
        self.load_active_skill_file();
    }

    fn load_active_skill_file(&mut self) {
        self.bump_preview_rev();
        let Some(store_rel) = self.selected_skill().map(|s| s.store_path.clone()) else {
            self.preview_content = None;
            self.preview_load_error = None;
            return;
        };
        let rel_path = self
            .active_skill_file()
            .map(|f| f.rel_path.clone())
            .unwrap_or_else(|| "SKILL.md".to_string());
        let is_md = self.active_skill_file().is_none_or(|f| f.is_markdown);
        let full_path = self.cwd.join(store_rel).join(&rel_path);

        let meta = match fs::symlink_metadata(&full_path) {
            Ok(m) => m,
            Err(err) => {
                self.preview_content = None;
                self.preview_load_error =
                    Some(format!("Could not read {}: {err}", full_path.display()));
                return;
            }
        };

        if meta.file_type().is_symlink() {
            self.preview_load_error = None;
            self.preview_content = Some(PreviewContent::Skipped {
                reason: format!("Skipping symlink \"{rel_path}\" inside skill directory"),
            });
            return;
        }

        if meta.len() > MAX_PREVIEW_FILE_BYTES {
            self.preview_load_error = None;
            self.preview_content = Some(PreviewContent::Skipped {
                reason: format!(
                    "Skipping oversized file \"{rel_path}\" ({} KiB > {} KiB preview limit)",
                    meta.len() / 1024,
                    MAX_PREVIEW_FILE_BYTES / 1024
                ),
            });
            return;
        }

        let bytes = match xx::file::read(&full_path) {
            Ok(b) => b,
            Err(err) => {
                self.preview_content = None;
                self.preview_load_error = Some(err.to_string());
                return;
            }
        };

        if bytes.contains(&0) {
            self.preview_load_error = None;
            self.preview_content = Some(PreviewContent::Skipped {
                reason: format!(
                    "Binary file \"{rel_path}\" ({} B) — text preview skipped",
                    bytes.len()
                ),
            });
            return;
        }

        let Ok(raw) = std::str::from_utf8(&bytes) else {
            self.preview_load_error = None;
            self.preview_content = Some(PreviewContent::Skipped {
                reason: format!(
                    "Non-UTF-8 file \"{rel_path}\" ({} B) — text preview skipped",
                    bytes.len()
                ),
            });
            return;
        };

        self.preview_load_error = None;
        if is_md {
            let parsed = parse_skill_doc(raw);
            self.preview_content = Some(PreviewContent::Markdown(parsed));
        } else {
            self.preview_content = Some(PreviewContent::Code {
                rel_path,
                content: raw.to_string(),
            });
        }
    }

    pub(crate) fn jump_preview_match(&mut self, forward: bool) {
        let total = self.preview_match_lines.len();
        if total == 0 {
            return;
        }
        self.preview_match_idx = if forward {
            (self.preview_match_idx + 1) % total
        } else {
            (self.preview_match_idx + total - 1) % total
        };
        self.preview_search_needs_jump = true;
    }

    pub(crate) fn clear_preview_search(&mut self) {
        self.preview_search_active = false;
        self.preview_search_input.clear();
        self.preview_match_lines.clear();
        self.preview_match_idx = 0;
        self.preview_search_needs_jump = false;
    }
    pub(crate) fn selected_entry(&self) -> Option<&TreeEntry> {
        let idx = self.list_state.selected()?;
        self.entries.get(idx)
    }

    pub(crate) fn selected_repo(&self) -> Option<&RepoCheckStatus> {
        match self.selected_entry()? {
            TreeEntry::Repo { repo_idx, .. }
            | TreeEntry::Skill { repo_idx, .. }
            | TreeEntry::File { repo_idx, .. } => self.report.repos.get(*repo_idx),
        }
    }

    pub(crate) fn selected_skill(&self) -> Option<&SkillStatusEntry> {
        match self.selected_entry()? {
            TreeEntry::Skill {
                repo_idx,
                skill_idx,
                ..
            }
            | TreeEntry::File {
                repo_idx,
                skill_idx,
                ..
            } => self
                .report
                .repos
                .get(*repo_idx)
                .and_then(|r| r.skills.get(*skill_idx)),
            TreeEntry::Repo { .. } => None,
        }
    }

    pub(crate) fn move_selection(&mut self, delta: isize) {
        if self.entries.is_empty() {
            return;
        }
        let current = isize::try_from(self.list_state.selected().unwrap_or(0)).unwrap_or(0);
        let max = isize::try_from(self.entries.len() - 1).unwrap_or(0);
        let next = usize::try_from((current + delta).clamp(0, max)).unwrap_or(0);
        if self.list_state.selected() != Some(next) {
            self.list_state.select(Some(next));
            self.preview_scroll = 0;
            self.reload_preview();
        }
    }

    pub(crate) fn select_index(&mut self, idx: usize) {
        if idx < self.entries.len() && self.list_state.selected() != Some(idx) {
            self.list_state.select(Some(idx));
            self.preview_scroll = 0;
            self.reload_preview();
        }
    }

    pub(crate) fn select_first(&mut self) {
        if !self.entries.is_empty() {
            self.list_state.select(Some(0));
            self.preview_scroll = 0;
            self.reload_preview();
        }
    }

    pub(crate) fn select_last(&mut self) {
        if !self.entries.is_empty() {
            self.list_state.select(Some(self.entries.len() - 1));
            self.preview_scroll = 0;
            self.reload_preview();
        }
    }

    pub(crate) fn scroll_preview(&mut self, delta: i16) {
        if delta >= 0 {
            self.preview_scroll = self
                .preview_scroll
                .saturating_add(delta.unsigned_abs())
                .min(self.max_preview_scroll);
        } else {
            self.preview_scroll = self.preview_scroll.saturating_sub(delta.unsigned_abs());
        }
    }

    pub(crate) fn scroll_error(&mut self, delta: i16) {
        if delta >= 0 {
            self.error_scroll = self
                .error_scroll
                .saturating_add(delta.unsigned_abs())
                .min(self.max_error_scroll);
        } else {
            self.error_scroll = self.error_scroll.saturating_sub(delta.unsigned_abs());
        }
    }

    pub(crate) fn toggle_selected_repo_collapse(&mut self) -> bool {
        match self.selected_entry() {
            Some(TreeEntry::Repo { repo_idx, .. }) => {
                let Some(repo_name) = self.report.repos.get(*repo_idx).map(|r| r.repo.clone())
                else {
                    return false;
                };
                if !self.collapsed_repos.remove(&repo_name) {
                    self.collapsed_repos.insert(repo_name);
                }
                self.rebuild_entries();
                true
            }
            Some(TreeEntry::Skill {
                repo_idx,
                skill_idx,
                file_count,
                ..
            }) if *file_count >= 1 => {
                let Some(repo) = self.report.repos.get(*repo_idx) else {
                    return false;
                };
                let Some(skill) = repo.skills.get(*skill_idx) else {
                    return false;
                };
                let key = (repo.repo.clone(), skill.skill.clone());
                if !self.expanded_skills.remove(&key) {
                    self.expanded_skills.insert(key);
                }
                self.rebuild_entries();
                true
            }
            _ => false,
        }
    }

    pub(crate) fn collapse_or_parent(&mut self) {
        match self.selected_entry() {
            Some(TreeEntry::Repo { repo_idx, .. }) => {
                if let Some(repo_name) = self.report.repos.get(*repo_idx).map(|r| r.repo.clone())
                    && self.collapsed_repos.insert(repo_name)
                {
                    self.rebuild_entries();
                }
            }
            Some(TreeEntry::Skill {
                repo_idx,
                skill_idx,
                ..
            }) => {
                let Some(repo) = self.report.repos.get(*repo_idx) else {
                    return;
                };
                let repo_name = repo.repo.clone();
                if let Some(skill) = repo.skills.get(*skill_idx)
                    && self
                        .expanded_skills
                        .remove(&(repo_name.clone(), skill.skill.clone()))
                {
                    self.rebuild_entries();
                    return;
                }
                self.select_repo_by_name(&repo_name);
            }
            Some(TreeEntry::File {
                repo_idx,
                skill_idx,
                ..
            }) => {
                if let Some(repo) = self.report.repos.get(*repo_idx)
                    && let Some(skill) = repo.skills.get(*skill_idx)
                {
                    let r = repo.repo.clone();
                    let s = skill.skill.clone();
                    self.select_skill_by_name(&r, &s);
                }
            }
            None => {}
        }
    }

    pub(crate) fn expand_or_descend(&mut self) {
        match self.selected_entry() {
            Some(TreeEntry::Repo { repo_idx, .. }) => {
                let idx = *repo_idx;
                let Some(repo_name) = self.report.repos.get(idx).map(|r| r.repo.clone()) else {
                    return;
                };
                if self.collapsed_repos.remove(&repo_name) {
                    self.rebuild_entries();
                } else if let Some(cur) = self.list_state.selected()
                    && matches!(
                        self.entries.get(cur + 1),
                        Some(TreeEntry::Skill { repo_idx: r, .. }) if *r == idx
                    )
                {
                    self.select_index(cur + 1);
                }
            }
            Some(TreeEntry::Skill {
                repo_idx,
                skill_idx,
                file_count,
                ..
            }) => {
                let (r_idx, s_idx, f_count) = (*repo_idx, *skill_idx, *file_count);
                if f_count >= 1
                    && let Some(repo) = self.report.repos.get(r_idx)
                    && let Some(skill) = repo.skills.get(s_idx)
                {
                    let key = (repo.repo.clone(), skill.skill.clone());
                    if self.expanded_skills.insert(key) {
                        self.rebuild_entries();
                        return;
                    }
                    if let Some(cur) = self.list_state.selected()
                        && matches!(
                            self.entries.get(cur + 1),
                            Some(TreeEntry::File { repo_idx: r, skill_idx: s, .. })
                                if *r == r_idx && *s == s_idx
                        )
                    {
                        self.select_index(cur + 1);
                        return;
                    }
                }
                self.focus = PaneFocus::Preview;
            }
            Some(TreeEntry::File { .. }) => {
                self.focus = PaneFocus::Preview;
            }
            None => {}
        }
    }

    pub(crate) fn toggle_expand_all_skills(&mut self) {
        let all_keys: Vec<(String, String)> = self
            .report
            .repos
            .iter()
            .flat_map(|r| {
                r.skills
                    .iter()
                    .map(move |s| (r.repo.clone(), s.skill.clone()))
            })
            .collect();
        if all_keys.is_empty() {
            return;
        }
        let all_expanded = all_keys.iter().all(|k| self.expanded_skills.contains(k));
        if all_expanded {
            self.expanded_skills.clear();
            self.status_is_error = false;
            self.status_message = "Collapsed all skill package trees".to_string();
        } else {
            self.collapsed_repos.clear();
            for k in all_keys {
                self.expanded_skills.insert(k);
            }
            self.status_is_error = false;
            self.status_message = "Expanded all skill package files".to_string();
        }
        self.rebuild_entries();
    }

    pub(crate) fn toggle_collapse_all(&mut self) {
        if self.report.repos.is_empty() {
            return;
        }
        let all_collapsed = self
            .report
            .repos
            .iter()
            .all(|r| self.collapsed_repos.contains(&r.repo));
        if all_collapsed {
            self.collapsed_repos.clear();
        } else {
            for repo in &self.report.repos {
                self.collapsed_repos.insert(repo.repo.clone());
            }
        }
        self.rebuild_entries();
    }

    pub(crate) fn cycle_quick_filter(&mut self, forward: bool) {
        self.quick_filter = if forward {
            self.quick_filter.next()
        } else {
            self.quick_filter.prev()
        };
        self.rebuild_entries();
        self.status_is_error = false;
        self.status_message = format!("Filter: {}", self.quick_filter);
    }

    pub(crate) fn open_fullscreen_reader(&mut self) {
        if self.selected_skill().is_some() {
            self.modal = ModalState::FullscreenReader {
                scroll: self.preview_scroll,
                max_scroll: self.max_preview_scroll,
            };
        } else {
            self.status_is_error = false;
            self.status_message = "Select a skill entry to open SKILL.md reader".to_string();
        }
    }

    pub(crate) fn selected_target_path(&self) -> Option<PathBuf> {
        if let Some(skill) = self.selected_skill() {
            let base = self.cwd.join(&skill.store_path);
            if let Some(file) = self.skill_files.get(self.selected_file_idx) {
                return Some(base.join(&file.rel_path));
            }
            return Some(base);
        }
        if let Some(repo) = self.selected_repo() {
            return Some(self.cwd.join(&self.store_dir).join(&repo.repo));
        }
        None
    }

    pub(crate) fn selected_editor_path(&self) -> Option<PathBuf> {
        if let Some(skill) = self.selected_skill() {
            let base = self.cwd.join(&skill.store_path);
            if let Some(file) = self.skill_files.get(self.selected_file_idx) {
                return Some(base.join(&file.rel_path));
            }
            return Some(base.join("SKILL.md"));
        }
        if self.has_manifest {
            return Some(self.cwd.join("skills-cli.toml"));
        }
        None
    }

    pub(crate) fn resolved_meta_for(&self, repo_name: &str) -> Option<&ResolvedRepoMeta> {
        self.repo_meta.get(repo_name)
    }

    pub(crate) fn selected_upstream_url(&self) -> Option<String> {
        let repo = self.selected_repo()?;
        if let Some(meta) = self.repo_meta.get(&repo.repo) {
            return meta.browse_url.clone();
        }
        resolve_repo_meta(&repo.source, &self.cwd).browse_url
    }

    fn write_clipboard(&mut self, text: &str) -> Result<(), String> {
        #[cfg(test)]
        {
            if let Some(err) = &self.test_clipboard_error {
                return Err(err.clone());
            }
            if let Some(log) = &mut self.test_clipboard_log {
                log.push(text.to_string());
                return Ok(());
            }
        }
        copy_to_clipboard(text)
    }

    pub(crate) fn copy_selected_path(&mut self) {
        let Some(path) = self.selected_target_path() else {
            self.status_is_error = false;
            self.status_message = "No repository or skill selected to copy path".to_string();
            return;
        };
        let display = path.display().to_string();
        match self.write_clipboard(&display) {
            Ok(()) => {
                let msg = format!("Copied path: {display}");
                self.status_is_error = false;
                self.status_message.clone_from(&msg);
                self.show_toast(ToastKind::Success, "Copied path to clipboard");
                self.log_activity(ActivityKind::Success, msg, None);
            }
            Err(err) => {
                let msg = format!("Clipboard unavailable ({err}) — path: {display}");
                self.status_is_error = true;
                self.status_message.clone_from(&msg);
                self.show_toast(ToastKind::Error, format!("Clipboard unavailable: {err}"));
                self.log_activity(ActivityKind::Error, msg, None);
            }
        }
    }

    pub(crate) fn copy_code_block(&mut self, lang: &str, content: &str, header_line_idx: u16) {
        let line_count = if content.is_empty() {
            0
        } else {
            content.lines().count()
        };
        let kind_label = if lang.is_empty() { "code" } else { lang };
        let lines_label = match line_count {
            0 => "empty".to_string(),
            1 => "1 line".to_string(),
            n => format!("{n} lines"),
        };

        match self.write_clipboard(content) {
            Ok(()) => {
                let msg = format!("Copied {kind_label} block ({lines_label})");
                self.status_is_error = false;
                self.status_message.clone_from(&msg);
                self.copied_code_feedback = Some(CopiedCodeFeedback {
                    preview_rev: self.preview_rev,
                    header_line_idx,
                    copied_at: Instant::now(),
                });
                self.show_toast(ToastKind::Success, msg.clone());
                self.log_activity(ActivityKind::Success, msg, None);
            }
            Err(err) => {
                let msg = format!("Clipboard unavailable ({err})");
                self.status_is_error = true;
                self.status_message.clone_from(&msg);
                self.show_toast(ToastKind::Error, msg.clone());
                self.log_activity(ActivityKind::Error, msg, None);
            }
        }
    }

    pub(crate) fn copy_visible_code_block(&mut self) {
        let (scroll, viewport_h) = match self.modal {
            ModalState::FullscreenReader { scroll, .. } => {
                (scroll, self.last_reader_viewport_h.max(1))
            }
            _ => (self.preview_scroll, self.last_preview_viewport_h.max(1)),
        };
        let viewport_end = scroll.saturating_add(viewport_h);

        let chosen = self
            .preview_cache
            .base_code_blocks
            .iter()
            .find(|b| b.header_line_idx >= scroll && b.header_line_idx < viewport_end)
            .or_else(|| {
                self.preview_cache
                    .base_code_blocks
                    .iter()
                    .find(|b| b.header_line_idx < viewport_end && b.end_line_idx > scroll)
            })
            .or_else(|| {
                self.preview_cache
                    .base_code_blocks
                    .iter()
                    .find(|b| b.header_line_idx >= scroll)
            })
            .or_else(|| self.preview_cache.base_code_blocks.last())
            .cloned();

        let Some(block) = chosen else {
            let msg = "No code block in current document".to_string();
            self.status_is_error = false;
            self.status_message.clone_from(&msg);
            self.show_toast(ToastKind::Error, msg);
            return;
        };

        self.copy_code_block(&block.lang, &block.content, block.header_line_idx);
    }

    pub(crate) fn open_upstream_in_browser(&mut self) {
        let Some(url) = self.selected_upstream_url() else {
            self.status_is_error = false;
            self.status_message = "No upstream web URL for current selection".to_string();
            return;
        };
        self.open_external_url(&url);
    }

    pub(crate) fn open_external_url(&mut self, url: &str) {
        match open_url_in_browser(url) {
            Ok(()) => {
                let msg = format!("Opened {url}");
                self.status_is_error = false;
                self.status_message.clone_from(&msg);
                self.log_activity(ActivityKind::Success, msg, None);
            }
            Err(err) => {
                let msg = format!("Failed to open browser ({err}) — {url}");
                self.status_is_error = true;
                self.status_message.clone_from(&msg);
                self.log_activity(ActivityKind::Error, msg, None);
            }
        }
    }

    pub(crate) fn open_menubar(&mut self) {
        self.clear_hover();
        self.menubar_focused = true;
        let default_idx = match self.active_view {
            ActiveView::Installed => 0,
            ActiveView::Discover => 1,
        };
        if self.menubar.bar.selected().is_none() {
            self.menubar.bar.select(Some(default_idx));
        }
        self.menubar.set_popup_active(false);
    }

    pub(crate) fn close_menubar(&mut self) {
        self.menubar_focused = false;
        self.menubar.set_popup_active(false);
        self.menubar.bar.select(None);
    }

    pub(crate) fn execute_menubar_top(&mut self, idx: usize) {
        self.close_menubar();
        match idx {
            0 => self.switch_view(ActiveView::Installed),
            1 => self.open_discover_view(false),
            _ => {}
        }
    }

    pub(crate) fn execute_menubar_submenu(&mut self, menu_idx: usize, item_idx: usize) {
        self.close_menubar();
        match (menu_idx, item_idx) {
            // Repo menu
            (2, 0) => self.execute_palette_action(PaletteAction::AddRepository),
            (2, 1) => self.execute_palette_action(PaletteAction::EditRepository),
            (2, 2) => self.execute_palette_action(PaletteAction::InitProject),
            (2, 3) => self.execute_palette_action(PaletteAction::RemoveSelected),
            // Sync menu
            (3, 0) => self.execute_palette_action(PaletteAction::InstallSkills),
            (3, 1) => self.execute_palette_action(PaletteAction::UpdateSelected),
            (3, 2) => self.execute_palette_action(PaletteAction::UpdateAll),
            (3, 3) => self.execute_palette_action(PaletteAction::ForceUpdateSelected),
            (3, 4) => self.execute_palette_action(PaletteAction::SyncLinks),
            (3, 5) => self.execute_palette_action(PaletteAction::CheckUpstream),
            (3, 6) => self.execute_palette_action(PaletteAction::RefreshOffline),
            // View menu
            (4, 0) => self.open_command_palette(),
            (4, 1) => self.toggle_active_scope(),
            (4, 2) => self.execute_palette_action(PaletteAction::ToggleDiagnosticsDrawer),
            (4, 3) => self.execute_palette_action(PaletteAction::CycleQuickFilter),
            (4, 4) => self.execute_palette_action(PaletteAction::ToggleCollapseAll),
            (4, 5) => self.execute_palette_action(PaletteAction::ToggleExpandAllSkills),
            (4, 6) => self.execute_palette_action(PaletteAction::ToggleSkillDetailsCollapse),
            (4, 7) => self.execute_palette_action(PaletteAction::ResetPanelSplit),
            // Help menu
            (5, 0) => self.execute_palette_action(PaletteAction::ShowHelp),
            (5, 1) => self.execute_palette_action(PaletteAction::Quit),
            _ => {}
        }
    }

    pub(crate) fn switch_view(&mut self, view: ActiveView) {
        self.clear_hover();
        match view {
            ActiveView::Installed => {
                self.active_view = ActiveView::Installed;
                self.discover.search_focused = false;
            }
            ActiveView::Discover => {
                self.open_discover_view(false);
            }
        }
    }

    pub(crate) fn open_discover_view(&mut self, focus_search: bool) {
        self.clear_hover();
        self.search_active = false;
        self.preview_search_active = false;
        self.active_view = ActiveView::Discover;
        self.discover.search_focused = focus_search;
        if !self.offline_mode
            && self.discover.results.is_empty()
            && self.discover.feed_items.is_empty()
            && !self.discover.searching
        {
            self.discover_load_feed();
        }
    }

    pub(crate) fn execute_discover_hit(&mut self, action: DiscoverHitAction) {
        match action {
            DiscoverHitAction::FocusSearch => {
                self.discover.search_focused = true;
            }
            DiscoverHitAction::SelectFeed(feed) => {
                self.discover.search_focused = false;
                self.discover_set_feed(feed);
            }
            DiscoverHitAction::SelectSource(source) => {
                self.discover_set_source(source);
            }
            DiscoverHitAction::SetTargetScope(scope) => {
                self.discover_set_target_scope(scope);
            }
            DiscoverHitAction::SelectResult(idx) => {
                self.discover.search_focused = false;
                self.discover_select_index(idx);
            }
            DiscoverHitAction::InstallSelected => {
                self.discover_install_selected();
            }
            DiscoverHitAction::CustomizeSelected => {
                self.discover_customize_selected();
            }
            DiscoverHitAction::OpenUrl(url) => {
                self.open_external_url(&url);
            }
            DiscoverHitAction::GoOnline => {
                self.discover_go_online();
            }
        }
    }

    fn sync_discover_installed_flags(&mut self) {
        annotate_installed_scopes(
            &mut self.discover.results,
            &self.project_dir,
            Some(&self.global_dir),
        );
        annotate_installed_scopes(
            &mut self.discover.feed_items,
            &self.project_dir,
            Some(&self.global_dir),
        );
        for cached in self.discover.feed_cache.values_mut() {
            annotate_installed_scopes(cached, &self.project_dir, Some(&self.global_dir));
        }
    }

    pub(crate) fn discover_go_online(&mut self) {
        self.offline_mode = false;
        self.status_is_error = false;
        self.status_message = "Switched to online mode".to_string();
        if self.discover.query.value.trim().chars().count() >= MIN_SEARCH_QUERY_LEN {
            self.discover_trigger_search_now();
        } else {
            self.discover_load_feed();
        }
    }

    pub(crate) fn discover_load_feed(&mut self) {
        self.discover.pending_search_at = None;
        self.discover.error = None;
        self.discover.showing_remote_results = false;
        let key = (self.discover.feed, self.discover.source);
        if let Some(cached) = self.discover.feed_cache.get(&key).cloned() {
            self.discover.searching = false;
            self.discover.feed_items = cached;
            let q = self.discover.query.value.trim().to_string();
            self.discover.results = if q.is_empty() {
                self.discover.feed_items.clone()
            } else {
                fuzzy_filter_results(&self.discover.feed_items, &q)
            };
            self.discover.selected = 0;
            self.discover.preview_scroll = 0;
            self.discover.max_preview_scroll = 0;
            self.discover_request_preview_for_selected();
            return;
        }

        self.discover.searching = true;
        self.next_discover_request_id = self.next_discover_request_id.wrapping_add(1);
        let request_id = self.next_discover_request_id;
        self.discover.active_search_id = request_id;
        let _ = self.discover_worker.send(WorkerRequest::FetchLeaderboard {
            request_id,
            project_dir: self.project_dir.clone(),
            global_dir: self.global_dir.clone(),
            feed: self.discover.feed,
            source: self.discover.source,
            limit: MAX_FEED_LIMIT,
            offline: self.offline_mode,
        });
    }

    pub(crate) fn discover_set_feed(&mut self, feed: BrowseFeed) {
        if self.discover.feed == feed
            && !self.discover.showing_remote_results
            && !self.discover.feed_items.is_empty()
        {
            return;
        }
        self.discover.feed = feed;
        self.discover.error = None;
        if !self.discover.query.is_empty() {
            self.discover.query.clear();
            self.discover.last_searched_query.clear();
        }
        if !self.offline_mode {
            self.discover_load_feed();
        }
    }

    pub(crate) fn discover_cycle_feed(&mut self) {
        let next = self.discover.feed.next();
        self.discover_set_feed(next);
    }

    pub(crate) fn discover_clear_query(&mut self) {
        self.discover.query.clear();
        self.discover.search_focused = false;
        self.discover_schedule_search();
    }

    pub(crate) fn discover_schedule_search(&mut self) {
        self.discover.error = None;
        let q = self.discover.query.value.trim().to_string();
        if q.is_empty() {
            self.discover.pending_search_at = None;
            self.discover.searching = false;
            self.discover.showing_remote_results = false;
            self.discover.last_searched_query.clear();
            self.discover.active_search_id = self.discover.active_search_id.wrapping_add(1);
            self.discover.results = self.discover.feed_items.clone();
            self.discover.selected = 0;
            self.discover.preview_scroll = 0;
            self.discover.max_preview_scroll = 0;
            if !self.discover.results.is_empty() {
                self.discover_request_preview_for_selected();
            } else {
                self.discover.preview = DiscoverPreviewState::Idle;
            }
            return;
        }

        if !self.discover.feed_items.is_empty() {
            let prev_key = self
                .discover
                .selected_result()
                .map(|r| (r.source.clone(), r.skill.clone()));
            self.discover.results = fuzzy_filter_results(&self.discover.feed_items, &q);
            self.discover.showing_remote_results = false;
            self.discover.selected = 0;
            self.discover.preview_scroll = 0;
            self.discover.max_preview_scroll = 0;
            let new_key = self
                .discover
                .selected_result()
                .map(|r| (r.source.clone(), r.skill.clone()));
            if new_key != prev_key {
                if new_key.is_some() {
                    self.discover_request_preview_for_selected();
                } else {
                    self.discover.preview = DiscoverPreviewState::Idle;
                }
            }
        }

        if q.chars().count() >= MIN_SEARCH_QUERY_LEN && !self.offline_mode {
            self.discover.pending_search_at = Some(Instant::now() + DISCOVER_DEBOUNCE);
        } else {
            self.discover.pending_search_at = None;
            self.discover.searching = false;
        }
    }

    pub(crate) fn discover_trigger_search_now(&mut self) {
        if self.offline_mode {
            self.discover_go_online();
            return;
        }
        self.discover.pending_search_at = None;
        let trimmed = self.discover.query.value.trim().to_string();
        if trimmed.is_empty() {
            self.discover_load_feed();
            return;
        }
        if trimmed.chars().count() < MIN_SEARCH_QUERY_LEN {
            self.discover.error = Some(format!(
                "Type at least {MIN_SEARCH_QUERY_LEN} characters to search all registries"
            ));
            return;
        }
        self.discover.error = None;
        self.discover.searching = true;
        self.next_discover_request_id = self.next_discover_request_id.wrapping_add(1);
        let request_id = self.next_discover_request_id;
        self.discover.active_search_id = request_id;
        let _ = self.discover_worker.send(WorkerRequest::SearchRegistry {
            request_id,
            project_dir: self.project_dir.clone(),
            global_dir: self.global_dir.clone(),
            query: trimmed,
            source: self.discover.source,
            limit: DEFAULT_SEARCH_LIMIT,
            offline: self.offline_mode,
        });
    }

    pub(crate) fn discover_set_source(&mut self, source: SearchSource) {
        if self.discover.source == source {
            return;
        }
        self.discover.source = source;
        self.discover.error = None;
        if self.offline_mode {
            return;
        }
        if self.discover.query.value.trim().chars().count() >= MIN_SEARCH_QUERY_LEN {
            self.discover_trigger_search_now();
        } else {
            self.discover_load_feed();
        }
    }

    pub(crate) fn discover_cycle_source(&mut self, forward: bool) {
        let next = if forward {
            self.discover.source.next()
        } else {
            self.discover.source.prev()
        };
        self.discover_set_source(next);
    }

    pub(crate) fn discover_select_index(&mut self, idx: usize) {
        if idx >= self.discover.results.len() || self.discover.selected == idx {
            return;
        }
        self.discover.selected = idx;
        self.discover.preview_scroll = 0;
        self.discover.max_preview_scroll = 0;
        self.discover_request_preview_for_selected();
    }

    pub(crate) fn discover_move_selection(&mut self, delta: isize) {
        let len = self.discover.results.len();
        if len == 0 {
            return;
        }
        let target = if delta >= 0 {
            (self.discover.selected + delta.unsigned_abs()) % len
        } else {
            (self.discover.selected + len - (delta.unsigned_abs() % len)) % len
        };
        self.discover_select_index(target);
    }

    pub(crate) fn discover_scroll_preview(&mut self, delta: isize) {
        if delta >= 0 {
            let step = u16::try_from(delta).unwrap_or(u16::MAX);
            self.discover.preview_scroll = self
                .discover
                .preview_scroll
                .saturating_add(step)
                .min(self.discover.max_preview_scroll);
        } else {
            let step = u16::try_from(delta.unsigned_abs()).unwrap_or(u16::MAX);
            self.discover.preview_scroll = self.discover.preview_scroll.saturating_sub(step);
        }
    }

    pub(crate) fn discover_request_preview_for_selected(&mut self) {
        let Some(item) = self.discover.selected_result().cloned() else {
            self.discover.preview = DiscoverPreviewState::Idle;
            return;
        };
        let key = (item.source.clone(), item.skill.clone());
        if let Some(cached) = self.discover.preview_cache.get(&key).cloned() {
            self.discover.preview_scroll = 0;
            self.discover.max_preview_scroll = 0;
            self.discover.preview = match cached {
                Ok(preview) => DiscoverPreviewState::Loaded(Box::new(preview)),
                Err(msg) => DiscoverPreviewState::Unavailable(msg),
            };
            return;
        }
        self.next_discover_request_id = self.next_discover_request_id.wrapping_add(1);
        let request_id = self.next_discover_request_id;
        self.discover.active_preview_id = request_id;
        self.discover.preview = DiscoverPreviewState::Loading {
            source: item.source.clone(),
            skill: item.skill.clone(),
        };
        let _ = self.discover_worker.send(WorkerRequest::FetchSkillPreview {
            request_id,
            source: item.source,
            skill: item.skill,
            offline: self.offline_mode,
        });
    }

    pub(crate) fn discover_install_selected(&mut self) {
        if self.discover.installing.is_some() {
            return;
        }
        let Some(item) = self.discover.selected_result().cloned() else {
            return;
        };

        let scope = self.discover_target_scope;
        let label = match &item.skill {
            Some(s) => format!("Installing {}/{s} ({})...", item.source, scope.label()),
            None => format!("Installing {} ({})...", item.source, scope.label()),
        };
        let job = AddRepoJob {
            source: item.source.clone(),
            name: None,
            git_ref: None,
            skills: item.skill.clone().map(|s| vec![s]),
            exclude: None,
            rename: None,
        };
        let target_cwd = self.dir_for_scope(scope).to_path_buf();
        let refresh_cwd = self.cwd.clone();
        let offline_after = self.offline_mode;
        let dispatched = self.dispatch_worker(
            label.clone(),
            WorkerRequest::Add {
                cwd: target_cwd,
                refresh_cwd,
                scope,
                job,
                offline_after,
                failure_target: ModalFailureTarget::Discover,
            },
        );
        if dispatched {
            self.discover.installing = Some(label);
            self.discover.error = None;
        }
    }

    pub(crate) fn discover_customize_selected(&mut self) {
        if self.discover.installing.is_some() {
            return;
        }
        let Some(item) = self.discover.selected_result().cloned() else {
            return;
        };
        self.discover.search_focused = false;
        self.hovered_modal_target = None;
        self.modal = ModalState::AddRepo(Box::new(AddRepoForm::prefilled_for_discover(
            &item.source,
            item.skill.as_deref(),
            self.discover_target_scope,
        )));
    }

    pub(crate) fn discover_open_selected_url(&mut self) {
        if let Some(url) = self.discover.selected_result().map(|r| r.url.clone()) {
            self.open_external_url(&url);
        }
    }

    pub(crate) fn request_open_in_editor(&mut self) {
        let Some(path) = self.selected_editor_path() else {
            self.status_is_error = false;
            self.status_message = "No editable file for current selection".to_string();
            return;
        };
        if !path.exists() {
            self.status_is_error = true;
            self.status_message = format!("File does not exist: {}", path.display());
            return;
        }
        self.pending_editor_path = Some(path);
    }

    pub(crate) fn finish_editor_session(&mut self, path: &Path, result: Result<(), String>) {
        match result {
            Ok(()) => {
                let msg = format!("Closed editor for {}", path.display());
                self.status_is_error = false;
                self.status_message.clone_from(&msg);
                self.log_activity(ActivityKind::Success, msg, None);
                self.request_refresh(true);
            }
            Err(err) => {
                let msg = format!("Editor failed for {}: {err}", path.display());
                self.status_is_error = true;
                self.status_message.clone_from(&msg);
                self.log_activity(ActivityKind::Error, msg, None);
            }
        }
    }

    fn dispatch_worker(&mut self, label: impl Into<String>, req: WorkerRequest) -> bool {
        if self.is_busy() {
            self.status_is_error = false;
            self.status_message = "Operation already in progress — please wait".to_string();
            return false;
        }
        let label = label.into();
        if self.worker.send(req) {
            self.active_job = Some(ActiveJob::new(label));
            true
        } else {
            self.status_is_error = true;
            self.status_message = "Background worker is unavailable".to_string();
            false
        }
    }

    pub(crate) fn request_refresh(&mut self, offline: bool) {
        let label = if offline {
            "Refreshing (offline)..."
        } else {
            "Checking upstream commits..."
        };
        let cwd = self.cwd.clone();
        self.dispatch_worker(label, WorkerRequest::Refresh { cwd, offline });
    }

    pub(crate) fn request_install(&mut self) {
        let cwd = self.cwd.clone();
        let offline_after = self.offline_mode;
        self.dispatch_worker(
            "Installing locked skills...",
            WorkerRequest::Install { cwd, offline_after },
        );
    }

    pub(crate) fn request_update_selected(&mut self, force: bool) {
        let Some(repo_name) = self.selected_repo().map(|r| r.repo.clone()) else {
            self.status_is_error = true;
            self.status_message = "No repository selected to update".to_string();
            return;
        };
        let label = if force {
            format!("Force-updating {repo_name}...")
        } else {
            format!("Updating {repo_name}...")
        };
        let cwd = self.cwd.clone();
        let offline_after = self.offline_mode;
        self.dispatch_worker(
            label,
            WorkerRequest::Update {
                cwd,
                repos: vec![repo_name],
                force,
                offline_after,
            },
        );
    }

    pub(crate) fn request_update_all(&mut self, force: bool) {
        if self.report.repos.is_empty() {
            self.status_is_error = false;
            self.status_message = "No repositories configured to update".to_string();
            return;
        }
        let cwd = self.cwd.clone();
        let offline_after = self.offline_mode;
        self.dispatch_worker(
            "Updating all repositories...",
            WorkerRequest::UpdateAll {
                cwd,
                force,
                offline_after,
            },
        );
    }

    pub(crate) fn request_link(&mut self) {
        let cwd = self.cwd.clone();
        let offline_after = self.offline_mode;
        self.dispatch_worker(
            "Syncing symlinks...",
            WorkerRequest::Link { cwd, offline_after },
        );
    }

    pub(crate) fn open_init_modal(&mut self) {
        let has_mise_toml =
            self.active_scope == InstallScope::Project && self.cwd.join("mise.toml").exists();
        let form = InitProjectForm::new(&self.store_dir, &self.link_dir, has_mise_toml);
        self.modal = ModalState::InitProject(Box::new(form));
    }

    pub(crate) fn open_edit_repo_modal(&mut self) {
        let Some(repo) = self.selected_repo().cloned() else {
            self.status_is_error = false;
            self.status_message = "Select a repository to edit".to_string();
            return;
        };
        let cfg = self.manifest_repos.get(&repo.repo);
        let form = AddRepoForm::prefilled_for_edit(&repo.repo, &repo, cfg, self.active_scope);
        self.modal = ModalState::AddRepo(Box::new(form));
    }

    pub(crate) fn open_command_palette(&mut self) {
        self.modal = ModalState::CommandPalette(CommandPaletteState::default());
    }

    pub(crate) fn toggle_diagnostics_drawer(&mut self) {
        if self.error_drawer_open {
            self.error_drawer_open = false;
        } else {
            self.drawer_tab = if self.diagnostic_error_for_drawer().is_some() {
                DrawerTab::Diagnostics
            } else if !self.activity_log.is_empty() {
                DrawerTab::Activity
            } else {
                DrawerTab::Diagnostics
            };
            self.error_drawer_open = true;
            self.error_scroll = 0;
        }
    }

    pub(crate) fn execute_palette_action(&mut self, action: PaletteAction) {
        self.modal = ModalState::None;
        match action {
            PaletteAction::DiscoverSkills => self.open_discover_view(false),
            PaletteAction::ShowInstalled => self.switch_view(ActiveView::Installed),
            PaletteAction::ToggleScope => self.toggle_active_scope(),
            PaletteAction::AddRepository => {
                self.modal =
                    ModalState::AddRepo(Box::new(AddRepoForm::for_scope(self.active_scope)));
            }
            PaletteAction::EditRepository => self.open_edit_repo_modal(),
            PaletteAction::InitProject => self.open_init_modal(),
            PaletteAction::InstallSkills => self.request_install(),
            PaletteAction::UpdateSelected => self.request_update_selected(false),
            PaletteAction::ForceUpdateSelected => self.request_update_selected(true),
            PaletteAction::UpdateAll => self.request_update_all(false),
            PaletteAction::SyncLinks => self.request_link(),
            PaletteAction::CheckUpstream => self.request_refresh(false),
            PaletteAction::RefreshOffline => self.request_refresh(true),
            PaletteAction::RemoveSelected => {
                if let Some(skill) = self.selected_skill() {
                    self.modal = ModalState::ConfirmRemove {
                        repo: skill.repo.clone(),
                        skill: Some(skill.skill.clone()),
                    };
                } else if let Some(repo) = self.selected_repo() {
                    self.modal = ModalState::ConfirmRemove {
                        repo: repo.repo.clone(),
                        skill: None,
                    };
                } else {
                    self.status_is_error = false;
                    self.status_message = "No repository or skill selected to remove".to_string();
                }
            }
            PaletteAction::OpenReader => self.open_fullscreen_reader(),
            PaletteAction::OpenInEditor => self.request_open_in_editor(),
            PaletteAction::CopyPath => self.copy_selected_path(),
            PaletteAction::CopyCodeBlock => self.copy_visible_code_block(),
            PaletteAction::OpenUpstreamUrl => self.open_upstream_in_browser(),
            PaletteAction::BrowseSkillFiles => self.open_file_picker(),
            PaletteAction::JumpToHeading => self.open_document_outline(),
            PaletteAction::NextSkillFile => self.cycle_skill_file(true),
            PaletteAction::PrevSkillFile => self.cycle_skill_file(false),
            PaletteAction::SearchTree => {
                self.focus = PaneFocus::Tree;
                self.search_active = true;
            }
            PaletteAction::SearchDocument => {
                self.focus = PaneFocus::Preview;
                self.preview_search_active = true;
            }
            PaletteAction::CycleQuickFilter => self.cycle_quick_filter(true),
            PaletteAction::ToggleCollapseAll => self.toggle_collapse_all(),
            PaletteAction::ToggleExpandAllSkills => self.toggle_expand_all_skills(),
            PaletteAction::WidenTreePanel => self.adjust_split_ratio(4),
            PaletteAction::NarrowTreePanel => self.adjust_split_ratio(-4),
            PaletteAction::ResetPanelSplit => self.reset_split_ratio(),
            PaletteAction::ToggleSkillDetailsCollapse => self.toggle_skill_details_collapse(),
            PaletteAction::ToggleSkillDetailsVisible => self.toggle_skill_details_visible(),
            PaletteAction::GrowSkillDetailsPanel => self.adjust_skill_details_height(1),
            PaletteAction::ShrinkSkillDetailsPanel => self.adjust_skill_details_height(-1),
            PaletteAction::ToggleDiagnosticsDrawer => self.toggle_diagnostics_drawer(),
            PaletteAction::TogglePaneFocus => {
                self.focus = self.focus.toggle();
            }
            PaletteAction::ShowHelp => {
                self.modal = ModalState::Help {
                    scroll: 0,
                    max_scroll: 0,
                };
            }
            PaletteAction::Quit => {
                self.should_quit = true;
            }
        }
    }

    pub(crate) fn execute_footer_action(&mut self, action: FooterAction) {
        match action {
            FooterAction::Palette(pa) => self.execute_palette_action(pa),
            FooterAction::OpenCommandPalette => self.open_command_palette(),
            FooterAction::ToggleFold => {
                self.toggle_selected_repo_collapse();
            }
            FooterAction::DismissError => {
                self.last_error = None;
                self.status_is_error = false;
                if self.activity_log.is_empty() {
                    self.error_drawer_open = false;
                }
            }
            FooterAction::CloseDrawer => {
                self.error_drawer_open = false;
            }
            FooterAction::SwitchDrawerTab => {
                self.drawer_tab = self.drawer_tab.toggle();
                self.error_scroll = 0;
            }
            FooterAction::ClearSearch => {
                if self.active_view == ActiveView::Discover {
                    self.discover_clear_query();
                } else if self.preview_search_active {
                    self.preview_search_active = false;
                    self.preview_search_input.clear();
                    self.preview_match_lines.clear();
                    self.preview_match_idx = 0;
                } else {
                    self.search_active = false;
                    self.search_input.clear();
                    self.rebuild_entries();
                }
            }
            FooterAction::DiscoverFocusSearch => {
                self.discover.search_focused = true;
            }
            FooterAction::DiscoverCycleFeed => {
                self.discover_cycle_feed();
            }
            FooterAction::DiscoverCycleSource => {
                self.discover_cycle_source(true);
            }
            FooterAction::DiscoverInstall => {
                self.discover_install_selected();
            }
            FooterAction::DiscoverCustomize => {
                self.discover_customize_selected();
            }
            FooterAction::DiscoverOpenUrl => {
                self.discover_open_selected_url();
            }
        }
    }

    pub(crate) fn execute_inline_action(&mut self, action: InlineAction) {
        match action {
            InlineAction::CopyText { label, value } => match self.write_clipboard(&value) {
                Ok(()) => {
                    let msg = format!("Copied {label}: {value}");
                    self.status_is_error = false;
                    self.status_message.clone_from(&msg);
                    self.show_toast(ToastKind::Success, format!("Copied {label}"));
                    self.log_activity(ActivityKind::Success, msg, None);
                }
                Err(err) => {
                    let msg = format!("Clipboard unavailable ({err}) — {label}: {value}");
                    self.status_is_error = true;
                    self.status_message.clone_from(&msg);
                    self.show_toast(ToastKind::Error, format!("Clipboard unavailable: {err}"));
                    self.log_activity(ActivityKind::Error, msg, None);
                }
            },
            InlineAction::CopyCodeBlock {
                lang,
                content,
                header_line_idx,
            } => self.copy_code_block(&lang, &content, header_line_idx),
            InlineAction::OpenUrl(url) => match open_url_in_browser(&url) {
                Ok(()) => {
                    let msg = format!("Opened {url}");
                    self.status_is_error = false;
                    self.status_message.clone_from(&msg);
                    self.log_activity(ActivityKind::Success, msg, None);
                }
                Err(err) => {
                    let msg = format!("Failed to open browser ({err}) — {url}");
                    self.status_is_error = true;
                    self.status_message.clone_from(&msg);
                    self.log_activity(ActivityKind::Error, msg, None);
                }
            },
            InlineAction::OpenInEditor(path) => {
                if !path.exists() {
                    self.status_is_error = true;
                    self.status_message = format!("File does not exist: {}", path.display());
                    return;
                }
                self.pending_editor_path = Some(path);
            }
            InlineAction::PrevFile => self.cycle_skill_file(false),
            InlineAction::NextFile => self.cycle_skill_file(true),
            InlineAction::OpenFilePicker => self.open_file_picker(),
            InlineAction::OpenOutline => self.open_document_outline(),
        }
    }

    pub(crate) fn submit_init_modal(&mut self) {
        let job = {
            let ModalState::InitProject(form) = &mut self.modal else {
                return;
            };
            if form.submitting {
                return;
            }
            match form.validate() {
                Ok(job) => {
                    form.inline_error = None;
                    job
                }
                Err(msg) => {
                    form.inline_error = Some(msg);
                    return;
                }
            }
        };

        let label = if job.mise {
            "Initializing skills-cli.toml & mise.toml..."
        } else {
            "Initializing skills-cli.toml..."
        };
        let cwd = self.cwd.clone();
        let offline_after = self.offline_mode;
        let dispatched = self.dispatch_worker(
            label,
            WorkerRequest::Init {
                cwd,
                job,
                offline_after,
            },
        );
        if dispatched && let ModalState::InitProject(form) = &mut self.modal {
            form.submitting = true;
        }
    }

    pub(crate) fn submit_add_modal(&mut self) {
        let (mode, target_scope, job) = {
            let ModalState::AddRepo(form) = &mut self.modal else {
                return;
            };
            if form.submitting {
                return;
            }
            let target_cwd = match form.target_scope {
                InstallScope::Project => &self.project_dir,
                InstallScope::Global => &self.global_dir,
            };
            match form.validate(target_cwd) {
                Ok(job) => {
                    form.inline_error = None;
                    (form.mode.clone(), form.target_scope, job)
                }
                Err(msg) => {
                    form.inline_error = Some(msg);
                    return;
                }
            }
        };

        let target_cwd = self.dir_for_scope(target_scope).to_path_buf();
        let refresh_cwd = self.cwd.clone();
        let offline_after = self.offline_mode;
        let dispatched = match mode {
            RepoFormMode::Add => {
                let label = format!("Adding {} ({})...", job.source, target_scope.label());
                self.dispatch_worker(
                    label,
                    WorkerRequest::Add {
                        cwd: target_cwd,
                        refresh_cwd,
                        scope: target_scope,
                        job,
                        offline_after,
                        failure_target: ModalFailureTarget::RepoForm,
                    },
                )
            }
            RepoFormMode::Edit { original_name } => {
                let label = format!("Updating {original_name}...");
                let edit_job = EditRepoJob {
                    original_name,
                    new_name: job.name,
                    source: job.source,
                    git_ref: job.git_ref,
                    skills: job.skills,
                    exclude: job.exclude,
                    rename: job.rename,
                };
                self.dispatch_worker(
                    label,
                    WorkerRequest::Edit {
                        cwd: self.cwd.clone(),
                        job: edit_job,
                        offline_after,
                    },
                )
            }
        };
        if dispatched && let ModalState::AddRepo(form) = &mut self.modal {
            form.submitting = true;
        }
    }

    pub(crate) fn confirm_remove(&mut self) {
        let ModalState::ConfirmRemove { repo, skill } = self.modal.clone() else {
            return;
        };
        self.modal = ModalState::None;
        let label = match &skill {
            Some(s) => format!("Removing {repo}/{s}..."),
            None => format!("Removing {repo}..."),
        };
        let cwd = self.cwd.clone();
        let offline_after = self.offline_mode;
        self.dispatch_worker(
            label,
            WorkerRequest::Remove {
                cwd,
                repo,
                skill,
                offline_after,
            },
        );
    }
}

fn is_markdown_filename(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown")
    })
}

/// Scans a skill directory for `SKILL.md` plus companion files (`references/*.md`, `scripts/*`, etc.).
/// Always places `SKILL.md` first at index 0, followed by companion files sorted lexically.
fn scan_skill_package_files(skill_dir: &Path) -> Vec<SkillPackageFile> {
    let skill_md_path = skill_dir.join("SKILL.md");
    let skill_md_size = fs::symlink_metadata(&skill_md_path)
        .map(|m| m.len())
        .unwrap_or(0);
    let mut companions: Vec<SkillPackageFile> = Vec::new();
    if skill_dir.is_dir() {
        collect_package_files_rec(skill_dir, skill_dir, &mut companions);
    }
    companions.sort_by(|a, b| a.rel_path.as_bytes().cmp(b.rel_path.as_bytes()));

    let mut files = Vec::with_capacity(1 + companions.len());
    files.push(SkillPackageFile {
        rel_path: "SKILL.md".to_string(),
        size_bytes: skill_md_size,
        is_markdown: true,
    });
    files.extend(companions);
    files
}

fn collect_package_files_rec(root: &Path, dir: &Path, out: &mut Vec<SkillPackageFile>) {
    if out.len() >= MAX_PACKAGE_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut dir_entries: Vec<_> = entries.filter_map(Result::ok).collect();
    dir_entries.sort_by_key(fs::DirEntry::file_name);

    for entry in dir_entries {
        if out.len() >= MAX_PACKAGE_FILES {
            break;
        }
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if IGNORED_PACKAGE_DIRS.contains(&name_str) {
                continue;
            }
            collect_package_files_rec(root, &path, out);
        } else if ft.is_file() {
            if IGNORED_PACKAGE_FILES.contains(&name_str) {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let Some(rel_slash) = rel_to_slash(rel) else {
                continue;
            };
            if rel_slash == "SKILL.md" {
                continue;
            }
            let is_markdown = is_markdown_filename(&rel_slash);
            out.push(SkillPackageFile {
                rel_path: rel_slash,
                size_bytes: meta.len(),
                is_markdown,
            });
        }
    }
}

fn rel_to_slash(rel: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for comp in rel.components() {
        if let std::path::Component::Normal(os) = comp {
            parts.push(os.to_str()?);
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn fuzzy_filter_results(items: &[SearchResult], query: &str) -> Vec<SearchResult> {
    let q = query.trim();
    if q.is_empty() {
        return items.to_vec();
    }
    let mut scored: Vec<(i32, usize, SearchResult)> = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let best = match_query(&item.name, q)
            .map(|(s, _)| s + 200)
            .into_iter()
            .chain(
                item.skill
                    .as_deref()
                    .and_then(|sk| match_query(sk, q).map(|(s, _)| s + 180)),
            )
            .chain(match_query(&item.source, q).map(|(s, _)| s + 60))
            .chain(
                item.description
                    .as_deref()
                    .and_then(|d| match_query(d, q).map(|(s, _)| s - 120)),
            )
            .max();
        if let Some(score) = best {
            scored.push((score, idx, item.clone()));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, item)| item).collect()
}

/// Case-insensitive substring-first + boundary-aware subsequence fuzzy matcher.
/// Returns `(score, matched_char_indices)` in `haystack`.
pub(crate) fn match_query(haystack: &str, query: &str) -> Option<(i32, Vec<usize>)> {
    if query.is_empty() {
        return Some((0, Vec::new()));
    }

    let h_chars: Vec<char> = haystack.chars().collect();
    let h_lower: Vec<char> = h_chars.iter().map(|c| c.to_ascii_lowercase()).collect();
    let q_lower: Vec<char> = query.chars().map(|c| c.to_ascii_lowercase()).collect();

    if q_lower.len() > h_lower.len() {
        return None;
    }

    // 1. Exact contiguous substring match gets top priority and contiguous highlight indices.
    let window = q_lower.len();
    for start in 0..=(h_lower.len() - window) {
        if h_lower[start..start + window] == q_lower[..] {
            let boundary_bonus = if start == 0 || is_word_sep(h_chars[start - 1]) {
                40
            } else {
                0
            };
            let score = 1000 + boundary_bonus
                - i32::try_from(start * 2).unwrap_or(100)
                - i32::try_from(h_lower.len()).unwrap_or(100);
            let indices = (start..start + window).collect();
            return Some((score, indices));
        }
    }

    // 2. Subsequence fuzzy match preferring word boundaries and contiguous runs.
    let mut positions = Vec::with_capacity(q_lower.len());
    let mut h_idx = 0usize;
    let mut score = 200i32;

    for &qc in &q_lower {
        let mut chosen = None;
        for cand in h_idx..h_lower.len() {
            if h_lower[cand] == qc {
                let at_boundary = cand == 0 || is_word_sep(h_chars[cand - 1]);
                let consecutive = positions.last().is_some_and(|&prev| prev + 1 == cand);
                if chosen.is_none() || at_boundary || consecutive {
                    chosen = Some(cand);
                    if consecutive || at_boundary {
                        break;
                    }
                }
            }
        }
        let pos = chosen?;
        if let Some(&prev) = positions.last() {
            if prev + 1 == pos {
                score += 18;
            } else {
                score -= i32::try_from(pos - prev - 1).unwrap_or(20);
            }
        }
        if pos == 0 || is_word_sep(h_chars[pos - 1]) {
            score += 14;
        }
        positions.push(pos);
        h_idx = pos + 1;
    }

    Some((score, positions))
}

fn is_word_sep(c: char) -> bool {
    matches!(c, '-' | '_' | '/' | '.' | ':' | '@' | ' ')
}

fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let candidates: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else if cfg!(target_os = "windows") {
        &[("clip", &[])]
    } else {
        &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    };

    let mut last_err = "no clipboard tool found".to_string();
    for (bin, args) in candidates {
        match Command::new(bin)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                if let Some(mut stdin) = child.stdin.take()
                    && let Err(err) = stdin.write_all(text.as_bytes())
                {
                    last_err = err.to_string();
                    continue;
                }
                match child.wait() {
                    Ok(status) if status.success() => return Ok(()),
                    Ok(status) => last_err = format!("{bin} exited with {status}"),
                    Err(err) => last_err = err.to_string(),
                }
            }
            Err(err) => last_err = err.to_string(),
        }
    }
    Err(last_err)
}

#[derive(Debug, thiserror::Error)]
enum BrowserOpenError {
    #[error("Refusing to open empty URL or URL containing control characters")]
    ControlChars,
    #[error("Invalid URL: {0}")]
    InvalidUrl(#[from] url::ParseError),
    #[error("Refusing to open unsupported URL scheme \"{0}\"")]
    UnsupportedScheme(String),
    #[error("{0}")]
    SpawnFailed(#[from] std::io::Error),
}

fn validate_browser_url(raw: &str) -> Result<String, BrowserOpenError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(BrowserOpenError::ControlChars);
    }
    let parsed = url::Url::parse(trimmed)?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(BrowserOpenError::UnsupportedScheme(
            parsed.scheme().to_string(),
        ));
    }
    Ok(parsed.as_str().to_string())
}

fn build_browser_command(validated_url: &str) -> Command {
    if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(validated_url);
        c
    } else if cfg!(target_os = "windows") {
        // Avoid `cmd /C start` so shell metacharacters (&, |, ^, ") in URLs
        // cannot be interpreted by cmd.exe.
        let mut c = Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", validated_url]);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(validated_url);
        c
    }
}

fn open_url_in_browser(url: &str) -> Result<(), BrowserOpenError> {
    let validated = validate_browser_url(url)?;
    let mut cmd = build_browser_command(&validated);

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

fn resolve_repo_meta(source: &str, cwd: &Path) -> ResolvedRepoMeta {
    let Ok(parsed) = parse_source(source, cwd) else {
        return ResolvedRepoMeta::default();
    };
    let is_local = parsed.source_type == SourceType::Local;
    let browse_url = if is_local {
        None
    } else {
        let url = parsed.url.trim();
        if url.starts_with("https://") || url.starts_with("http://") {
            Some(url.trim_end_matches(".git").to_string())
        } else if let Some(rest) = url.strip_prefix("git@")
            && let Some((host, path)) = rest.split_once(':')
        {
            Some(format!("https://{host}/{}", path.trim_end_matches(".git")))
        } else {
            None
        }
    };
    ResolvedRepoMeta {
        upstream_url: Some(parsed.url),
        browse_url,
        subpath: parsed.subpath,
        is_local,
    }
}

#[cfg(test)]
mod browser_url_tests {
    use super::*;

    #[test]
    fn validate_browser_url_allows_http_https_and_rejects_other_schemes_and_controls() {
        let ok = validate_browser_url("https://example.com/a?b=1&c=2|echo^\"hi\"").unwrap();
        assert!(ok.starts_with("https://example.com/"));
        assert!(!ok.contains('"'));

        assert!(validate_browser_url("http://example.com/path").is_ok());
        assert!(validate_browser_url("file:///etc/passwd").is_err());
        assert!(validate_browser_url("javascript:alert(1)").is_err());
        assert!(validate_browser_url("https://example.com/\nwhoami").is_err());
        assert!(validate_browser_url("").is_err());

        let cmd = build_browser_command(&ok);
        assert_ne!(cmd.get_program(), "cmd");
        let args: Vec<_> = cmd.get_args().collect();
        assert!(args.iter().any(|a| *a == ok.as_str()));
    }
}
