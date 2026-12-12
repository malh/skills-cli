# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Declarative `skills-cli.toml` and lockfile v2 (`skills-cli.lock`) SHA-256 skill management (`init`, `add`, `install`, `update`, `link`, `remove`, `list`, `check`, `search`).
- Interactive Ratatui TUI (`skills-cli tui`) with skill preview, file browser, search, and command palette.
- Project and global (`-g` / `--global`) scopes.
- Optional `mise.toml` integration (`skills-cli init --mise`, `skills-cli mise init`).
- Shell completions (`bash`, `zsh`, `fish`) and generated CLI reference docs.
