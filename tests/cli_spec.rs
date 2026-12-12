use skills_cli::cli::mise::MiseCommands;
use skills_cli::cli::{Cli, Commands};
use skills_cli::mise::MiseIntegrationMode;
use skills_cli::types::{BrowseFeed, SearchSource};
use usage_rs::test::{self as harness, Outcome, Page};

#[test]
fn cli_spec_kdl_parses_with_usage_lib_and_includes_schemas_and_exit_codes() {
    let kdl = Cli::to_kdl();
    let spec: usage_parser::Spec = kdl.parse().expect("Cli::to_kdl() must be valid KDL");
    assert_eq!(spec.bin, "skills-cli");

    assert!(kdl.contains(r#"cmd check"#) || kdl.contains(r#"cmd "check""#));
    assert!(
        kdl.contains(r#"media_type=application/json"#)
            || kdl.contains(r#"media_type="application/json""#)
    );
    assert!(kdl.contains("staleLinks"));
    assert!(kdl.contains("updateAvailable"));
    assert!(kdl.contains("store_dir"));
    assert!(kdl.contains("exit_code 0"));
    assert!(kdl.contains("exit_code 1"));
    assert!(kdl.contains("exit_code 2"));
}

#[test]
fn parse_global_flags_and_subcommands() {
    let words = harness::argv([
        "-C",
        "/tmp/project",
        "-q",
        "add",
        "ast-grep/agent-skill",
        "--name",
        "ag",
        "--ref",
        "main",
        "--skill",
        "ast-grep",
        "--exclude",
        "draft-*",
        "--rename",
        "ast-grep=ag-skill",
        "--no-link",
    ]);
    let cli = harness::parse(Cli::spec(), &words.words(), Cli::parse_from).unwrap();
    assert_eq!(
        cli.cd.as_deref(),
        Some(std::path::Path::new("/tmp/project"))
    );
    assert!(cli.quiet);
    let Some(Commands::Add(add)) = cli.command else {
        panic!("expected add command");
    };
    assert_eq!(add.source, "ast-grep/agent-skill");
    assert_eq!(add.name.as_deref(), Some("ag"));
    assert_eq!(add.git_ref.as_deref(), Some("main"));
    assert_eq!(add.skills, ["ast-grep"]);
    assert_eq!(add.exclude, ["draft-*"]);
    assert_eq!(add.rename, ["ast-grep=ag-skill"]);
    assert!(add.no_link);
}

#[test]
fn parse_global_flags_after_subcommand() {
    let words = harness::argv(["check", "--offline", "--json", "--cd", "/tmp/work", "-vv"]);
    let cli = harness::parse(Cli::spec(), &words.words(), Cli::parse_from).unwrap();
    assert_eq!(cli.cd.as_deref(), Some(std::path::Path::new("/tmp/work")));
    assert_eq!(cli.verbose, 2);
    let Some(Commands::Check(chk)) = cli.command else {
        panic!("expected check command");
    };
    assert!(chk.offline);
    assert!(chk.json);
}

#[test]
fn parse_mise_init_and_aliases() {
    let words = harness::argv([
        "mise",
        "init",
        "--mode",
        "deps",
        "--command",
        "skills",
        "--print",
    ]);
    let cli = harness::parse(Cli::spec(), &words.words(), Cli::parse_from).unwrap();
    let Some(Commands::Mise(m)) = cli.command else {
        panic!("expected mise command");
    };
    let MiseCommands::Init(init) = m.command;
    assert_eq!(init.mode, MiseIntegrationMode::Deps);
    assert_eq!(init.command.as_deref(), Some("skills"));
    assert!(init.print);

    let alias_words = harness::argv(["ls", "--json"]);
    let alias_cli = harness::parse(Cli::spec(), &alias_words.words(), Cli::parse_from).unwrap();
    assert!(matches!(alias_cli.command, Some(Commands::List(l)) if l.json));

    let search_words = harness::argv([
        "search",
        "rust",
        "async",
        "--source",
        "skills-sh",
        "--limit",
        "10",
        "--offline",
        "--json",
    ]);
    let search_cli = harness::parse(Cli::spec(), &search_words.words(), Cli::parse_from).unwrap();
    let Some(Commands::Search(s)) = search_cli.command else {
        panic!("expected search command");
    };
    assert_eq!(s.query, ["rust", "async"]);
    assert_eq!(s.source, SearchSource::SkillsSh);
    assert_eq!(s.limit, Some(10));
    assert!(s.offline);
    assert!(s.json);

    let find_words = harness::argv(["find", "ratatui"]);
    let find_cli = harness::parse(Cli::spec(), &find_words.words(), Cli::parse_from).unwrap();
    assert!(matches!(find_cli.command, Some(Commands::Search(s)) if s.query == ["ratatui"]));

    let browse_words = harness::argv(["search", "--sort", "all-time", "--limit", "5"]);
    let browse_cli = harness::parse(Cli::spec(), &browse_words.words(), Cli::parse_from).unwrap();
    let Some(Commands::Search(browse)) = browse_cli.command else {
        panic!("expected search command");
    };
    assert!(browse.query.is_empty());
    assert_eq!(browse.sort, BrowseFeed::AllTime);
    assert_eq!(browse.limit, Some(5));

    let global_words = harness::argv(["-g", "add", "ast-grep/agent-skill"]);
    let global_cli = harness::parse(Cli::spec(), &global_words.words(), Cli::parse_from).unwrap();
    assert!(global_cli.global);
    assert!(global_cli.cd.is_none());
    assert!(matches!(
        global_cli.command,
        Some(Commands::Add(a)) if a.source == "ast-grep/agent-skill"
    ));
}

#[test]
fn unknown_flag_returns_exit_code_2() {
    let words = harness::argv(["check", "--definitely-not-a-flag"]);
    let Outcome::Failed(printed) = harness::outcome(Cli::spec(), &words.words(), Cli::parse_from)
    else {
        panic!("expected parse failure");
    };
    assert!(printed.stderr);
    assert_eq!(printed.code, 2);
}

#[test]
fn help_pages_render_expected_commands_and_flags() {
    let root_help = harness::help(Cli::spec(), &[], Page::Long);
    for cmd in [
        "init",
        "add",
        "install",
        "check",
        "update",
        "link",
        "remove",
        "list",
        "search",
        "mise",
        "tui",
        "completion",
    ] {
        assert!(
            root_help.contains(cmd),
            "root help missing {cmd}:\n{root_help}"
        );
    }
    assert!(root_help.contains("--cd"));
    assert!(root_help.contains("--global"));
    assert!(root_help.contains("--quiet"));
    assert!(root_help.contains("--verbose"));
    assert!(root_help.contains("--no-color"));

    let check_help = harness::help(Cli::spec(), &["check"], Page::Long);
    assert!(check_help.contains("--offline"));
    assert!(check_help.contains("--json"));

    let search_help = harness::help(Cli::spec(), &["search"], Page::Long);
    assert!(search_help.contains("--sort"));
    assert!(search_help.contains("--source"));
    assert!(search_help.contains("--limit"));
    assert!(search_help.contains("--offline"));
    assert!(search_help.contains("--json"));
}

#[test]
fn completions_offer_subcommands_and_enum_choices() {
    let sub_candidates = harness::candidates(Cli::spec(), "skills ch");
    assert_eq!(sub_candidates, ["check"]);

    let search_candidates = harness::candidates(Cli::spec(), "skills sea");
    assert_eq!(search_candidates, ["search"]);

    let source_candidates = harness::candidates(Cli::spec(), "skills search rust --source ");
    assert!(source_candidates.contains(&"all".to_string()));
    assert!(source_candidates.contains(&"skills-sh".to_string()));
    assert!(source_candidates.contains(&"github".to_string()));

    let sort_candidates = harness::candidates(Cli::spec(), "skills search --sort ");
    assert!(sort_candidates.contains(&"trending".to_string()));
    assert!(sort_candidates.contains(&"all-time".to_string()));
    assert!(sort_candidates.contains(&"hot".to_string()));

    let mode_candidates = harness::candidates(Cli::spec(), "skills mise init --mode ");
    assert!(mode_candidates.contains(&"hooks".to_string()));
    assert!(mode_candidates.contains(&"deps".to_string()));
    assert!(mode_candidates.contains(&"all".to_string()));
}

#[test]
fn binary_usage_and_dunder_endpoint_emit_identical_kdl() {
    let out1 = harness::command!("skills-cli", "usage").assert_success();
    let out2 = harness::command!("skills-cli", "__usage_spec__").assert_success();
    assert_eq!(out1.stdout_text(), out2.stdout_text());
    assert_eq!(out1.stdout_text(), Cli::to_kdl());
}

#[test]
fn committed_usage_kdl_is_up_to_date() {
    let committed =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/skills.usage.kdl"))
            .expect("skills.usage.kdl must exist");
    assert_eq!(
        committed,
        Cli::to_kdl(),
        "skills.usage.kdl is out of date; run `(cd skills-cli && mise run render)`"
    );
}

#[test]
fn json_schemas_preserve_mise_plugin_contract() {
    let list_schema = serde_json::to_value(schemars::schema_for!(skills_cli::types::ListReport))
        .expect("ListReport schema must serialize");
    let check_schema = serde_json::to_value(schemars::schema_for!(skills_cli::types::CheckReport))
        .expect("CheckReport schema must serialize");

    let repo_props = &list_schema["$defs"]["RepoCheckStatus"]["properties"];
    for field in [
        "repo",
        "source",
        "ref",
        "lockedCommit",
        "unlocked",
        "skills",
    ] {
        assert!(
            repo_props.get(field).is_some(),
            "ListReport RepoCheckStatus missing mise-plugin field `{field}`"
        );
    }
    let skill_props = &list_schema["$defs"]["SkillStatusEntry"]["properties"];
    assert!(
        skill_props.get("health").is_some(),
        "SkillStatusEntry missing mise-plugin field `health`"
    );
    assert!(
        check_schema["properties"].get("linkError").is_some(),
        "CheckReport schema should include optional `linkError`"
    );

    let search_schema =
        serde_json::to_value(schemars::schema_for!(skills_cli::types::SearchReport))
            .expect("SearchReport schema must serialize");
    for field in ["query", "source", "total", "results", "warnings"] {
        assert!(
            search_schema["properties"].get(field).is_some(),
            "SearchReport schema missing field `{field}`"
        );
    }
    let result_props = &search_schema["$defs"]["SearchResult"]["properties"];
    for field in [
        "provider",
        "source",
        "name",
        "url",
        "official",
        "alreadyInstalled",
        "installedScopes",
        "installCommand",
    ] {
        assert!(
            result_props.get(field).is_some(),
            "SearchResult schema missing field `{field}`"
        );
    }
}
