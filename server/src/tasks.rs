use crate::framework::detect::{
    ContainerKind, PhpFramework, TestRunner, detect_container, detect_php_framework,
    detect_quality_tools, detect_test_runner,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// Tree-sitter runnable query for Codeception `*Cest.php` public methods and Unit test methods (G6).
pub const CODECEPTION_RUNNABLES_SCM: &str = r#"; Codeception Cest class public action methods (excluding _before, _after, _failed, _passed)
((class_declaration
  name: (_) @_class_name
  (#match? @_class_name ".*Cest$")
  body: (declaration_list
    (method_declaration
      (visibility_modifier)? @_vis
      (#eq? @_vis "public")
      name: (_) @run
      (#not-match? @run "^_.*")))) @_codeception-test
  (#set! tag codeception-test))

; Codeception Cest class itself
((class_declaration
  name: (_) @run
  (#match? @run ".*Cest$")) @_codeception-cest
  (#set! tag codeception-test))
"#;

/// A Codeception test under the cursor: the `*Cest` class and, when the
/// cursor is inside one, its public test method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CestTarget {
    pub class_name: String,
    pub method: Option<String>,
}

/// Finds the Cest class of `source` and the test method that contains `line`
/// (0-based). Methods starting with `_` (`_before`, `_after`, …) are hooks.
pub fn cest_target_at_line(source: &str, line: u32) -> Option<CestTarget> {
    let lines: Vec<&str> = source.lines().collect();
    let class_name = lines.iter().find_map(|l| {
        let rest = l.trim_start().split("class ").nth(1)?;
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        name.ends_with("Cest").then_some(name)
    })?;

    let upto = (line as usize).min(lines.len().saturating_sub(1));
    let method = lines[..=upto].iter().rev().find_map(|l| {
        let trimmed = l.trim_start();
        if !trimmed.starts_with("public ") {
            return None;
        }
        let rest = trimmed.split("function ").nth(1)?;
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        Some(name)
    });

    Some(CestTarget {
        class_name,
        method: method.filter(|m| !m.is_empty() && !m.starts_with('_')),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZedTaskTemplate {
    pub label: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedTasksResult {
    pub tasks: Vec<ZedTaskTemplate>,
    pub container: Option<ContainerKind>,
    pub compose_service: Option<String>,
    pub warnings: Vec<String>,
}

pub fn detect_compose_php_services(root: &Path) -> Vec<String> {
    let excluded = [
        "mysql",
        "mariadb",
        "postgres",
        "postgresql",
        "db",
        "database",
        "redis",
        "memcached",
        "mailpit",
        "mailhog",
        "meilisearch",
        "typesense",
        "selenium",
        "nginx",
        "caddy",
        "traefik",
        "rabbitmq",
        "minio",
    ];

    for filename in [
        "docker-compose.yml",
        "docker-compose.yaml",
        "compose.yml",
        "compose.yaml",
    ] {
        let path = root.join(filename);
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };

        let mut in_services = false;
        let mut services_indent = 0usize;
        let mut service_indent: Option<usize> = None;
        let mut all_services = Vec::new();
        let mut php_preferred = Vec::new();

        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = line.bytes().take_while(|b| *b == b' ').count();

            if trimmed == "services:" {
                in_services = true;
                services_indent = indent;
                service_indent = None;
                continue;
            }

            if in_services {
                if indent <= services_indent {
                    in_services = false;
                    continue;
                }
                if service_indent.is_none() {
                    service_indent = Some(indent);
                }
                if Some(indent) == service_indent
                    && let Some(svc_name) = trimmed.strip_suffix(':')
                {
                    let svc_name = svc_name.trim().to_string();
                    let lower = svc_name.to_ascii_lowercase();
                    if excluded.contains(&lower.as_str()) {
                        continue;
                    }
                    if matches!(
                        lower.as_str(),
                        "php" | "app" | "laravel.test" | "php-fpm" | "web" | "api"
                    ) || lower.contains("php")
                    {
                        php_preferred.push(svc_name.clone());
                    }
                    all_services.push(svc_name);
                }
            }
        }

        if !php_preferred.is_empty() {
            return php_preferred;
        }
        if !all_services.is_empty() {
            return all_services;
        }
    }

    Vec::new()
}

pub fn discover_codeception_suites(root: &Path) -> Vec<String> {
    let mut suites = Vec::new();
    let tests_dir = root.join("tests");
    if let Ok(entries) = fs::read_dir(&tests_dir) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && let Some(suite) = name
                    .strip_suffix(".suite.yml")
                    .or_else(|| name.strip_suffix(".suite.dist.yml"))
            {
                let s = suite.to_string();
                if !suites.contains(&s) {
                    suites.push(s);
                }
            }
        }
    }
    suites.sort();
    suites
}

pub fn wrap_command_for_container(
    container: Option<ContainerKind>,
    compose_service: Option<&str>,
    raw_cmd: &str,
    raw_args: &[&str],
) -> (String, Vec<String>) {
    let str_args: Vec<String> = raw_args.iter().map(|s| (*s).to_string()).collect();

    match container {
        Some(ContainerKind::Sail) => {
            if raw_cmd == "php" && str_args.first().map(String::as_str) == Some("artisan") {
                let mut args = vec!["artisan".to_string()];
                args.extend_from_slice(&str_args[1..]);
                ("./vendor/bin/sail".to_string(), args)
            } else if raw_cmd == "composer" {
                let mut args = vec!["composer".to_string()];
                args.extend(str_args);
                ("./vendor/bin/sail".to_string(), args)
            } else {
                let mut args = vec!["php".to_string(), raw_cmd.to_string()];
                args.extend(str_args);
                ("./vendor/bin/sail".to_string(), args)
            }
        }
        Some(ContainerKind::Ddev) => {
            let mut args = vec!["exec".to_string(), raw_cmd.to_string()];
            args.extend(str_args);
            ("ddev".to_string(), args)
        }
        Some(ContainerKind::Lando) => {
            if raw_cmd == "composer" {
                let mut args = vec!["composer".to_string()];
                args.extend(str_args);
                ("lando".to_string(), args)
            } else if raw_cmd == "php" {
                let mut args = vec!["php".to_string()];
                args.extend(str_args);
                ("lando".to_string(), args)
            } else {
                let mut args = vec!["php".to_string(), raw_cmd.to_string()];
                args.extend(str_args);
                ("lando".to_string(), args)
            }
        }
        Some(ContainerKind::DockerCompose) => {
            let svc = compose_service.unwrap_or("app");
            let mut args = vec![
                "compose".to_string(),
                "exec".to_string(),
                svc.to_string(),
                raw_cmd.to_string(),
            ];
            args.extend(str_args);
            ("docker".to_string(), args)
        }
        None => (raw_cmd.to_string(), str_args),
    }
}

pub fn build_project_tasks(root: &Path) -> GeneratedTasksResult {
    let framework = detect_php_framework(root);
    let container = detect_container(root);
    let test_runner = detect_test_runner(root);
    let quality = detect_quality_tools(root);

    let mut warnings = Vec::new();
    let compose_service = if container == Some(ContainerKind::DockerCompose) {
        let services = detect_compose_php_services(root);
        if services.len() > 1 {
            warnings.push(format!(
                "Multiple Docker Compose PHP services detected ({}); using '{}' for .zed/tasks.json.",
                services.join(", "),
                services[0]
            ));
        }
        Some(
            services
                .into_iter()
                .next()
                .unwrap_or_else(|| "app".to_string()),
        )
    } else {
        None
    };

    let svc_ref = compose_service.as_deref();
    let mut tasks = Vec::new();

    let has_codeception = test_runner == Some(TestRunner::Codeception)
        || root.join("codeception.yml").is_file()
        || root.join("codeception.dist.yml").is_file()
        || root.join("vendor/bin/codecept").is_file();
    let has_pest = test_runner == Some(TestRunner::Pest) || root.join("vendor/bin/pest").is_file();
    let has_phpunit = test_runner == Some(TestRunner::PhpUnit)
        || root.join("vendor/bin/phpunit").is_file()
        || root.join("phpunit.xml").is_file()
        || root.join("phpunit.xml.dist").is_file();

    // 1. G6: Codeception tasks (method, file, suite, all)
    if has_codeception {
        let (cmd, args) = wrap_command_for_container(
            container,
            svc_ref,
            "./vendor/bin/codecept",
            &["run", "$ZED_RELATIVE_FILE:$ZED_SYMBOL"],
        );
        tasks.push(ZedTaskTemplate {
            label: "codecept test $ZED_SYMBOL".to_string(),
            command: cmd,
            args,
            tags: vec!["codeception-test".to_string(), "phpunit-test".to_string()],
        });

        let (cmd, args) = wrap_command_for_container(
            container,
            svc_ref,
            "./vendor/bin/codecept",
            &["run", "$ZED_RELATIVE_FILE"],
        );
        tasks.push(ZedTaskTemplate {
            label: "codecept test $ZED_FILENAME".to_string(),
            command: cmd,
            args,
            tags: vec!["codeception-test".to_string(), "phpunit-test".to_string()],
        });

        for suite in discover_codeception_suites(root) {
            let (cmd, args) = wrap_command_for_container(
                container,
                svc_ref,
                "./vendor/bin/codecept",
                &["run", &suite],
            );
            tasks.push(ZedTaskTemplate {
                label: format!("codecept run {suite} suite"),
                command: cmd,
                args,
                tags: vec!["codeception-test".to_string()],
            });
        }

        let (cmd, args) =
            wrap_command_for_container(container, svc_ref, "./vendor/bin/codecept", &["run"]);
        tasks.push(ZedTaskTemplate {
            label: "codecept run all tests".to_string(),
            command: cmd,
            args,
            tags: vec!["codeception-test".to_string()],
        });
    }

    // 2. Pest tasks (wrapped in container if present, using $ZED_RELATIVE_FILE)
    if has_pest {
        let (cmd, args) = wrap_command_for_container(
            container,
            svc_ref,
            "./vendor/bin/pest",
            &["--filter", "$ZED_SYMBOL", "$ZED_RELATIVE_FILE"],
        );
        tasks.push(ZedTaskTemplate {
            label: "pest test $ZED_SYMBOL".to_string(),
            command: cmd,
            args,
            tags: vec!["pest-test".to_string()],
        });

        let (cmd, args) = wrap_command_for_container(
            container,
            svc_ref,
            "./vendor/bin/pest",
            &["$ZED_RELATIVE_FILE"],
        );
        tasks.push(ZedTaskTemplate {
            label: "pest test $ZED_FILENAME".to_string(),
            command: cmd,
            args,
            tags: vec!["pest-test".to_string()],
        });

        let (cmd, args) = wrap_command_for_container(container, svc_ref, "./vendor/bin/pest", &[]);
        tasks.push(ZedTaskTemplate {
            label: "pest run all tests".to_string(),
            command: cmd,
            args,
            tags: vec!["pest-test".to_string()],
        });
    }

    // 3. PHPUnit tasks (wrapped in container if present, using $ZED_RELATIVE_FILE)
    if has_phpunit || (!has_codeception && !has_pest) {
        let (cmd, args) = wrap_command_for_container(
            container,
            svc_ref,
            "./vendor/bin/phpunit",
            &["--filter", "$ZED_SYMBOL", "$ZED_RELATIVE_FILE"],
        );
        tasks.push(ZedTaskTemplate {
            label: "phpunit test $ZED_SYMBOL".to_string(),
            command: cmd,
            args,
            tags: vec!["phpunit-test".to_string()],
        });

        let (cmd, args) = wrap_command_for_container(
            container,
            svc_ref,
            "./vendor/bin/phpunit",
            &["$ZED_RELATIVE_FILE"],
        );
        tasks.push(ZedTaskTemplate {
            label: "phpunit test $ZED_FILENAME".to_string(),
            command: cmd,
            args,
            tags: vec!["phpunit-test".to_string()],
        });

        let (cmd, args) =
            wrap_command_for_container(container, svc_ref, "./vendor/bin/phpunit", &[]);
        tasks.push(ZedTaskTemplate {
            label: "phpunit run all tests".to_string(),
            command: cmd,
            args,
            tags: vec!["phpunit-test".to_string()],
        });
    }

    // 4. Quality tools (Pint, PHP-CS-Fixer, PHPStan, Psalm, PHPCS)
    if quality.pint {
        let (cmd, args) = wrap_command_for_container(container, svc_ref, "./vendor/bin/pint", &[]);
        tasks.push(ZedTaskTemplate {
            label: "pint fix".to_string(),
            command: cmd,
            args,
            tags: Vec::new(),
        });
    }
    if quality.php_cs_fixer {
        let (cmd, args) =
            wrap_command_for_container(container, svc_ref, "./vendor/bin/php-cs-fixer", &["fix"]);
        tasks.push(ZedTaskTemplate {
            label: "php-cs-fixer fix".to_string(),
            command: cmd,
            args,
            tags: Vec::new(),
        });
    }
    if quality.phpstan {
        let (cmd, args) =
            wrap_command_for_container(container, svc_ref, "./vendor/bin/phpstan", &["analyse"]);
        tasks.push(ZedTaskTemplate {
            label: "phpstan analyse".to_string(),
            command: cmd,
            args,
            tags: Vec::new(),
        });
    }
    if quality.psalm {
        let (cmd, args) = wrap_command_for_container(container, svc_ref, "./vendor/bin/psalm", &[]);
        tasks.push(ZedTaskTemplate {
            label: "psalm analyse".to_string(),
            command: cmd,
            args,
            tags: Vec::new(),
        });
    }

    // 5. Framework console & Composer tasks
    match framework {
        Some(PhpFramework::Laravel) => {
            let (cmd, args) =
                wrap_command_for_container(container, svc_ref, "php", &["artisan", "list"]);
            tasks.push(ZedTaskTemplate {
                label: "artisan list".to_string(),
                command: cmd,
                args,
                tags: Vec::new(),
            });
        }
        Some(PhpFramework::Symfony) => {
            let (cmd, args) =
                wrap_command_for_container(container, svc_ref, "php", &["bin/console", "list"]);
            tasks.push(ZedTaskTemplate {
                label: "symfony console list".to_string(),
                command: cmd,
                args,
                tags: Vec::new(),
            });
        }
        Some(PhpFramework::Yii2) | Some(PhpFramework::Yii3) => {
            let (cmd, args) = wrap_command_for_container(container, svc_ref, "php", &["yii"]);
            tasks.push(ZedTaskTemplate {
                label: "yii console list".to_string(),
                command: cmd,
                args,
                tags: Vec::new(),
            });
        }
        None => {}
    }

    let (cmd, args) =
        wrap_command_for_container(container, svc_ref, "composer", &["dump-autoload"]);
    tasks.push(ZedTaskTemplate {
        label: "composer dump-autoload".to_string(),
        command: cmd,
        args,
        tags: Vec::new(),
    });

    GeneratedTasksResult {
        tasks,
        container,
        compose_service,
        warnings,
    }
}

pub fn merge_task_templates(
    existing: &[Value],
    generated: &[ZedTaskTemplate],
    previously_owned: &BTreeMap<String, Value>,
) -> (Vec<Value>, BTreeMap<String, Value>) {
    let mut merged: Vec<Value> = existing.to_vec();
    let mut new_owned = BTreeMap::new();

    for task in generated {
        let label = &task.label;
        let task_val = serde_json::to_value(task).unwrap_or_else(|_| json!({}));
        let pos_opt = merged
            .iter()
            .position(|item| item.get("label").and_then(|v| v.as_str()) == Some(label.as_str()));

        match pos_opt {
            None => {
                merged.push(task_val.clone());
                new_owned.insert(label.clone(), task_val);
            }
            Some(idx) => {
                let current = &merged[idx];
                let was_owned_unmodified = previously_owned.get(label) == Some(current);
                if was_owned_unmodified || current == &task_val {
                    merged[idx] = task_val.clone();
                    new_owned.insert(label.clone(), task_val);
                } else if let Some(prev) = previously_owned.get(label) {
                    new_owned.insert(label.clone(), prev.clone());
                }
            }
        }
    }

    (merged, new_owned)
}
