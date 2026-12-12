# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-12

### Added

- Shared safe filesystem (`fsutil`), terminal/command sanitization (`sanitize`), and bounded subprocess execution (`run_bounded`) helpers (#9).
- Automated `release-plz` workflow and crates.io publish job (`malh-skills-cli`) (#8).

### Security

- Contained store and link operations against symlink redirection and hardened lexical ownership checks (#10).
- Cleared privileged mode bits (`0o7000`), rejected symlinks and special bits when copying skills, and enforced `0o700` temp directories (#11).
- Switched config, lockfile, `mise.toml`, and shell completion writes to atomic, no-symlink-follow writes (#12).
- Sanitized remote registry text and warnings, quoted suggested install commands, capped search enrichment memory, and replaced Windows `cmd /C start` with `rundll32 url.dll,FileProtocolHandler` (#13).
- Enforced locked remote sources and full SHA-256 hash verification during `--frozen` installs (#14).
- Detected case-aliased link collisions (including Windows trailing `.`/space) and re-checked link ownership on replacement (#15).
- Bounded `git`/`gh` output and timeouts, added pre-checkout tree size/entry/depth limits with LFS smudge disabled, and verified strict 40/64-hex commit pins (#16).
- Bounded Markdown preview memory/layout expansion, linearized inline link/backtick/autolink/URL parsing, and cached Discover previews by exact content (#17).

## [0.1.0]

### Added

- Declarative `skills-cli.toml` and lockfile v2 (`skills-cli.lock`) SHA-256 skill management (`init`, `add`, `install`, `update`, `link`, `remove`, `list`, `check`, `search`).
- Interactive Ratatui TUI (`skills-cli tui`) with skill preview, file browser, search, and command palette.
- Project and global (`-g` / `--global`) scopes.
- Optional `mise.toml` integration (`skills-cli init --mise`, `skills-cli mise init`).
- Shell completions (`bash`, `zsh`, `fish`) and generated CLI reference docs.
