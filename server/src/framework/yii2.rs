use crate::framework::yii_common::{
    StringLiteralAtCursor, kebab_from_studly, parse_php_tree, should_skip_dir,
    string_literal_at_cursor, unquote_string,
};
use crate::framework::yii3::TextRange;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Point};
use walkdir::WalkDir;

// ── 1. Yii2 Controller Views (`render`, `renderPartial`, `renderAjax`) ───────

pub fn controller_id_from_path(caller_file: &Path) -> Option<String> {
    let file_name = caller_file.file_name()?.to_str()?;
    let stem = file_name.strip_suffix("Controller.php")?;
    if stem.is_empty() {
        return None;
    }
    Some(kebab_from_studly(stem))
}

pub fn resolve_yii2_view_candidates(
    view_arg: &str,
    caller_file: &Path,
    project_root: &Path,
) -> Vec<PathBuf> {
    let trimmed = view_arg.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let rel_file = if trimmed.ends_with(".php") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.php")
    };

    let mut candidates = Vec::new();
    if let Some(stripped) = rel_file.strip_prefix("//") {
        candidates.push(project_root.join("views").join(stripped));
    } else if let Some(stripped) = rel_file.strip_prefix('/') {
        if let Some(module_dir) = caller_file.parent().and_then(|p| p.parent()) {
            candidates.push(module_dir.join("views").join(stripped));
        }
        candidates.push(project_root.join("views").join(stripped));
    } else if let Some(ctrl_id) = controller_id_from_path(caller_file) {
        if let Some(app_or_module_dir) = caller_file.parent().and_then(|p| p.parent()) {
            candidates.push(
                app_or_module_dir
                    .join("views")
                    .join(&ctrl_id)
                    .join(&rel_file),
            );
        }
        candidates.push(project_root.join("views").join(&ctrl_id).join(&rel_file));
        candidates.push(
            project_root
                .join("resources/views")
                .join(&ctrl_id)
                .join(&rel_file),
        );
    } else {
        if let Some(dir) = caller_file.parent() {
            candidates.push(dir.join(&rel_file));
        }
        candidates.push(project_root.join("views").join(&rel_file));
    }

    let mut unique = Vec::new();
    for c in candidates {
        if !unique.contains(&c) {
            unique.push(c);
        }
    }
    unique
}

pub fn list_yii2_controller_views(
    caller_file: &Path,
    project_root: &Path,
) -> Vec<(String, PathBuf)> {
    let mut dirs = Vec::new();
    if let Some(ctrl_id) = controller_id_from_path(caller_file) {
        if let Some(app_or_module_dir) = caller_file.parent().and_then(|p| p.parent()) {
            dirs.push(app_or_module_dir.join("views").join(&ctrl_id));
        }
        dirs.push(project_root.join("views").join(&ctrl_id));
        dirs.push(project_root.join("resources/views").join(&ctrl_id));
    }

    let mut results = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&dir).follow_links(false).into_iter().flatten() {
            let path = entry.path();
            if path.is_file()
                && path.extension().and_then(|e| e.to_str()) == Some("php")
                && let Ok(rel) = path.strip_prefix(&dir)
                && let Some(rel_str) = rel.to_str()
            {
                let view_name = rel_str
                    .replace('\\', "/")
                    .trim_end_matches(".php")
                    .to_string();
                if !results.iter().any(|(n, _)| n == &view_name) {
                    results.push((view_name, path.to_path_buf()));
                }
            }
        }
    }
    results.sort_by(|a, b| a.0.cmp(&b.0));
    results
}

pub fn detect_yii2_render_call_at_cursor(
    source: &str,
    line: u32,
    character: u32,
) -> Option<StringLiteralAtCursor> {
    let tree = parse_php_tree(source)?;
    let point = Point {
        row: line as usize,
        column: character as usize,
    };
    let mut node = tree.root_node().descendant_for_point_range(point, point)?;
    while node.kind() != "string" && node.kind() != "encapsed_string" {
        node = node.parent()?;
    }
    let arg_node = node.parent()?;
    if arg_node.kind() != "argument" {
        return None;
    }
    let args_node = arg_node.parent()?;
    if args_node.kind() != "arguments" {
        return None;
    }
    let mut c = args_node.walk();
    let first_arg = args_node
        .named_children(&mut c)
        .find(|n| n.kind() == "argument")?;
    if first_arg.id() != arg_node.id() {
        return None;
    }

    let call_node = args_node.parent()?;
    if call_node.kind() != "member_call_expression" {
        return None;
    }
    let method_name = call_node
        .child_by_field_name("name")
        .map(|n| &source[n.byte_range()])?;
    if !matches!(method_name, "render" | "renderPartial" | "renderAjax") {
        return None;
    }

    string_literal_at_cursor(source, line, character)
}

pub fn find_all_yii2_render_calls(source: &str) -> Vec<(String, TextRange)> {
    let Some(tree) = parse_php_tree(source) else {
        return Vec::new();
    };
    let mut calls = Vec::new();
    walk_yii2_render_calls(tree.root_node(), source, &mut calls);
    calls
}

/// `$this->render()` (Yii2 controllers and views) and anything that names a
/// view renderer (`$this->viewRenderer`, `$this->view`, `$view`). Other
/// receivers such as `$this->renderer` or `$twig` are unrelated `render()`
/// methods and must not produce view diagnostics.
pub fn is_view_render_receiver(receiver: &str) -> bool {
    let r = receiver.trim();
    r == "$this" || r.to_ascii_lowercase().contains("view")
}

fn walk_yii2_render_calls(node: Node, source: &str, out: &mut Vec<(String, TextRange)>) {
    if node.kind() == "member_call_expression"
        && let Some(name_node) = node.child_by_field_name("name")
    {
        let method_name = &source[name_node.byte_range()];
        let receiver = node
            .child_by_field_name("object")
            .map(|n| &source[n.byte_range()])
            .unwrap_or("");
        if matches!(method_name, "render" | "renderPartial" | "renderAjax")
            && is_view_render_receiver(receiver)
            && let Some(args_node) = node.child_by_field_name("arguments")
        {
            let mut c = args_node.walk();
            if let Some(first_arg) = args_node
                .named_children(&mut c)
                .find(|n| n.kind() == "argument")
            {
                let mut ac = first_arg.walk();
                if let Some(str_node) = first_arg
                    .named_children(&mut ac)
                    .find(|n| n.kind() == "string" || n.kind() == "encapsed_string")
                    && let Some(view_name) = unquote_string(&source[str_node.byte_range()])
                {
                    out.push((view_name, TextRange::from_node(str_node)));
                }
            }
        }
    }
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        walk_yii2_render_calls(child, source, out);
    }
}

// ── 2. Yii2 Routes (`Url::to`, `Url::toRoute`, `redirect`) ───────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Yii2ActionEntry {
    pub route: String,
    pub controller_class: String,
    pub action_method: String,
    pub file_path: PathBuf,
    pub range: TextRange,
}

pub fn index_yii2_controller_actions(project_root: &Path) -> Vec<Yii2ActionEntry> {
    let mut actions = Vec::new();

    for entry in WalkDir::new(project_root)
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
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !file_name.ends_with("Controller.php") {
            continue;
        }
        let Some(ctrl_id) = controller_id_from_path(path) else {
            continue;
        };
        let Ok(source) = fs::read_to_string(path) else {
            continue;
        };
        let Some(tree) = parse_php_tree(&source) else {
            continue;
        };

        let ctrl_class = file_name.trim_end_matches(".php").to_string();
        extract_controller_action_methods(
            tree.root_node(),
            &source,
            &ctrl_id,
            &ctrl_class,
            path,
            &mut actions,
        );
    }

    actions.sort_by(|a, b| a.route.cmp(&b.route));
    actions
}

fn extract_controller_action_methods(
    node: Node,
    source: &str,
    ctrl_id: &str,
    ctrl_class: &str,
    file_path: &Path,
    out: &mut Vec<Yii2ActionEntry>,
) {
    if node.kind() == "method_declaration"
        && let Some(name_node) = node.child_by_field_name("name")
    {
        let method_name = source[name_node.byte_range()].trim();
        if let Some(action_studly) = method_name.strip_prefix("action")
            && !action_studly.is_empty()
            && action_studly
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase())
        {
            let action_id = kebab_from_studly(action_studly);
            let route = format!("{ctrl_id}/{action_id}");
            out.push(Yii2ActionEntry {
                route,
                controller_class: ctrl_class.to_string(),
                action_method: method_name.to_string(),
                file_path: file_path.to_path_buf(),
                range: TextRange::from_node(name_node),
            });
        }
    }
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        extract_controller_action_methods(child, source, ctrl_id, ctrl_class, file_path, out);
    }
}

pub fn detect_yii2_url_route_at_cursor(
    source: &str,
    line: u32,
    character: u32,
) -> Option<StringLiteralAtCursor> {
    let tree = parse_php_tree(source)?;
    let point = Point {
        row: line as usize,
        column: character as usize,
    };
    let mut node = tree.root_node().descendant_for_point_range(point, point)?;
    while node.kind() != "string" && node.kind() != "encapsed_string" {
        node = node.parent()?;
    }

    // Walk up up to 4 levels to find `Url::to(...)`, `Url::toRoute(...)`, or `$this->redirect(...)`
    let mut cur = Some(node);
    let mut is_url_call = false;
    for _ in 0..5 {
        let Some(parent) = cur.and_then(|n| n.parent()) else {
            break;
        };
        if parent.kind() == "scoped_call_expression" {
            let scope = parent
                .child_by_field_name("scope")
                .map(|n| &source[n.byte_range()])
                .unwrap_or("");
            let name = parent
                .child_by_field_name("name")
                .map(|n| &source[n.byte_range()])
                .unwrap_or("");
            if (scope == "Url" || scope.ends_with("\\Url")) && matches!(name, "to" | "toRoute") {
                is_url_call = true;
                break;
            }
        } else if parent.kind() == "member_call_expression" {
            let name = parent
                .child_by_field_name("name")
                .map(|n| &source[n.byte_range()])
                .unwrap_or("");
            if name == "redirect" {
                is_url_call = true;
                break;
            }
        }
        cur = Some(parent);
    }

    if !is_url_call {
        return None;
    }

    string_literal_at_cursor(source, line, character)
}

// ── 3. Yii2 Application Components (`Yii::$app->componentId`) ────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Yii2ComponentEntry {
    pub id: String,
    pub class_name: String,
    pub config_file: Option<PathBuf>,
    pub range: Option<TextRange>,
}

pub fn index_yii2_components(project_root: &Path) -> BTreeMap<String, Yii2ComponentEntry> {
    let mut components = BTreeMap::new();

    let builtin = [
        ("db", "yii\\db\\Connection"),
        ("cache", "yii\\caching\\CacheInterface"),
        ("user", "yii\\web\\User"),
        ("request", "yii\\web\\Request"),
        ("response", "yii\\web\\Response"),
        ("session", "yii\\web\\Session"),
        ("mailer", "yii\\mail\\MailerInterface"),
        ("log", "yii\\log\\Dispatcher"),
        ("urlManager", "yii\\web\\UrlManager"),
        ("i18n", "yii\\i18n\\I18N"),
        ("formatter", "yii\\i18n\\Formatter"),
        ("security", "yii\\base\\Security"),
        ("assetManager", "yii\\web\\AssetManager"),
        ("authManager", "yii\\rbac\\ManagerInterface"),
        ("errorHandler", "yii\\web\\ErrorHandler"),
        ("view", "yii\\web\\View"),
    ];

    for (id, cls) in builtin {
        components.insert(
            id.to_string(),
            Yii2ComponentEntry {
                id: id.to_string(),
                class_name: cls.to_string(),
                config_file: None,
                range: None,
            },
        );
    }

    let config_files = [
        "config/web.php",
        "config/console.php",
        "config/main.php",
        "common/config/main.php",
        "frontend/config/main.php",
        "backend/config/main.php",
    ];

    for rel in config_files {
        let path = project_root.join(rel);
        if !path.is_file() {
            continue;
        }
        if let Ok(source) = fs::read_to_string(&path)
            && source.contains("components")
            && let Some(tree) = parse_php_tree(&source)
        {
            extract_components_from_config(tree.root_node(), &source, &path, &mut components);
        }
    }

    components
}

fn extract_components_from_config(
    node: Node,
    source: &str,
    file_path: &Path,
    components: &mut BTreeMap<String, Yii2ComponentEntry>,
) {
    if node.kind() == "array_element_initializer" {
        let mut c = node.walk();
        let children: Vec<Node> = node.named_children(&mut c).collect();
        if children.len() == 2
            && let Some(key_str) = unquote_string(&source[children[0].byte_range()])
            && key_str == "components"
            && children[1].kind() == "array_creation_expression"
        {
            let comp_array = children[1];
            let mut ac = comp_array.walk();
            for elem in comp_array.named_children(&mut ac) {
                if elem.kind() == "array_element_initializer" {
                    let mut ec = elem.walk();
                    let pair: Vec<Node> = elem.named_children(&mut ec).collect();
                    if pair.len() == 2
                        && let Some(comp_id) = unquote_string(&source[pair[0].byte_range()])
                    {
                        let class_name =
                            extract_component_class(pair[1], source).unwrap_or_else(|| {
                                components
                                    .get(&comp_id)
                                    .map(|e| e.class_name.clone())
                                    .unwrap_or_else(|| "yii\\base\\Component".to_string())
                            });
                        components.insert(
                            comp_id.clone(),
                            Yii2ComponentEntry {
                                id: comp_id,
                                class_name,
                                config_file: Some(file_path.to_path_buf()),
                                range: Some(TextRange::from_node(pair[0])),
                            },
                        );
                    }
                }
            }
            return;
        }
    }
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        extract_components_from_config(child, source, file_path, components);
    }
}

fn extract_component_class(val_node: Node, source: &str) -> Option<String> {
    if val_node.kind() == "array_creation_expression" {
        let mut c = val_node.walk();
        for elem in val_node.named_children(&mut c) {
            if elem.kind() == "array_element_initializer" {
                let mut ec = elem.walk();
                let pair: Vec<Node> = elem.named_children(&mut ec).collect();
                if pair.len() == 2
                    && let Some(k) = unquote_string(&source[pair[0].byte_range()])
                    && k == "class"
                {
                    let raw_v = source[pair[1].byte_range()].trim();
                    if let Some(str_v) = unquote_string(raw_v) {
                        return Some(str_v);
                    }
                    return Some(raw_v.trim_end_matches("::class").to_string());
                }
            }
        }
    }
    None
}

pub fn detect_yii2_app_component_at_cursor(
    source: &str,
    line: u32,
    character: u32,
) -> Option<String> {
    let line_str = source.lines().nth(line as usize)?;
    let col = (character as usize).min(line_str.len());
    let before = &line_str[..col];

    let marker = "Yii::$app->";
    let pos = before.rfind(marker)?;
    let after_marker = &line_str[(pos + marker.len())..];

    // Check that the cursor is still on the component identifier immediately after `Yii::$app->`
    let between_marker_and_cursor = &before[(pos + marker.len())..];
    if !between_marker_and_cursor
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }

    let comp_id: String = after_marker
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    Some(comp_id)
}
