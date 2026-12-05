use phppilot::parse::jsonc::parse_jsonc;
use phppilot::setup::{SetupOptions, run_setup};
use phppilot::tasks::{CODECEPTION_RUNNABLES_SCM, build_project_tasks};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use streaming_iterator::StreamingIterator;
use tempfile::tempdir;
use tree_sitter::{Parser, Query, QueryCursor};

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dst.join(entry.file_name()));
        } else {
            fs::copy(entry.path(), dst.join(entry.file_name())).unwrap();
        }
    }
}

fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

#[test]
fn test_g6_codeception_runnables_query_and_tasks() {
    let language: tree_sitter::Language = tree_sitter_php::LANGUAGE_PHP.into();
    let query = Query::new(&language, CODECEPTION_RUNNABLES_SCM)
        .expect("CODECEPTION_RUNNABLES_SCM must be a valid tree-sitter-php query");

    let cest_php = r#"<?php
final class LoginCest
{
    public function _before(AcceptanceTester $I): void {}

    public function tryToLogin(AcceptanceTester $I): void
    {
        $I->amOnPage('/login');
    }
}
"#;

    let mut parser = Parser::new();
    parser.set_language(&language).unwrap();
    let tree = parser.parse(cest_php, None).unwrap();

    let run_idx = query.capture_index_for_name("run").unwrap();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(&query, tree.root_node(), cest_php.as_bytes());
    let mut captured_runs = Vec::new();
    while let Some(m) = matches.next() {
        for cap in m.captures {
            if cap.index == run_idx {
                captured_runs.push(cest_php[cap.node.byte_range()].to_string());
            }
        }
    }
    assert!(captured_runs.contains(&"tryToLogin".to_string()));
    assert!(captured_runs.contains(&"LoginCest".to_string()));
    assert!(!captured_runs.contains(&"_before".to_string()));

    // Verify Codeception tasks generation with suites
    let proj = tempdir().unwrap();
    fs::write(
        proj.path().join("codeception.yml"),
        "paths:\n  tests: tests\n",
    )
    .unwrap();
    fs::create_dir_all(proj.path().join("tests")).unwrap();
    fs::write(
        proj.path().join("tests/Unit.suite.yml"),
        "actor: UnitTester\n",
    )
    .unwrap();
    fs::write(
        proj.path().join("tests/Api.suite.yml"),
        "actor: ApiTester\n",
    )
    .unwrap();

    let generated = build_project_tasks(proj.path());
    let single_method = generated
        .tasks
        .iter()
        .find(|t| t.label == "codecept test $ZED_SYMBOL")
        .expect("codecept single method task");
    assert_eq!(single_method.command, "./vendor/bin/codecept");
    assert_eq!(
        single_method.args,
        vec!["run", "$ZED_RELATIVE_FILE:$ZED_SYMBOL"]
    );
    assert!(
        generated
            .tasks
            .iter()
            .any(|t| t.label == "codecept run Api suite")
    );
    assert!(
        generated
            .tasks
            .iter()
            .any(|t| t.label == "codecept run Unit suite")
    );
}

#[test]
fn test_g7_and_g8_sail_container_tasks_and_xdebug_path_mappings_with_user_edit_preservation() {
    let tmp_home = tempdir().unwrap();
    let tmp_proj = tempdir().unwrap();
    copy_dir_recursive(&fixture_dir("laravel"), tmp_proj.path());

    let user_settings_path = tmp_home.path().join(".config/zed/settings.json");
    let opts = SetupOptions {
        project_root: tmp_proj.path().to_path_buf(),
        user_settings_path,
        home_dir: tmp_home.path().to_path_buf(),
        cli_intelephense_key: None,
        phppilot_binary: "phppilot".to_string(),
        prefer_official_laravel: false,
        with_phpactor: true,
        write_user_settings: true,
        project_only: false,
    };

    let outcome1 = run_setup(&opts, None).unwrap();
    assert!(outcome1.tasks_changed);
    assert!(outcome1.debug_changed);

    // Verify G7: Sail container wrapping in `.zed/tasks.json`
    let tasks_raw = fs::read_to_string(tmp_proj.path().join(".zed/tasks.json")).unwrap();
    let tasks_json: Vec<Value> = parse_jsonc(&tasks_raw).unwrap().as_array().unwrap().clone();
    let phpunit_task = tasks_json
        .iter()
        .find(|t| t["label"] == json!("phpunit test $ZED_SYMBOL"))
        .expect("phpunit task in Sail project");
    assert_eq!(phpunit_task["command"], json!("./vendor/bin/sail"));
    assert_eq!(
        phpunit_task["args"],
        json!([
            "php",
            "./vendor/bin/phpunit",
            "--filter",
            "$ZED_SYMBOL",
            "$ZED_RELATIVE_FILE"
        ])
    );

    let phpstan_task = tasks_json
        .iter()
        .find(|t| t["label"] == json!("phpstan analyse"))
        .expect("phpstan task in Sail project");
    assert_eq!(phpstan_task["command"], json!("./vendor/bin/sail"));

    let artisan_task = tasks_json
        .iter()
        .find(|t| t["label"] == json!("artisan list"))
        .expect("artisan task in Sail project");
    assert_eq!(artisan_task["command"], json!("./vendor/bin/sail"));
    assert_eq!(artisan_task["args"], json!(["artisan", "list"]));

    // Verify G8: Xdebug `.zed/debug.json` with Sail pathMappings (`/var/www/html` -> `$ZED_WORKTREE_ROOT`)
    let debug_raw = fs::read_to_string(tmp_proj.path().join(".zed/debug.json")).unwrap();
    let mut debug_json: Vec<Value> = parse_jsonc(&debug_raw).unwrap().as_array().unwrap().clone();
    let sail_debug = debug_json
        .iter()
        .find(|d| d["label"] == json!("Listen for Xdebug (Sail)"))
        .expect("Listen for Xdebug (Sail) scenario");
    assert_eq!(sail_debug["adapter"], json!("Xdebug"));
    assert_eq!(sail_debug["request"], json!("launch"));
    assert_eq!(sail_debug["port"], json!(9003));
    assert_eq!(
        sail_debug["pathMappings"]["/var/www/html"],
        json!("$ZED_WORKTREE_ROOT")
    );

    // Second run with no changes must be a complete no-op
    let outcome2 = run_setup(&opts, None).unwrap();
    assert!(!outcome2.tasks_changed);
    assert!(!outcome2.debug_changed);

    // Simulate user editing the port of "Listen for Xdebug (Sail)" from 9003 to 9009
    for scenario in &mut debug_json {
        if scenario["label"] == json!("Listen for Xdebug (Sail)") {
            scenario["port"] = json!(9009);
        }
    }
    fs::write(
        tmp_proj.path().join(".zed/debug.json"),
        serde_json::to_string_pretty(&debug_json).unwrap() + "\n",
    )
    .unwrap();

    // Third run must NOT overwrite the user's edited 9009 port!
    let _outcome3 = run_setup(&opts, None).unwrap();
    let after_debug_raw = fs::read_to_string(tmp_proj.path().join(".zed/debug.json")).unwrap();
    let after_debug_json: Vec<Value> = parse_jsonc(&after_debug_raw)
        .unwrap()
        .as_array()
        .unwrap()
        .clone();
    let preserved = after_debug_json
        .iter()
        .find(|d| d["label"] == json!("Listen for Xdebug (Sail)"))
        .unwrap();
    assert_eq!(
        preserved["port"],
        json!(9009),
        "User edit in .zed/debug.json must never be overwritten"
    );
}

#[test]
fn test_docker_compose_multiple_services_and_custom_docroot_warning() {
    let tmp_home = tempdir().unwrap();
    let tmp_proj = tempdir().unwrap();
    fs::write(
        tmp_proj.path().join("composer.json"),
        r#"{"name": "demo/compose"}"#,
    )
    .unwrap();
    fs::write(
        tmp_proj.path().join("docker-compose.yml"),
        r#"services:
  mysql:
    image: mysql:8.0
  php-web:
    image: php:8.3-fpm
    volumes:
      - ./:/var/www/custom_root
  php-worker:
    image: php:8.3-cli
"#,
    )
    .unwrap();

    let opts = SetupOptions {
        project_root: tmp_proj.path().to_path_buf(),
        user_settings_path: tmp_home.path().join(".config/zed/settings.json"),
        home_dir: tmp_home.path().to_path_buf(),
        cli_intelephense_key: None,
        phppilot_binary: "phppilot".to_string(),
        prefer_official_laravel: false,
        with_phpactor: true,
        write_user_settings: true,
        project_only: false,
    };

    let outcome = run_setup(&opts, None).unwrap();
    assert!(
        outcome
            .warnings
            .iter()
            .any(|w| w.contains("Multiple Docker Compose PHP services")),
        "expected multiple PHP services warning, got {:?}",
        outcome.warnings
    );
    assert!(
        outcome
            .warnings
            .iter()
            .any(|w| w.contains("/var/www/custom_root")),
        "expected guessed document root warning, got {:?}",
        outcome.warnings
    );

    let debug_raw = fs::read_to_string(tmp_proj.path().join(".zed/debug.json")).unwrap();
    let debug_json: Vec<Value> = parse_jsonc(&debug_raw).unwrap().as_array().unwrap().clone();
    let docker_debug = debug_json
        .iter()
        .find(|d| d["label"] == json!("Listen for Xdebug (Docker)"))
        .unwrap();
    assert_eq!(
        docker_debug["pathMappings"]["/var/www/custom_root"],
        json!("$ZED_WORKTREE_ROOT")
    );
}
