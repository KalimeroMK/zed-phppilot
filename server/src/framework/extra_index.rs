//! Project-wide indexes behind the string-literal resolvers in `extra.rs`:
//! environment variables, Symfony services and event handlers, Yii2 RBAC
//! items, Yii3 params, and PSR-4 class lookup.

use crate::framework::yii_common::should_skip_dir;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// A named thing defined at a line of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub name: String,
    /// What the entry is, e.g. a service's class or an RBAC item's kind.
    pub detail: String,
    pub file: PathBuf,
    pub line: u32,
    pub character: u32,
}

pub fn project_files(root: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_dir()
                || !should_skip_dir(e.file_name().to_str().unwrap_or(""))
        })
        .flatten()
        .map(|e| e.into_path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| extensions.contains(&e))
        })
        .collect();
    files.sort();
    files
}

pub fn project_php_files(root: &Path) -> Vec<PathBuf> {
    project_files(root, &["php"])
}

pub fn project_source_files(root: &Path) -> Vec<PathBuf> {
    project_files(root, &["php", "twig", "yaml", "yml"])
}

fn quoted(s: &str) -> Option<(String, usize)> {
    let start = s.find(['\'', '"'])?;
    let q = s.as_bytes()[start] as char;
    let end = s[(start + 1)..].find(q)? + start + 1;
    Some((s[(start + 1)..end].to_string(), start + 1))
}

// ── Environment variables ────────────────────────────────────────────────────

const ENV_FILES: [&str; 8] = [
    ".env",
    ".env.local",
    ".env.dist",
    ".env.example",
    ".env.dev",
    ".env.test",
    ".env.prod",
    ".env.docker",
];

/// Variable names from the project's dotenv files. Values are never read into
/// the index: they can be secrets, and nothing here needs them.
pub fn index_env_keys(root: &Path) -> Vec<Entry> {
    let mut entries = Vec::new();
    for name in ENV_FILES {
        let path = root.join(name);
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        for (idx, line) in body.lines().enumerate() {
            let trimmed = line.trim_start();
            let rest = trimmed.strip_prefix("export ").unwrap_or(trimmed);
            let Some(eq) = rest.find('=') else {
                continue;
            };
            let key = rest[..eq].trim();
            if key.is_empty()
                || key.starts_with('#')
                || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                continue;
            }
            entries.push(Entry {
                name: key.to_string(),
                detail: name.to_string(),
                file: path.clone(),
                line: idx as u32,
                character: (line.len() - rest.len()) as u32,
            });
        }
    }
    entries
}

// ── PSR-4 ────────────────────────────────────────────────────────────────────

/// `namespace prefix → directory` from composer.json `autoload` and `autoload-dev`.
pub fn psr4_roots(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(body) = fs::read_to_string(root.join("composer.json")) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) else {
        return Vec::new();
    };
    let mut roots = Vec::new();
    for section in ["autoload", "autoload-dev"] {
        let Some(map) = json
            .pointer(&format!("/{section}/psr-4"))
            .and_then(|v| v.as_object())
        else {
            continue;
        };
        for (prefix, dirs) in map {
            let dirs: Vec<&str> = match dirs {
                serde_json::Value::String(s) => vec![s.as_str()],
                serde_json::Value::Array(arr) => arr.iter().filter_map(|v| v.as_str()).collect(),
                _ => Vec::new(),
            };
            for dir in dirs {
                roots.push((prefix.trim_start_matches('\\').to_string(), root.join(dir)));
            }
        }
    }
    // Longest prefix first, so `App\Tests\` wins over `App\`.
    roots.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
    roots
}

/// The file that defines `fqcn` according to the project's PSR-4 map.
pub fn class_file(root: &Path, fqcn: &str) -> Option<PathBuf> {
    let fqcn = fqcn.trim_start_matches('\\');
    for (prefix, dir) in psr4_roots(root) {
        if let Some(rest) = fqcn.strip_prefix(&prefix) {
            let candidate = dir.join(format!("{}.php", rest.replace('\\', "/")));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

// ── Symfony security roles ───────────────────────────────────────────────────

/// Roles named in the security configuration: `role_hierarchy`,
/// `access_control` and anywhere else a `ROLE_…` appears in a file named
/// `security*.yaml` under `config/`. Each role is listed where it first appears.
pub fn index_symfony_roles(root: &Path) -> Vec<Entry> {
    let mut roles: Vec<Entry> = Vec::new();
    for path in project_files(&root.join("config"), &["yaml", "yml"]) {
        let is_security = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("security"));
        if !is_security {
            continue;
        }
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        for (idx, line) in body.lines().enumerate() {
            if line.trim_start().starts_with('#') {
                continue;
            }
            let mut from = 0;
            while let Some(pos) = line[from..].find("ROLE_") {
                let start = from + pos;
                let len = line[start..]
                    .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
                    .unwrap_or(line.len() - start);
                from = start + len;
                let boundary = line[..start]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
                let name = &line[start..start + len];
                if !boundary || name.len() <= 5 || roles.iter().any(|r| r.name == name) {
                    continue;
                }
                let detail = if line.trim_start().starts_with(name) {
                    "role hierarchy"
                } else {
                    "security configuration"
                };
                roles.push(Entry {
                    name: name.to_string(),
                    detail: detail.to_string(),
                    file: path.clone(),
                    line: idx as u32,
                    character: start as u32,
                });
            }
        }
    }
    roles
}

// ── Symfony services ─────────────────────────────────────────────────────────

fn service_config_files(root: &Path) -> Vec<PathBuf> {
    let config = root.join("config");
    let mut files: Vec<PathBuf> = project_files(&config, &["yaml", "yml"])
        .into_iter()
        .filter(|p| {
            let rel = p
                .strip_prefix(&config)
                .unwrap_or(p)
                .to_string_lossy()
                .replace('\\', "/");
            rel.starts_with("services") || rel.starts_with("packages/")
        })
        .collect();
    files.sort();
    files
}

/// Service ids defined under `services:` in the project's YAML config. An id
/// that is a class name is its own class; otherwise `class:` names it.
pub fn index_symfony_services(root: &Path) -> Vec<Entry> {
    let mut services = Vec::new();
    for path in service_config_files(root) {
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        let lines: Vec<&str> = body.lines().collect();
        let mut in_services = false;
        let mut child_indent = None;
        for (idx, line) in lines.iter().enumerate() {
            let indent = line.len() - line.trim_start().len();
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if indent == 0 {
                in_services = trimmed == "services:";
                child_indent = None;
                continue;
            }
            if !in_services {
                continue;
            }
            let level = *child_indent.get_or_insert(indent);
            if indent != level {
                continue;
            }
            let Some(colon) = trimmed.rfind(':') else {
                continue;
            };
            let id = trimmed[..colon].trim().trim_matches(['\'', '"']);
            if id.is_empty() || id.starts_with('_') || id.ends_with('\\') {
                continue;
            }
            // `class:` on one of the entry's own lines, or the id itself.
            let mut class = String::new();
            for child in lines.iter().skip(idx + 1) {
                let child_indent = child.len() - child.trim_start().len();
                if !child.trim().is_empty() && child_indent <= level {
                    break;
                }
                if let Some(value) = child.trim().strip_prefix("class:") {
                    class = value.trim().trim_matches(['\'', '"']).to_string();
                    break;
                }
            }
            if class.is_empty() && id.contains('\\') {
                class = id.to_string();
            }
            services.push(Entry {
                name: id.to_string(),
                detail: class,
                file: path.clone(),
                line: idx as u32,
                character: indent as u32,
            });
        }
    }
    services
}

/// Event listeners, event subscribers and Messenger handlers declared in PHP.
/// `name` is the event or message, `detail` says what handles it.
pub fn index_symfony_handlers(root: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    for path in project_php_files(&root.join("src")) {
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        if !(body.contains("AsEventListener")
            || body.contains("AsMessageHandler")
            || body.contains("EventSubscriberInterface"))
        {
            continue;
        }
        let class = body
            .lines()
            .find_map(|l| {
                let rest = l.trim_start().split("class ").nth(1)?;
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                (!name.is_empty()).then_some(name)
            })
            .unwrap_or_default();
        let lines: Vec<&str> = body.lines().collect();
        let mut in_subscribed = false;
        let mut is_message_handler = false;
        for (idx, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            let mut push = |name: String, kind: &str| {
                out.push(Entry {
                    name,
                    detail: format!("{kind} {class}"),
                    file: path.clone(),
                    line: idx as u32,
                    character: (line.len() - line.trim_start().len()) as u32,
                });
            };
            if let Some(pos) = trimmed.find("#[AsEventListener") {
                let args = &trimmed[pos..];
                let event = args
                    .split("event:")
                    .nth(1)
                    .or_else(|| args.split('(').nth(1))
                    .map(|s| {
                        s.trim()
                            .trim_start_matches(['\'', '"'])
                            .split([',', ')', '\'', '"'])
                            .next()
                            .unwrap_or("")
                            .trim()
                            .trim_end_matches("::class")
                            .to_string()
                    })
                    .unwrap_or_default();
                push(
                    if event.is_empty() {
                        "(from the method's argument type)".into()
                    } else {
                        event
                    },
                    "listener",
                );
            }
            if trimmed.contains("#[AsMessageHandler") {
                is_message_handler = true;
            }
            if is_message_handler && trimmed.contains("function __invoke(") {
                let message = trimmed
                    .split("__invoke(")
                    .nth(1)
                    .and_then(|s| s.split_whitespace().next())
                    .unwrap_or("")
                    .trim_start_matches('?')
                    .to_string();
                push(message, "message handler");
                is_message_handler = false;
            }
            if trimmed.contains("function getSubscribedEvents") {
                in_subscribed = true;
                continue;
            }
            if in_subscribed {
                if trimmed.starts_with('}') && line.len() - line.trim_start().len() <= 4 {
                    in_subscribed = false;
                    continue;
                }
                if let Some(arrow) = trimmed.find("=>") {
                    let key = trimmed[..arrow]
                        .trim()
                        .trim_start_matches("return [")
                        .trim()
                        .trim_matches(['\'', '"'])
                        .trim_end_matches("::class");
                    if !key.is_empty() && !key.starts_with('[') && !key.contains(' ') {
                        push(key.to_string(), "subscriber");
                    }
                }
            }
        }
    }
    out
}

// ── Yii2 RBAC ────────────────────────────────────────────────────────────────

/// Permissions and roles created with `createPermission('x')` / `createRole('x')`
/// anywhere in the project, and the keys of a `PhpManager` `rbac/items.php`.
pub fn index_yii2_rbac_items(root: &Path) -> Vec<Entry> {
    let mut items = Vec::new();
    for path in project_php_files(root) {
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        let is_items_file = path.ends_with("rbac/items.php");
        if !is_items_file && !body.contains("createPermission(") && !body.contains("createRole(") {
            continue;
        }
        for (idx, line) in body.lines().enumerate() {
            for (needle, kind) in [("createPermission(", "permission"), ("createRole(", "role")] {
                if let Some(pos) = line.find(needle)
                    && let Some((name, at)) = quoted(&line[(pos + needle.len())..])
                {
                    items.push(Entry {
                        name,
                        detail: kind.to_string(),
                        file: path.clone(),
                        line: idx as u32,
                        character: (pos + needle.len() + at) as u32,
                    });
                }
            }
            let indent = line.len() - line.trim_start().len();
            if is_items_file
                && indent == 4
                && line.contains("=>")
                && let Some((name, at)) = quoted(line)
            {
                items.push(Entry {
                    name,
                    detail: "item".to_string(),
                    file: path.clone(),
                    line: idx as u32,
                    character: at as u32,
                });
            }
        }
    }
    items
}

// ── Yii3 params ──────────────────────────────────────────────────────────────

/// Top-level keys of the arrays returned by `config/**/params*.php`.
pub fn index_yii3_params(root: &Path) -> Vec<Entry> {
    let mut params = Vec::new();
    for path in project_php_files(&root.join("config")) {
        let is_params = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("params"));
        if !is_params {
            continue;
        }
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        for (idx, line) in body.lines().enumerate() {
            let indent = line.len() - line.trim_start().len();
            if indent == 4
                && line.contains("=>")
                && let Some((name, at)) = quoted(line)
            {
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .display()
                    .to_string();
                params.push(Entry {
                    name,
                    detail: rel,
                    file: path.clone(),
                    line: idx as u32,
                    character: at as u32,
                });
            }
        }
    }
    params
}

/// Entries keyed by name, keeping the first definition of each.
pub fn by_name(entries: &[Entry]) -> BTreeMap<&str, &Entry> {
    let mut map = BTreeMap::new();
    for entry in entries {
        map.entry(entry.name.as_str()).or_insert(entry);
    }
    map
}
