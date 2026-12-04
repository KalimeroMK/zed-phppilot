use crate::devtools::{read_log, run_tests};
use crate::exec::{ExecTarget, container_project_root, exec_target, project_command};
use crate::framework::detect::PhpFramework;
use crate::framework::laravel::{
    add_tables_from_models, index_all_config_entries, index_all_console_commands,
    index_all_migration_tables, index_all_project_models, index_laravel_routes,
};
use crate::framework::yii_common::should_skip_dir;
use crate::index::ProjectIndex;
use crate::quality::{
    extract_json_payload, run_branch_review, run_selected_quality_checks, run_with_timeout,
    tool_timeout,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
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
            let cmd = project_command(root, "php", &["artisan", "route:list", "--json"]);
            let output = run_with_timeout(cmd, tool_timeout()).ok()?;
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
            let cmd = project_command(
                root,
                "php",
                &["bin/console", "debug:router", "--format=json"],
            );
            let output = run_with_timeout(cmd, tool_timeout()).ok()?;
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

const DEFAULT_PAGE_LIMIT: usize = 50;
const MAX_PAGE_LIMIT: usize = 500;
/// Up to this many tables or models are returned in full without a filter.
const SUMMARY_THRESHOLD: usize = 8;

fn lower_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
}

fn string_list_arg(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn page_limit(args: &Value) -> usize {
    args.get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, MAX_PAGE_LIMIT))
        .unwrap_or(DEFAULT_PAGE_LIMIT)
}

/// Wraps a JSON array as `{total, offset, returned, items}` and cuts it to the
/// requested page, adding `next_offset` when more items remain.
pub fn paginate(items: Value, args: &Value) -> Value {
    let all = match items {
        Value::Array(arr) => arr,
        other => return other,
    };
    let total = all.len();
    let limit = page_limit(args);
    let offset = args
        .get("offset")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(0)
        .min(total);
    let page: Vec<Value> = all.into_iter().skip(offset).take(limit).collect();
    let returned = page.len();
    let mut result = json!({
        "total": total,
        "offset": offset,
        "returned": returned,
        "items": page,
    });
    if offset + returned < total {
        result["next_offset"] = json!(offset + returned);
    }
    result
}

/// Replaces a model's `columns` and `relations` arrays with their lengths.
fn summarize_model(item: &mut Value) {
    for key in ["columns", "relations"] {
        if let Some(len) = item.get(key).and_then(|v| v.as_array()).map(Vec::len) {
            item[key] = json!(len);
        }
    }
}

/// Rewrites every absolute path under the project root as a relative one.
pub fn relativize_paths(value: &mut Value, root: &Path) {
    let prefix = format!("{}/", root.to_string_lossy().trim_end_matches('/'));
    fn walk(value: &mut Value, prefix: &str) {
        match value {
            Value::String(s) => {
                if let Some(rel) = s.strip_prefix(prefix) {
                    *s = rel.to_string();
                }
            }
            Value::Array(arr) => arr.iter_mut().for_each(|v| walk(v, prefix)),
            Value::Object(map) => map.values_mut().for_each(|v| walk(v, prefix)),
            _ => {}
        }
    }
    walk(value, &prefix);
}

pub fn mcp_tools_list() -> Value {
    let limit = json!({ "type": "integer", "description": "Maximum items to return (default 50, max 500)" });
    let offset = json!({ "type": "integer", "description": "Items to skip; use `next_offset` from the previous page" });
    json!([
        {
            "name": "routes",
            "description": "Route table: name, path, methods, handler, file and line, for Yii2, Yii3, Symfony and Laravel. Returns {total, offset, returned, items}; paths are relative to the project root.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Substring of the route name, path or handler" },
                    "runtime": { "type": "boolean", "description": "Ask the framework console instead of reading the source (boots the app)" },
                    "limit": limit,
                    "offset": offset
                }
            }
        },
        {
            "name": "schema",
            "description": "Database tables and columns read from migrations. Without `table`, a project with many tables returns only table names with column counts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "table": { "type": "string", "description": "Substring of the table name; returns the columns of every match" }
                }
            }
        },
        {
            "name": "models",
            "description": "ActiveRecord, Doctrine entity and Eloquent classes with columns and relations. Without `name`, a project with many models returns a summary with counts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Substring of the class or table name; returns the full models" },
                    "limit": limit,
                    "offset": offset
                }
            }
        },
        {
            "name": "module",
            "description": "One feature's files: models, controllers, views, routes, migrations and tests whose name or path contains `name`. Each list is cut to `limit`; `totals` has the full counts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Module or feature name, e.g. 'Product'" },
                    "limit": limit
                },
                "required": ["name"]
            }
        },
        {
            "name": "config",
            "description": "Configuration keys and container parameters with their value, file and line.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "description": "Substring of the config key, e.g. 'mail.'" },
                    "limit": limit,
                    "offset": offset
                }
            }
        },
        {
            "name": "commands",
            "description": "Console commands (#[AsCommand], Laravel $signature, Yii commands) with their class and file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Substring of the command name or class" },
                    "limit": limit,
                    "offset": offset
                }
            }
        },
        {
            "name": "quality",
            "description": "Findings from the project's own phpstan, psalm, phpcs, pint and php-cs-fixer, run from vendor/bin in check-only mode. Pass `paths`; a whole-project run can take minutes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "paths": { "type": "array", "items": { "type": "string" }, "description": "Files or directories to check, relative to the project root" },
                    "tools": { "type": "array", "items": { "type": "string", "enum": ["pint", "php-cs-fixer", "phpstan", "psalm", "phpcs"] }, "description": "Run only these tools (default: every configured tool)" }
                }
            }
        },
        {
            "name": "services",
            "description": "Symfony services defined in the YAML config, and the event listeners, event subscribers and Messenger handlers declared in src/. Classes registered only by autowiring a `resource` directory are not listed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["service", "listener", "subscriber", "handler"], "description": "Only this kind" },
                    "filter": { "type": "string", "description": "Substring of the id, class, event or message" },
                    "limit": limit,
                    "offset": offset
                }
            }
        },
        {
            "name": "tests",
            "description": "Runs the project's test runner (Pest, PHPUnit or Codeception) and returns pass/fail, the result lines and the end of the output. Pass `path` and `filter` to run one file or one test; without them the whole suite runs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Test file or directory, relative to the project root" },
                    "filter": { "type": "string", "description": "Test method or description" }
                }
            }
        },
        {
            "name": "logs",
            "description": "The last lines of the newest application log (var/log, storage/logs, runtime/logs).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "lines": { "type": "integer", "description": "How many lines (default 40, max 400)" },
                    "contains": { "type": "string", "description": "Keep only lines containing this text, e.g. ERROR" },
                    "file": { "type": "string", "description": "A log file name instead of the newest one" }
                }
            }
        },
        {
            "name": "branch_review",
            "description": "Git diff against a base branch plus quality findings on the changed PHP files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "base": { "type": "string", "description": "Base branch or ref (default: 'main')" }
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
                    let filter = lower_arg(&args, "filter");
                    let mut routes = collect_unified_routes(index, runtime);
                    if let Some(f) = filter {
                        routes.retain(|r| {
                            r.name.to_ascii_lowercase().contains(&f)
                                || r.path.to_ascii_lowercase().contains(&f)
                                || r.handler.to_ascii_lowercase().contains(&f)
                        });
                    }
                    Ok(paginate(json!(routes), &args))
                }
                "schema" => {
                    let filter = lower_arg(&args, "table");
                    let mut tables = index_all_migration_tables(&index.root);
                    let models = index_all_project_models(&index.root, &tables);
                    add_tables_from_models(&mut tables, &models);
                    let detail = filter.is_some() || tables.len() <= SUMMARY_THRESHOLD;
                    if let Some(f) = filter {
                        tables.retain(|k, _| k.to_ascii_lowercase().contains(&f));
                    }
                    let total = tables.len();
                    let mut names: Vec<&String> = tables.keys().collect();
                    names.sort();
                    let mut out = serde_json::Map::new();
                    for name in names {
                        let value = if detail {
                            json!(tables[name])
                        } else {
                            json!(tables[name].len())
                        };
                        out.insert(name.clone(), value);
                    }
                    let mut result = json!({ "total": total, "detail": detail, "tables": out });
                    if !detail {
                        result["hint"] = json!(
                            "Values are column counts. Pass `table` (substring) for the columns."
                        );
                    }
                    Ok(result)
                }
                "models" => {
                    let filter = lower_arg(&args, "name");
                    let tables = index_all_migration_tables(&index.root);
                    let mut models = index_all_project_models(&index.root, &tables);
                    let detail = filter.is_some() || models.len() <= SUMMARY_THRESHOLD;
                    if let Some(f) = filter {
                        models.retain(|m| {
                            m.class_name.to_ascii_lowercase().contains(&f)
                                || m.table_name.to_ascii_lowercase().contains(&f)
                        });
                    }
                    let mut items = json!(models);
                    if !detail && let Some(arr) = items.as_array_mut() {
                        for item in arr {
                            summarize_model(item);
                        }
                    }
                    let mut result = paginate(items, &args);
                    result["detail"] = json!(detail);
                    if !detail {
                        result["hint"] = json!(
                            "`columns` and `relations` are counts. Pass `name` (substring) for the full model."
                        );
                    }
                    Ok(result)
                }
                "module" => {
                    let name = args.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    if name.trim().is_empty() {
                        Err("`name` is required".to_string())
                    } else {
                        let mut slice = build_module_vertical_slice(index, name);
                        let limit = page_limit(&args);
                        if let Some(obj) = slice.as_object_mut() {
                            let mut counts = serde_json::Map::new();
                            for (key, value) in obj.iter_mut() {
                                if let Some(arr) = value.as_array_mut() {
                                    counts.insert(key.clone(), json!(arr.len()));
                                    if key == "models" {
                                        for item in arr.iter_mut() {
                                            summarize_model(item);
                                        }
                                    }
                                    arr.truncate(limit);
                                }
                            }
                            obj.insert("totals".to_string(), Value::Object(counts));
                        }
                        Ok(slice)
                    }
                }
                "config" => {
                    let filter = lower_arg(&args, "key");
                    let mut entries = index_all_config_entries(&index.root);
                    if let Some(f) = filter {
                        entries.retain(|e| e.key.to_ascii_lowercase().contains(&f));
                    }
                    Ok(paginate(json!(entries), &args))
                }
                "commands" => {
                    let filter = lower_arg(&args, "filter");
                    let mut cmds = index_all_console_commands(&index.root);
                    if let Some(f) = filter {
                        cmds.retain(|c| {
                            c.name.to_ascii_lowercase().contains(&f)
                                || c.class_name.to_ascii_lowercase().contains(&f)
                        });
                    }
                    Ok(paginate(json!(cmds), &args))
                }
                "quality" => {
                    let paths = string_list_arg(&args, "paths");
                    let tools = string_list_arg(&args, "tools");
                    let only = (!tools.is_empty()).then_some(tools.as_slice());
                    Ok(json!(run_selected_quality_checks(
                        &index.root,
                        &paths,
                        only
                    )))
                }
                "services" => {
                    let filter = lower_arg(&args, "filter");
                    let kind = lower_arg(&args, "kind");
                    let mut entries: Vec<Value> = Vec::new();
                    if kind.as_deref().is_none_or(|k| k == "service") {
                        for s in index.symfony_services() {
                            entries.push(json!({
                                "kind": "service", "id": s.name, "class": s.detail,
                                "file": s.file, "line": s.line + 1
                            }));
                        }
                    }
                    if kind.as_deref().is_none_or(|k| k != "service") {
                        for h in index.symfony_handlers() {
                            let (what, class) =
                                h.detail.rsplit_once(' ').unwrap_or((&h.detail, ""));
                            if kind.as_deref().is_some_and(|k| !what.contains(k)) {
                                continue;
                            }
                            entries.push(json!({
                                "kind": what, "handles": h.name, "class": class,
                                "file": h.file, "line": h.line + 1
                            }));
                        }
                    }
                    if let Some(f) = filter {
                        entries.retain(|e| e.to_string().to_ascii_lowercase().contains(&f));
                    }
                    Ok(paginate(Value::Array(entries), &args))
                }
                "tests" => {
                    let path = args.get("path").and_then(|v| v.as_str());
                    let filter = args.get("filter").and_then(|v| v.as_str());
                    run_tests(&index.root, path, filter).map(|r| json!(r))
                }
                "logs" => {
                    let file = args.get("file").and_then(|v| v.as_str());
                    let contains = args.get("contains").and_then(|v| v.as_str());
                    let lines = args.get("lines").and_then(|v| v.as_u64()).unwrap_or(40) as usize;
                    read_log(&index.root, file, contains, lines).map(|r| json!(r))
                }
                "branch_review" => {
                    let base = args.get("base").and_then(|v| v.as_str());
                    Ok(json!(run_branch_review(&index.root, base)))
                }
                _ => Err(format!("Unknown tool: {tool_name}")),
            };

            match payload_result {
                Ok(mut val) => {
                    // Compact JSON with project-relative paths: the reader is
                    // an agent, and every byte here is context it pays for.
                    relativize_paths(&mut val, &index.root);
                    // Tools that ran in the container report container paths.
                    if let ExecTarget::Container(kind) = exec_target(&index.root) {
                        let mounted_at = container_project_root(&index.root, kind);
                        relativize_paths(&mut val, Path::new(&mounted_at));
                    }
                    let body = serde_json::to_string(&val).unwrap_or_else(|_| "{}".into());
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
                // An unknown tool is a protocol error; a tool that ran and
                // failed reports that as its result, so the agent can read why.
                Err(msg) if msg.starts_with("Unknown tool") => id.map(|id| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {
                            "code": -32601,
                            "message": msg
                        }
                    })
                }),
                Err(msg) => id.map(|id| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": msg }],
                            "isError": true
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
