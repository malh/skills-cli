# skills-cli

Declarative, lockfile-pinned Agent Skill manager (`skills-cli`) with an interactive TUI and optional `mise` integration.

Manage agent skills across repositories using a committed `skills-cli.toml` manifest and SHA-256 `skills-cli.lock` file—installing skills into `.agents/store/<repo>/<skill>` and symlinking them cleanly into `.agents/skills/`.

## Features

- **Declarative & reproducible:** Commit `skills-cli.toml` and `skills-cli.lock` (lockfile v2 SHA-256 hashing) for deterministic installs and CI verification (`--frozen`).
- **Flexible sources:** Install from GitHub shorthand (`owner/repo`, `owner/repo@skill`), git URLs, tree URLs, or local paths, with ref pinning, include/exclude filters, and renames.
- **Safe symlink management:** Only symlinks pointing inside `store_dir` are managed or pruned; unmanaged skills and real directories in `.agents/skills` are left untouched.
- **Interactive TUI:** Browse, preview, search, install, update, and manage skills in a full-screen Ratatui interface (`skills-cli tui`).
- **Standalone by default:** Works without `mise`—only requires `git` (and optionally `gh` for private GitHub repos). Opt-in `mise` integration is available via `skills-cli init --mise` or `skills-cli mise init`.
- **Project & global scopes:** Operate on the current workspace or globally (`-g` / `--global` in `~/.agents` or `$SKILLS_GLOBAL_DIR`).

## Installation

### Packslip / `mise`

```sh
# Via mise (Packslip signed release manifest)
mise use -g packslip:github.com/malh/skills-cli

# Or directly from GitHub Releases via mise
mise use -g github:malh/skills-cli

# Or via the standalone packslip CLI
packslip install github.com/malh/skills-cli
```

### Homebrew

```sh
brew install malh/tap/skills-cli
```

### Aqua

Reference [`aqua-registry.yaml`](aqua-registry.yaml) in your `aqua.yaml`:

```yaml
registries:
  - name: skills-cli
    type: github_content
    repo_owner: malh
    repo_name: skills-cli
    ref: main
    path: aqua-registry.yaml
packages:
  - name: malh/skills-cli@v0.1.0
    registry: skills-cli
```

### Cargo / From Source

Requires Rust 1.91+ (edition 2024) and `git`:

```sh
cargo install malh-skills-cli
```

Or build from source:

```sh
cargo install --path . --locked
# or: cargo build --release (binary: ./target/release/skills-cli)
```

## Quick Start

```sh
# 1. Initialize skills-cli.toml in your project
skills-cli init

# 2. Add a skill repository (or a single skill with owner/repo@skill)
skills-cli add ast-grep/agent-skill

# 3. Install locked skills on another machine or in CI
skills-cli install --frozen

# 4. Check integrity, symlinks, and upstream updates
skills-cli check

# 5. Launch the interactive TUI
skills-cli tui
```

## Configuration (`skills-cli.toml`)

```toml
store_dir = ".agents/store"
link_dir = ".agents/skills"

[repos.agent-skill]
source = "ast-grep/agent-skill"

[repos.dotfiles]
source = "blacktop/dotfiles"
skills = ["ratatui-tui"]

[repos.local-skills]
source = "~/my-skills"
```

Commit both `skills-cli.toml` and `skills-cli.lock` to version control.

## CLI Reference

Full generated command documentation is in [`docs/index.md`](docs/index.md).

| Command | Description |
| :--- | :--- |
| `skills-cli init [--mise]` | Initialize `skills-cli.toml` (and optional `mise.toml` block) |
| `skills-cli add <SOURCE>` | Add a skill repository and install its skills |
| `skills-cli install [--frozen]` | Install all repositories declared in `skills-cli.toml` |
| `skills-cli update [REPO...]` | Update skills from upstream repositories |
| `skills-cli link` | Re-sync relative symlinks in `link_dir` |
| `skills-cli remove <REPO>` | Remove a repository or specific skill |
| `skills-cli list [--json]` | List configured repositories and installed skills |
| `skills-cli check [--offline] [--json]` | Verify lockfile integrity, links, and upstream updates |
| `skills-cli search [QUERY...]` | Search public skill registries |
| `skills-cli mise init` | Generate or update the optional `mise.toml` integration block |
| `skills-cli tui` | Open the interactive terminal UI |
| `skills-cli completion <SHELL>` | Generate or install shell completions (`bash`, `zsh`, `fish`) |

## Shell Completions

Pre-generated completion scripts are in [`completions/`](completions/), or install directly:

```sh
skills-cli completion zsh --install
```

## Optional `mise` Integration

`skills-cli` does not require `mise`, but if you use `mise` you can generate hooks, file watchers, and tasks:

```sh
skills-cli mise init
```

## Development

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all -- --check
```

If you have `mise` and `usage` installed, regenerate the Usage spec, completions, and CLI docs with:

```sh
mise run render
```

### Releases

Configure `RELEASE_PLZ_TOKEN` with repository Contents and Pull requests write access so release PR updates trigger CI. Without it, release PR creation is skipped. Tags drive versioning; crates.io publishing is optional and uses `CARGO_REGISTRY_TOKEN`.

Squash-merge release PRs so the tag points to the validated `main` revision. Dispatched releases wait for CI and Security to pass on that exact commit. If release-plz created a tag but no Release run started, use `gh workflow run release.yml --ref vX.Y.Z` to dispatch at that tag. If a run already started, check which destinations published and retry failed jobs rather than moving the tag.

## License

MIT — see [LICENSE](LICENSE).
