use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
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
    let config_dir = project_root.join("config");
    if !config_dir.is_dir() {
        return files;
    }

    for entry in WalkDir::new(&config_dir)
        .follow_links(false)
        .into_iter()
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

    // Ensure this is the first argument of the call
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
