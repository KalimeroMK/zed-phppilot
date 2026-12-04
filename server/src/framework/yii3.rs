use crate::framework::yii_common::{
    YiiAliasEntry, expand_alias_string, kebab_from_studly, should_skip_dir,
    string_literal_at_cursor,
};
use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser, Point};
use walkdir::WalkDir;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextRange {
    pub start_line: u32,
    pub start_character: u32,
    pub end_line: u32,
    pub end_character: u32,
}

impl TextRange {
    pub fn from_node(node: Node) -> Self {
        let start = node.start_position();
        let end = node.end_position();
        Self {
            start_line: start.row as u32,
            start_character: start.column as u32,
            end_line: end.row as u32,
            end_character: end.column as u32,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Yii3Route {
    pub name: String,
    pub pattern: String,
    pub methods: Vec<String>,
    pub action: Option<String>,
    pub file_path: PathBuf,
    pub range: TextRange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteCallCursor {
    pub route_name: String,
    pub prefix: String,
    pub arg_content_range: TextRange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Yii3DiBinding {
    pub interface_short: String,
    pub interface_fqn: String,
    pub target_summary: String,
    pub config_file: PathBuf,
    pub range: TextRange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Yii3ViewCursor {
    pub view_name: String,
    pub prefix: String,
    pub is_dir_relative: bool,
    pub content_range: TextRange,
}

fn parse_php(source: &str) -> Result<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
        .context("failed to load tree-sitter-php grammar")?;
    parser
        .parse(source, None)
        .ok_or_else(|| anyhow!("failed to parse PHP source"))
}

fn unquote_php_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('\'') && trimmed.ends_with('\''))
            || (trimmed.starts_with('"') && trimmed.ends_with('"')))
    {
        Some(trimmed[1..trimmed.len() - 1].to_string())
    } else {
        None
    }
}

fn first_string_arg<'a>(args_node: Node<'a>, source: &str) -> Option<(String, Node<'a>)> {
    let mut cursor = args_node.walk();
    for arg in args_node.named_children(&mut cursor) {
        if arg.kind() == "argument" {
            let mut inner_cursor = arg.walk();
            for child in arg.named_children(&mut inner_cursor) {
                if (child.kind() == "string" || child.kind() == "encapsed_string")
                    && let Some(val) = unquote_php_string(&source[child.byte_range()])
                {
                    return Some((val, child));
                }
            }
        }
    }
    None
}

fn extract_route_chain_info(
    node: Node,
    source: &str,
    methods: &mut Vec<String>,
    pattern: &mut String,
    action: &mut Option<String>,
) {
    match node.kind() {
        "member_call_expression" => {
            if let Some(obj) = node.child_by_field_name("object") {
                extract_route_chain_info(obj, source, methods, pattern, action);
            }
            if let Some(name_node) = node.child_by_field_name("name")
                && let Some(args_node) = node.child_by_field_name("arguments")
            {
                let method_name = &source[name_node.byte_range()];
                if method_name == "action" {
                    let raw_args = source[args_node.byte_range()]
                        .trim()
                        .trim_start_matches('(')
                        .trim_end_matches(')')
                        .trim();
                    if !raw_args.is_empty() {
                        *action = Some(raw_args.to_string());
                    }
                }
            }
        }
        "scoped_call_expression" => {
            let scope_text = node
                .child_by_field_name("scope")
                .map(|n| &source[n.byte_range()])
                .unwrap_or("");
            let name_text = node
                .child_by_field_name("name")
                .map(|n| &source[n.byte_range()])
                .unwrap_or("");

            if (scope_text == "Route" || scope_text.ends_with("\\Route"))
                && let Some(args_node) = node.child_by_field_name("arguments")
            {
                let upper = name_text.to_ascii_uppercase();
                match upper.as_str() {
                    "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS" | "HEAD" => {
                        methods.push(upper);
                        if let Some((pat, _)) = first_string_arg(args_node, source) {
                            *pattern = pat;
                        }
                    }
                    "ANY" => {
                        methods.push("ANY".to_string());
                        if let Some((pat, _)) = first_string_arg(args_node, source) {
                            *pattern = pat;
                        }
                    }
                    "METHODS" => {
                        let mut cursor = args_node.walk();
                        let args: Vec<Node> = args_node
                            .named_children(&mut cursor)
                            .filter(|n| n.kind() == "argument")
                            .collect();
                        if let Some(first_arg) = args.first() {
                            collect_string_literals(*first_arg, source, methods);
                        }
                        if let Some(second_arg) = args.get(1) {
                            let mut str_vals = Vec::new();
                            collect_string_literals(*second_arg, source, &mut str_vals);
                            if let Some(pat) = str_vals.into_iter().next() {
                                *pattern = pat;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn collect_string_literals(node: Node, source: &str, out: &mut Vec<String>) {
    if (node.kind() == "string" || node.kind() == "encapsed_string")
        && let Some(val) = unquote_php_string(&source[node.byte_range()])
    {
        out.push(val);
        return;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_string_literals(child, source, out);
    }
}

fn enclosing_group_prefix(mut node: Node, source: &str) -> String {
    let mut prefixes = Vec::new();
    while let Some(parent) = node.parent() {
        if parent.kind() == "member_call_expression"
            && let Some(name_node) = parent.child_by_field_name("name")
            && &source[name_node.byte_range()] == "routes"
            && let Some(obj_node) = parent.child_by_field_name("object")
            && let Some(prefix) = find_group_create_prefix(obj_node, source)
        {
            prefixes.push(prefix);
        }
        node = parent;
    }
    prefixes.reverse();
    prefixes.join("")
}

fn find_group_create_prefix(node: Node, source: &str) -> Option<String> {
    match node.kind() {
        "scoped_call_expression" => {
            let scope = node
                .child_by_field_name("scope")
                .map(|n| &source[n.byte_range()])
                .unwrap_or("");
            let name = node
                .child_by_field_name("name")
                .map(|n| &source[n.byte_range()])
                .unwrap_or("");
            if (scope == "Group" || scope.ends_with("\\Group"))
                && name == "create"
                && let Some(args) = node.child_by_field_name("arguments")
                && let Some((prefix, _)) = first_string_arg(args, source)
            {
                return Some(prefix);
            }
            None
        }
        "member_call_expression" => node
            .child_by_field_name("object")
            .and_then(|obj| find_group_create_prefix(obj, source)),
        _ => None,
    }
}

fn join_route_paths(prefix: &str, pattern: &str) -> String {
    if prefix.is_empty() {
        return if pattern.is_empty() {
            "/".to_string()
        } else {
            pattern.to_string()
        };
    }
    let clean_prefix = prefix.trim_end_matches('/');
    let clean_pattern = pattern.trim_start_matches('/');
    if clean_pattern.is_empty() {
        clean_prefix.to_string()
    } else {
        format!("{clean_prefix}/{clean_pattern}")
    }
}

pub fn parse_yii3_routes_from_str(source: &str, file_path: &Path) -> Result<Vec<Yii3Route>> {
    let tree = parse_php(source)?;
    let mut routes = Vec::new();
    walk_for_yii3_routes(tree.root_node(), source, file_path, &mut routes);
    Ok(routes)
}

fn walk_for_yii3_routes(node: Node, source: &str, file_path: &Path, routes: &mut Vec<Yii3Route>) {
    if node.kind() == "member_call_expression"
        && let Some(name_node) = node.child_by_field_name("name")
        && &source[name_node.byte_range()] == "name"
        && let Some(args_node) = node.child_by_field_name("arguments")
        && let Some((route_name, string_node)) = first_string_arg(args_node, source)
    {
        let mut methods = Vec::new();
        let mut pattern = String::new();
        let mut action = None;
        extract_route_chain_info(node, source, &mut methods, &mut pattern, &mut action);

        if !methods.is_empty() || !pattern.is_empty() {
            let group_prefix = enclosing_group_prefix(node, source);
            let full_pattern = join_route_paths(&group_prefix, &pattern);
            if methods.is_empty() {
                methods.push("ANY".to_string());
            }
            routes.push(Yii3Route {
                name: route_name,
                pattern: full_pattern,
                methods,
                action,
                file_path: file_path.to_path_buf(),
                range: TextRange::from_node(string_node),
            });
            return;
        }
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        walk_for_yii3_routes(child, source, file_path, routes);
    }
}

pub fn discover_yii3_route_files(project_root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for sub in ["config", "src"] {
        let dir = project_root.join(sub);
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&dir)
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
            if path.is_file()
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
                && name.ends_with(".php")
                && name.contains("routes")
            {
                files.push(path.to_path_buf());
            }
        }
    }
    files.sort();
    files
}

pub fn detect_yii3_url_generator_call(
    source: &str,
    line: u32,
    character: u32,
) -> Option<RouteCallCursor> {
    let tree = parse_php(source).ok()?;
    let point = Point {
        row: line as usize,
        column: character as usize,
    };

    let root = tree.root_node();
    let mut node = root.descendant_for_point_range(point, point)?;

    while node.kind() != "string" && node.kind() != "encapsed_string" {
        node = node.parent()?;
    }
    let string_node = node;

    let arg_node = string_node.parent()?;
    if arg_node.kind() != "argument" {
        return None;
    }
    let args_node = arg_node.parent()?;
    if args_node.kind() != "arguments" {
        return None;
    }

    let mut cursor = args_node.walk();
    let first_arg = args_node
        .named_children(&mut cursor)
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
    if method_name != "generate" && method_name != "generateFromCurrent" {
        return None;
    }

    let raw_str = &source[string_node.byte_range()];
    let route_name = unquote_php_string(raw_str)?;

    let start = string_node.start_position();
    let end = string_node.end_position();
    let content_start_col = (start.column as u32) + 1;
    let content_end_col = (end.column as u32).saturating_sub(1);

    let prefix_len = if line == start.row as u32 && character >= content_start_col {
        (character - content_start_col) as usize
    } else {
        route_name.len()
    };
    let clamped_prefix_len = prefix_len.min(route_name.len());
    let prefix = route_name[..clamped_prefix_len].to_string();

    Some(RouteCallCursor {
        route_name,
        prefix,
        arg_content_range: TextRange {
            start_line: start.row as u32,
            start_character: content_start_col,
            end_line: end.row as u32,
            end_character: content_end_col,
        },
    })
}

pub fn find_all_yii3_url_generator_calls(source: &str) -> Vec<(String, TextRange)> {
    let Ok(tree) = parse_php(source) else {
        return Vec::new();
    };
    let mut calls = Vec::new();
    walk_url_generator_calls(tree.root_node(), source, &mut calls);
    calls
}

fn walk_url_generator_calls(node: Node, source: &str, out: &mut Vec<(String, TextRange)>) {
    if node.kind() == "member_call_expression"
        && let Some(name_node) = node.child_by_field_name("name")
    {
        let method_name = &source[name_node.byte_range()];
        if (method_name == "generate" || method_name == "generateFromCurrent")
            && let Some(args_node) = node.child_by_field_name("arguments")
            && let Some((route_name, str_node)) = first_string_arg(args_node, source)
        {
            out.push((route_name, TextRange::from_node(str_node)));
        }
    }
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        walk_url_generator_calls(child, source, out);
    }
}

// ── Yii3 ViewRenderer (`$this->viewRenderer->render(...)`, `withViewPath`) ───

pub fn extract_with_view_path(source: &str) -> Option<String> {
    let tree = parse_php(source).ok()?;
    find_with_view_path_in_node(tree.root_node(), source)
}

fn find_with_view_path_in_node(node: Node, source: &str) -> Option<String> {
    if node.kind() == "member_call_expression"
        && let Some(name_node) = node.child_by_field_name("name")
        && &source[name_node.byte_range()] == "withViewPath"
        && let Some(args_node) = node.child_by_field_name("arguments")
        && let Some((val, _)) = first_string_arg(args_node, source)
    {
        return Some(val);
    }
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        if let Some(found) = find_with_view_path_in_node(child, source) {
            return Some(found);
        }
    }
    None
}

pub fn detect_yii3_view_render_at_cursor(
    source: &str,
    line: u32,
    character: u32,
) -> Option<Yii3ViewCursor> {
    let tree = parse_php(source).ok()?;
    let point = Point {
        row: line as usize,
        column: character as usize,
    };
    let mut node = tree.root_node().descendant_for_point_range(point, point)?;
    while node.kind() != "string" && node.kind() != "encapsed_string" {
        node = node.parent()?;
    }

    // Walk up through optional binary concatenation (`__DIR__ . '/template'`) to `argument`
    let mut cur = node;
    let mut is_dir_relative = false;
    while let Some(parent) = cur.parent() {
        if parent.kind() == "binary_expression" {
            let expr_text = &source[parent.byte_range()];
            if expr_text.contains("__DIR__") {
                is_dir_relative = true;
            }
            cur = parent;
        } else {
            break;
        }
    }

    let arg_node = cur.parent()?;
    if arg_node.kind() != "argument" {
        return None;
    }
    let args_node = arg_node.parent()?;
    if args_node.kind() != "arguments" {
        return None;
    }
    let call_node = args_node.parent()?;
    if call_node.kind() != "member_call_expression" {
        return None;
    }

    let method_name = call_node
        .child_by_field_name("name")
        .map(|n| &source[n.byte_range()])?;
    if !matches!(
        method_name,
        "render" | "renderAsString" | "renderPartial" | "withViewPath"
    ) {
        return None;
    }

    let str_info = string_literal_at_cursor(source, line, character)?;
    let clean_name = str_info.value.trim_start_matches('/').to_string();
    let clean_prefix = str_info.prefix.trim_start_matches('/').to_string();

    Some(Yii3ViewCursor {
        view_name: clean_name,
        prefix: clean_prefix,
        is_dir_relative,
        content_range: str_info.content_range,
    })
}

pub fn resolve_yii3_view_candidates(
    view_name: &str,
    is_dir_relative: bool,
    with_view_path: Option<&str>,
    caller_file: &Path,
    project_root: &Path,
    aliases: &BTreeMap<String, YiiAliasEntry>,
) -> Vec<PathBuf> {
    let trimmed = view_name.trim().trim_start_matches('/');
    if trimmed.is_empty() {
        return Vec::new();
    }
    let rel_file = if trimmed.ends_with(".php") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.php")
    };

    let mut candidates = Vec::new();

    if is_dir_relative && let Some(dir) = caller_file.parent() {
        candidates.push(dir.join(&rel_file));
    }

    if let Some(vp) = with_view_path {
        let base = if vp.starts_with('@') {
            expand_alias_string(vp, aliases).unwrap_or_else(|| project_root.join(vp))
        } else {
            project_root.join(vp.trim_start_matches('/'))
        };
        candidates.push(base.join(&rel_file));
    }

    if let Some(dir) = caller_file.parent() {
        candidates.push(dir.join(&rel_file));
    }

    if let Some(file_name) = caller_file.file_name().and_then(|n| n.to_str())
        && let Some(stem) = file_name.strip_suffix("Controller.php")
    {
        let ctrl_id = kebab_from_studly(stem);
        candidates.push(
            project_root
                .join("resources/views")
                .join(&ctrl_id)
                .join(&rel_file),
        );
        candidates.push(project_root.join("views").join(&ctrl_id).join(&rel_file));
    }

    candidates.push(project_root.join("resources/views").join(&rel_file));
    candidates.push(project_root.join("views").join(&rel_file));

    let mut unique = Vec::new();
    for c in candidates {
        if !unique.contains(&c) {
            unique.push(c);
        }
    }
    unique
}

pub fn list_yii3_views(
    caller_file: &Path,
    project_root: &Path,
    with_view_path: Option<&str>,
    aliases: &BTreeMap<String, YiiAliasEntry>,
) -> Vec<(String, PathBuf)> {
    let mut dirs = Vec::new();
    if let Some(vp) = with_view_path {
        let base = if vp.starts_with('@') {
            expand_alias_string(vp, aliases).unwrap_or_else(|| project_root.join(vp))
        } else {
            project_root.join(vp.trim_start_matches('/'))
        };
        dirs.push(base);
    }
    if let Some(dir) = caller_file.parent() {
        dirs.push(dir.to_path_buf());
    }
    if let Some(file_name) = caller_file.file_name().and_then(|n| n.to_str())
        && let Some(stem) = file_name.strip_suffix("Controller.php")
    {
        let ctrl_id = kebab_from_studly(stem);
        dirs.push(project_root.join("resources/views").join(&ctrl_id));
        dirs.push(project_root.join("views").join(&ctrl_id));
    }
    dirs.push(project_root.join("resources/views"));
    dirs.push(project_root.join("views"));

    let mut results = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&dir)
            .max_depth(2)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let path = entry.path();
            if path.is_file()
                && path.extension().and_then(|e| e.to_str()) == Some("php")
                && let Some(fname) = path.file_name().and_then(|n| n.to_str())
                && !fname.chars().next().is_some_and(|c| c.is_ascii_uppercase())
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

// ── Yii3 DI Container Bindings (`config/**/di/*.php`, `src/**/Config/di.php`) ─

pub fn index_yii3_di_bindings(project_root: &Path) -> Vec<Yii3DiBinding> {
    let mut bindings = Vec::new();
    for sub in ["config", "src"] {
        let dir = project_root.join(sub);
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&dir)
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
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("php") {
                continue;
            }
            let path_str = path.to_string_lossy().replace('\\', "/");
            let is_di_file = path_str.contains("/di/")
                || path_str.ends_with("/di.php")
                || path_str.ends_with("/di-web.php")
                || path_str.ends_with("/di-console.php");
            if !is_di_file {
                continue;
            }

            if let Ok(source) = fs::read_to_string(path)
                && let Ok(tree) = parse_php(&source)
            {
                let imports = collect_use_imports(tree.root_node(), &source);
                extract_di_bindings_from_ast(
                    tree.root_node(),
                    &source,
                    path,
                    &imports,
                    &mut bindings,
                );
            }
        }
    }
    bindings
}

fn collect_use_imports(root: Node, source: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut c = root.walk();
    for child in root.named_children(&mut c) {
        if child.kind() == "namespace_use_declaration" {
            let text = source[child.byte_range()]
                .trim()
                .trim_start_matches("use ")
                .trim_end_matches(';')
                .trim();
            for clause in text.split(',') {
                let clause = clause.trim();
                if let Some((fqn, alias)) = clause.split_once(" as ") {
                    map.insert(alias.trim().to_string(), fqn.trim().to_string());
                } else {
                    let short = clause.rsplit('\\').next().unwrap_or(clause).trim();
                    if !short.is_empty() {
                        map.insert(short.to_string(), clause.to_string());
                    }
                }
            }
        }
    }
    map
}

fn extract_di_bindings_from_ast(
    node: Node,
    source: &str,
    file_path: &Path,
    imports: &HashMap<String, String>,
    out: &mut Vec<Yii3DiBinding>,
) {
    if node.kind() == "array_element_initializer" {
        let mut c = node.walk();
        let children: Vec<Node> = node.named_children(&mut c).collect();
        if children.len() == 2 {
            let key_node = children[0];
            let val_node = children[1];
            let key_raw = source[key_node.byte_range()].trim();

            if let Some(class_ref) = key_raw.strip_suffix("::class") {
                let short = class_ref.rsplit('\\').next().unwrap_or(class_ref).trim();
                let fqn = imports
                    .get(short)
                    .cloned()
                    .unwrap_or_else(|| class_ref.trim_start_matches('\\').to_string());
                let val_raw = source[val_node.byte_range()].trim();
                let first_line = val_raw.lines().next().unwrap_or(val_raw).trim();
                out.push(Yii3DiBinding {
                    interface_short: short.to_string(),
                    interface_fqn: fqn,
                    target_summary: first_line.to_string(),
                    config_file: file_path.to_path_buf(),
                    range: TextRange::from_node(key_node),
                });
            }
        }
    }
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        extract_di_bindings_from_ast(child, source, file_path, imports, out);
    }
}

pub fn detect_identifier_at_cursor(source: &str, line: u32, character: u32) -> Option<String> {
    let line_str = source.lines().nth(line as usize)?;
    let bytes = line_str.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let idx = (character as usize).min(bytes.len().saturating_sub(1));
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';

    let mut pos = idx;
    if !is_ident(bytes[pos]) {
        if pos > 0 && is_ident(bytes[pos - 1]) {
            pos -= 1;
        } else {
            return None;
        }
    }

    let mut start = pos;
    while start > 0 && is_ident(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = pos;
    while end < bytes.len() && is_ident(bytes[end]) {
        end += 1;
    }

    let token = &line_str[start..end];
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_yii3_routes_and_groups() {
        let php = r#"<?php

declare(strict_types=1);

use App\Controller\BlogController;
use App\Controller\SiteController;
use Yiisoft\Router\Group;
use Yiisoft\Router\Route;

return [
    Route::get('/')
        ->action([SiteController::class, 'index'])
        ->name('site/index'),

    Group::create('/blog')
        ->routes(
            Route::get('')
                ->action([BlogController::class, 'index'])
                ->name('blog/index'),
            Route::methods(['GET', 'POST'], '/edit/{id}')
                ->action([BlogController::class, 'edit'])
                ->name('blog/edit'),
        ),
];
"#;

        let routes = parse_yii3_routes_from_str(php, Path::new("config/routes.php")).unwrap();
        assert_eq!(routes.len(), 3);

        assert_eq!(routes[0].name, "site/index");
        assert_eq!(routes[0].pattern, "/");
        assert_eq!(routes[0].methods, vec!["GET"]);
        assert_eq!(
            routes[0].action.as_deref(),
            Some("[SiteController::class, 'index']")
        );
        assert_eq!(routes[0].range.start_line, 12);

        assert_eq!(routes[1].name, "blog/index");
        assert_eq!(routes[1].pattern, "/blog");
        assert_eq!(routes[1].methods, vec!["GET"]);

        assert_eq!(routes[2].name, "blog/edit");
        assert_eq!(routes[2].pattern, "/blog/edit/{id}");
        assert_eq!(routes[2].methods, vec!["GET", "POST"]);
    }

    #[test]
    fn test_detect_url_generator_call_at_cursor() {
        let php = r#"<?php
final class PostController
{
    public function show(UrlGeneratorInterface $urlGenerator): string
    {
        return $urlGenerator->generate('blog/index', ['page' => 1]);
    }
}
"#;
        // Line 5 (0-based): `        return $urlGenerator->generate('blog/index', ['page' => 1]);`
        // `'blog/index'` starts at column 39; cursor at column 45 is right after `blog/`
        let hit = detect_yii3_url_generator_call(php, 5, 45).expect("should detect generate call");
        assert_eq!(hit.route_name, "blog/index");
        assert_eq!(hit.prefix, "blog/");
        assert_eq!(hit.arg_content_range.start_line, 5);
        assert_eq!(hit.arg_content_range.start_character, 40);
        assert_eq!(hit.arg_content_range.end_character, 50);

        // Cursor on second argument should NOT trigger route completion
        assert!(detect_yii3_url_generator_call(php, 5, 56).is_none());
    }
}
