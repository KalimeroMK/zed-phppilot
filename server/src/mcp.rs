use crate::framework::detect::PhpFramework;
use crate::framework::laravel::{
    index_all_config_entries, index_all_console_commands, index_all_migration_tables,
    index_all_project_models, index_laravel_routes,
};
use crate::framework::yii_common::should_skip_dir;
use crate::index::ProjectIndex;
use crate::quality::{extract_json_payload, run_branch_review, run_quality_checks};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedRoute {
    pub name: String,
    pub path: String,
    pub methods: Vec<String>,
    pub handler: String,
    pub file: String,
    pub line: u32,
}

pub fn collect_unified_routes(index: &mut ProjectIndex, runtime: bool) -> Vec<UnifiedRoute> {
    if runtime
        && let Some(runtime_routes) = try_runtime_routes(&index.root, index.framework)
        && !runtime_routes.is_empty()
    {
        return runtime_routes;
    }

    let mut out = Vec::new();
    match index.framework {
        Some(PhpFramework::Yii3) => {
            for r in index.yii3_routes() {
                out.push(UnifiedRoute {
                    name: r.name,
                    path: r.pattern,
                    methods: r.methods,
                    handler: r.action.unwrap_or_default(),
                    file: r.file_path.display().to_string(),
                    line: r.range.start_line + 1,
                });
            }
        }
        Some(PhpFramework::Yii2) => {
            for a in index.yii2_controller_actions() {
                out.push(UnifiedRoute {
                    name: a.route.clone(),
                    path: format!("/{}", a.route),
                    methods: vec!["ANY".to_string()],
                    handler: format!("{}::{}", a.controller_class, a.action_method),
                    file: a.file_path.display().to_string(),
                    line: a.range.start_line + 1,
                });
            }
        }
        Some(PhpFramework::Symfony) => {
            for r in index.symfony_routes() {
                out.push(UnifiedRoute {
                    name: r.name,
                    path: r.path,
                    methods: r.methods,
                    handler: r.controller_action,
                    file: r.file_path.display().to_string(),
                    line: r.range.start_line + 1,
                });
            }
        }
        Some(PhpFramework::Laravel) | None => {
            for r in index_laravel_routes(&index.root) {
                out.push(UnifiedRoute {
                    name: r.name,
                    path: r.path,
                    methods: r.methods,
                    handler: r.controller_action,
                    file: r.file_path.display().to_string(),
                    line: r.range.start_line + 1,
                });
            }
        }
    }
    out
}

fn try_runtime_routes(root: &Path, framework: Option<PhpFramework>) -> Option<Vec<UnifiedRoute>> {
    match framework {
        Some(PhpFramework::Laravel) => {
            let output = Command::new("php")
                .current_dir(root)
                .args(["artisan", "route:list", "--json"])
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&output.stdout);
            let arr = extract_json_payload(&text)?.as_array()?.clone();
            let mut routes = Vec::new();
            for item in arr {
                let uri = item.get("uri").and_then(|v| v.as_str()).unwrap_or("/");
                let method = item.get("method").and_then(|v| v.as_str()).unwrap_or("ANY");
                let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let action = item.get("action").and_then(|v| v.as_str()).unwrap_or("");
                routes.push(UnifiedRoute {
                    name: name.to_string(),
                    path: if uri.starts_with('/') {
                        uri.to_string()
                    } else {
                        format!("/{uri}")
                    },
                    methods: method.split('|').map(ToOwned::to_owned).collect(),
                    handler: action.to_string(),
                    file: "artisan".to_string(),
                    line: 0,
                });
            }
            Some(routes)
        }
        Some(PhpFramework::Symfony) => {
            let output = Command::new("php")
                .current_dir(root)
                .args(["bin/console", "debug:router", "--format=json"])
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&output.stdout);
            let obj = extract_json_payload(&text)?.as_object()?.clone();
            let mut routes = Vec::new();
            for (rname, info) in obj {
                let path = info.get("path").and_then(|v| v.as_str()).unwrap_or("/");
                let method = info.get("method").and_then(|v| v.as_str()).unwrap_or("ANY");
                let ctrl = info
                    .pointer("/defaults/_controller")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                routes.push(UnifiedRoute {
                    name: rname,
                    path: path.to_string(),
                    methods: method.split('|').map(ToOwned::to_owned).collect(),
                    handler: ctrl.to_string(),
                    file: "bin/console".to_string(),
                    line: 0,
                });
            }
            Some(routes)
        }
        _ => None,
    }
}

pub fn build_module_vertical_slice(index: &mut ProjectIndex, query: &str) -> Value {
    let q = query.trim().to_ascii_lowercase();
    let all_routes = collect_unified_routes(index, false);
    let tables = index_all_migration_tables(&index.root);
    let all_models = index_all_project_models(&index.root, &tables);

    let matching_models: Vec<_> = all_models
        .into_iter()
        .filter(|m| {
            m.class_name.to_ascii_lowercase().contains(&q)
                || m.table_name.to_ascii_lowercase().contains(&q)
                || m.file_path
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains(&q)
        })
        .collect();

    let matching_routes: Vec<_> = all_routes
        .into_iter()
        .filter(|r| {
            r.name.to_ascii_lowercase().contains(&q)
                || r.path.to_ascii_lowercase().contains(&q)
                || r.handler.to_ascii_lowercase().contains(&q)
                || r.file.to_ascii_lowercase().contains(&q)
        })
        .collect();

    let mut controllers = Vec::new();
    let mut views = Vec::new();
    let mut tests = Vec::new();
    let mut migrations = Vec::new();

    for entry in WalkDir::new(&index.root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_dir()
                || !should_skip_dir(e.file_name().to_str().unwrap_or(""))
        })
        .flatten()
    {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let rel = path
            .strip_prefix(&index.root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let lower_rel = rel.to_ascii_lowercase();
        if !lower_rel.contains(&q) {
            continue;
        }
        if lower_rel.contains("test") {
            tests.push(rel);
        } else if lower_rel.contains("migration") {
            migrations.push(rel);
        } else if lower_rel.contains("controller") || lower_rel.contains("action") {
            controllers.push(rel);
        } else if lower_rel.contains("view")
            || lower_rel.contains("template")
            || lower_rel.ends_with(".twig")
            || lower_rel.ends_with(".blade.php")
        {
            views.push(rel);
        }
    }

    json!({
        "module": query,
        "models": matching_models,
        "controllers": controllers,
        "views": views,
        "routes": matching_routes,
        "migrations": migrations,
        "tests": tests,
    })
}

pub fn mcp_tools_list() -> Value {
    json!([
        {
            "name": "routes",
            "description": "Route table: name, path, methods, handler, and file location across Yii2, Yii3, Symfony, and Laravel.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Optional substring filter on route name, path, or handler" },
                    "runtime": { "type": "boolean", "description": "Opt-in runtime mode calling the framework console" }
                }
            }
        },
        {
            "name": "schema",
            "description": "Database tables and columns parsed from project migrations (Doctrine, Yii2, Yii3, Laravel).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "table": { "type": "string", "description": "Optional table name filter" }
                }
            }
        },
        {
            "name": "models",
            "description": "Entities, ActiveRecord, and Eloquent classes with columns (from migrations and properties) and relations.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Optional model class name filter" }
                }
            }
        },
        {
            "name": "module",
            "description": "One feature's vertical slice: models, controllers, views, routes, migrations, and tests.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Feature or module name (e.g. 'product', 'blog', 'user')" }
                },
                "required": ["name"]
            }
        },
        {
            "name": "config",
            "description": "Configuration values and parameters and where they are defined.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "description": "Optional config key filter" }
                }
            }
        },
        {
            "name": "commands",
            "description": "Console commands with their arguments/descriptions and class locations.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Optional command name filter" }
                }
            }
        },
        {
            "name": "quality",
            "description": "Findings from the project's own phpstan, psalm, phpcs, pint, and php-cs-fixer.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional list of file paths to check"
                    }
                }
            }
        },
        {
            "name": "branch_review",
            "description": "Git diff against a base branch plus PHP quality tool findings on the changed files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "base": { "type": "string", "description": "Base git branch or ref (default: 'main')" }
                }
            }
        }
    ])
}

pub fn handle_mcp_request(req: &Value, index: &mut ProjectIndex) -> Option<Value> {
    let method = req.get("method").and_then(|m| m.as_str())?;
    let id = req.get("id").cloned();

    match method {
        "initialize" => id.map(|id| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "phppilot",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            })
        }),
        "tools/list" => id.map(|id| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": mcp_tools_list()
                }
            })
        }),
        "tools/call" => {
            let tool_name = req
                .pointer("/params/name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let args = req
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            let payload_result: Result<Value, String> = match tool_name {
                "routes" => {
                    let runtime = args
                        .get("runtime")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let filter = args
                        .get("filter")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_ascii_lowercase());
                    let mut routes = collect_unified_routes(index, runtime);
                    if let Some(f) = filter {
                        routes.retain(|r| {
                            r.name.to_ascii_lowercase().contains(&f)
                                || r.path.to_ascii_lowercase().contains(&f)
                                || r.handler.to_ascii_lowercase().contains(&f)
                        });
                    }
                    Ok(json!(routes))
                }
                "schema" => {
                    let filter = args
                        .get("table")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_ascii_lowercase());
                    let mut tables = index_all_migration_tables(&index.root);
                    if let Some(f) = filter {
                        tables.retain(|k, _| k.to_ascii_lowercase().contains(&f));
                    }
                    Ok(json!(tables))
                }
                "models" => {
                    let filter = args
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_ascii_lowercase());
                    let tables = index_all_migration_tables(&index.root);
                    let mut models = index_all_project_models(&index.root, &tables);
                    if let Some(f) = filter {
                        models.retain(|m| {
                            m.class_name.to_ascii_lowercase().contains(&f)
                                || m.table_name.to_ascii_lowercase().contains(&f)
                        });
                    }
                    Ok(json!(models))
                }
                "module" => {
                    let name = args.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    Ok(build_module_vertical_slice(index, name))
                }
                "config" => {
                    let filter = args
                        .get("key")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_ascii_lowercase());
                    let mut entries = index_all_config_entries(&index.root);
                    if let Some(f) = filter {
                        entries.retain(|e| e.key.to_ascii_lowercase().contains(&f));
                    }
                    Ok(json!(entries))
                }
                "commands" => {
                    let filter = args
                        .get("filter")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_ascii_lowercase());
                    let mut cmds = index_all_console_commands(&index.root);
                    if let Some(f) = filter {
                        cmds.retain(|c| {
                            c.name.to_ascii_lowercase().contains(&f)
                                || c.class_name.to_ascii_lowercase().contains(&f)
                        });
                    }
                    Ok(json!(cmds))
                }
                "quality" => {
                    let paths: Vec<String> = args
                        .get("paths")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str().map(ToOwned::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    Ok(json!(run_quality_checks(&index.root, &paths)))
                }
                "branch_review" => {
                    let base = args.get("base").and_then(|v| v.as_str());
                    Ok(json!(run_branch_review(&index.root, base)))
                }
                _ => Err(format!("Unknown tool: {tool_name}")),
            };

            match payload_result {
                Ok(val) => {
                    let body = serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into());
                    id.map(|id| {
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [
                                    {
                                        "type": "text",
                                        "text": body
                                    }
                                ]
                            }
                        })
                    })
                }
                Err(msg) => id.map(|id| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {
                            "code": -32601,
                            "message": msg
                        }
                    })
                }),
            }
        }
        _ => id.map(|id| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {}
            })
        }),
    }
}

pub fn run_mcp_stdio(project_root: PathBuf) -> Result<()> {
    let mut index = ProjectIndex::new(project_root);
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(req) = serde_json::from_str::<Value>(&line)
            && let Some(resp) = handle_mcp_request(&req, &mut index)
        {
            let serialized = serde_json::to_string(&resp)?;
            writeln!(stdout, "{serialized}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}
