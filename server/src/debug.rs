use crate::framework::detect::{
    ContainerKind, PhpFramework, TestRunner, detect_container, detect_php_framework,
    detect_test_runner,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub const XDEBUG_ADAPTER_NAME: &str = "Xdebug";
pub const XDEBUG_DEFAULT_PORT: u16 = 9003;
pub const SAIL_CONTAINER_ROOT: &str = "/var/www/html";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedDebugResult {
    pub scenarios: Vec<Value>,
    pub warnings: Vec<String>,
}

pub fn guess_compose_container_root(root: &Path) -> String {
    for filename in [
        "docker-compose.yml",
        "docker-compose.yaml",
        "compose.yml",
        "compose.yaml",
    ] {
        if let Ok(content) = fs::read_to_string(root.join(filename)) {
            for line in content.lines() {
                let trimmed = line.trim().trim_start_matches('-').trim();
                for prefix in [".:", "./:", "${PWD}:"] {
                    if let Some(after) = trimmed.strip_prefix(prefix) {
                        let container_path = after
                            .split(':')
                            .next()
                            .unwrap_or("")
                            .trim()
                            .trim_matches(['\'', '"']);
                        if container_path.starts_with('/') {
                            return container_path.to_string();
                        }
                    }
                }
            }
        }
    }
    SAIL_CONTAINER_ROOT.to_string()
}

pub fn build_debug_configurations(root: &Path, port: u16) -> GeneratedDebugResult {
    let framework = detect_php_framework(root);
    let container = detect_container(root);
    let test_runner = detect_test_runner(root);

    let mut scenarios = Vec::new();
    let mut warnings = Vec::new();

    // 1. Listen for Xdebug (local)
    scenarios.push(json!({
        "label": "Listen for Xdebug",
        "adapter": XDEBUG_ADAPTER_NAME,
        "request": "launch",
        "port": port
    }));

    // 2. Container pathMappings entry (Sail, DDEV, Lando, Docker Compose)
    match container {
        Some(ContainerKind::Sail) => {
            scenarios.push(json!({
                "label": "Listen for Xdebug (Sail)",
                "adapter": XDEBUG_ADAPTER_NAME,
                "request": "launch",
                "port": port,
                "pathMappings": {
                    SAIL_CONTAINER_ROOT: "$ZED_WORKTREE_ROOT"
                }
            }));
        }
        Some(ContainerKind::Ddev) => {
            scenarios.push(json!({
                "label": "Listen for Xdebug (DDEV)",
                "adapter": XDEBUG_ADAPTER_NAME,
                "request": "launch",
                "port": port,
                "pathMappings": {
                    SAIL_CONTAINER_ROOT: "$ZED_WORKTREE_ROOT"
                }
            }));
        }
        Some(ContainerKind::Lando) => {
            scenarios.push(json!({
                "label": "Listen for Xdebug (Lando)",
                "adapter": XDEBUG_ADAPTER_NAME,
                "request": "launch",
                "port": port,
                "pathMappings": {
                    "/app": "$ZED_WORKTREE_ROOT"
                }
            }));
        }
        Some(ContainerKind::DockerCompose) => {
            let guessed_root = guess_compose_container_root(root);
            let mut mappings = serde_json::Map::new();
            mappings.insert(guessed_root.clone(), json!("$ZED_WORKTREE_ROOT"));
            scenarios.push(json!({
                "label": "Listen for Xdebug (Docker)",
                "adapter": XDEBUG_ADAPTER_NAME,
                "request": "launch",
                "port": port,
                "pathMappings": Value::Object(mappings)
            }));
            warnings.push(format!(
                "Docker Compose found: check the pathMappings key of 'Listen for Xdebug (Docker)' against your container's document root (guessed {guessed_root})."
            ));
        }
        None => {}
    }

    // 3. Debug current file
    scenarios.push(json!({
        "label": "Debug current file",
        "adapter": XDEBUG_ADAPTER_NAME,
        "request": "launch",
        "program": "$ZED_FILE",
        "cwd": "$ZED_WORKTREE_ROOT",
        "port": port
    }));

    // 4. Debug framework console script (only if present on disk)
    let console_entry = match framework {
        Some(PhpFramework::Laravel) => Some(("artisan", "artisan")),
        Some(PhpFramework::Symfony) => Some(("bin/console", "bin/console")),
        Some(PhpFramework::Yii2) | Some(PhpFramework::Yii3) => Some(("yii", "yii")),
        None => None,
    };
    if let Some((label, rel_path)) = console_entry
        && root.join(rel_path).is_file()
    {
        scenarios.push(json!({
            "label": format!("Debug {label} command"),
            "adapter": XDEBUG_ADAPTER_NAME,
            "request": "launch",
            "program": format!("$ZED_WORKTREE_ROOT/{rel_path}"),
            "args": [],
            "cwd": "$ZED_WORKTREE_ROOT",
            "port": port
        }));
    }

    // 5. Debug test runner (only if present on disk)
    let runner_entry = match test_runner {
        Some(TestRunner::Pest) if root.join("vendor/bin/pest").is_file() => {
            Some(("Pest", "vendor/bin/pest", vec!["$ZED_FILE"]))
        }
        Some(TestRunner::Codeception) if root.join("vendor/bin/codecept").is_file() => Some((
            "Codeception",
            "vendor/bin/codecept",
            vec!["run", "$ZED_RELATIVE_FILE"],
        )),
        Some(TestRunner::PhpUnit) if root.join("vendor/bin/phpunit").is_file() => {
            Some(("PHPUnit", "vendor/bin/phpunit", vec!["$ZED_FILE"]))
        }
        _ => None,
    };
    if let Some((runner_label, runner_rel, args)) = runner_entry {
        scenarios.push(json!({
            "label": format!("Debug {runner_label} (current file)"),
            "adapter": XDEBUG_ADAPTER_NAME,
            "request": "launch",
            "program": format!("$ZED_WORKTREE_ROOT/{runner_rel}"),
            "args": args,
            "cwd": "$ZED_WORKTREE_ROOT",
            "port": port
        }));
    }

    GeneratedDebugResult {
        scenarios,
        warnings,
    }
}

pub fn merge_debug_scenarios(
    existing: &[Value],
    generated: &[Value],
    previously_owned: &BTreeMap<String, Value>,
) -> (Vec<Value>, BTreeMap<String, Value>) {
    let mut merged: Vec<Value> = existing.to_vec();
    let mut new_owned = BTreeMap::new();

    for scenario in generated {
        let Some(label) = scenario.get("label").and_then(|v| v.as_str()) else {
            continue;
        };
        let pos_opt = merged
            .iter()
            .position(|item| item.get("label").and_then(|v| v.as_str()) == Some(label));

        match pos_opt {
            None => {
                merged.push(scenario.clone());
                new_owned.insert(label.to_string(), scenario.clone());
            }
            Some(idx) => {
                let current = &merged[idx];
                let was_owned_unmodified = previously_owned.get(label) == Some(current);
                if was_owned_unmodified || current == scenario {
                    merged[idx] = scenario.clone();
                    new_owned.insert(label.to_string(), scenario.clone());
                } else if let Some(prev) = previously_owned.get(label) {
                    new_owned.insert(label.to_string(), prev.clone());
                }
            }
        }
    }

    (merged, new_owned)
}
