use crate::framework::yii3::TextRange;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser, Point};
use walkdir::WalkDir;

const SKIP_DIRS: &[&str] = &[
    "vendor",
    "node_modules",
    ".git",
    "runtime",
    "var",
    "storage",
    ".zed",
];

pub fn should_skip_dir(name: &str) -> bool {
    SKIP_DIRS.contains(&name)
}

pub fn parse_php_tree(source: &str) -> Option<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
        .ok()?;
    parser.parse(source, None)
}

pub fn unquote_string(raw: &str) -> Option<String> {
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

pub fn studly_case(word: &str) -> String {
    word.split(['-', '_'])
        .filter(|p| !p.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

pub fn kebab_from_studly(word: &str) -> String {
    let mut out = String::new();
    for (i, ch) in word.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn clean_table_name(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("{{%")
        .trim_start_matches("{{")
        .trim_end_matches("}}")
        .to_string()
}

// ── 1. Yii Alias Resolution (Yii2 & Yii3) ────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct YiiAliasEntry {
    pub alias: String,
    pub resolved_path: PathBuf,
    pub config_file: Option<PathBuf>,
    pub range: Option<TextRange>,
}

pub fn collect_yii_aliases(project_root: &Path) -> BTreeMap<String, YiiAliasEntry> {
    let mut map = BTreeMap::new();

    // Default aliases across Yii2 basic/advanced and Yii3
    let defaults = [
        ("@app", project_root.to_path_buf()),
        ("@root", project_root.to_path_buf()),
        ("@src", project_root.join("src")),
        (
            "@webroot",
            if project_root.join("web").is_dir() {
                project_root.join("web")
            } else {
                project_root.join("public")
            },
        ),
        (
            "@web",
            if project_root.join("web").is_dir() {
                project_root.join("web")
            } else {
                project_root.join("public")
            },
        ),
        ("@public", project_root.join("public")),
        ("@runtime", project_root.join("runtime")),
        ("@vendor", project_root.join("vendor")),
        ("@common", project_root.join("common")),
        ("@frontend", project_root.join("frontend")),
        ("@backend", project_root.join("backend")),
        ("@console", project_root.join("console")),
        ("@resources", project_root.join("resources")),
        (
            "@views",
            if project_root.join("resources/views").is_dir() {
                project_root.join("resources/views")
            } else {
                project_root.join("views")
            },
        ),
    ];

    for (alias, path) in defaults {
        map.insert(
            alias.to_string(),
            YiiAliasEntry {
                alias: alias.to_string(),
                resolved_path: path,
                config_file: None,
                range: None,
            },
        );
    }

    // Parse config files (`config/**/aliases.php`, `config/web.php`, `config/console.php`, `config/main.php`, `common/config/*.php`)
    let mut raw_configured: Vec<(String, String, PathBuf, TextRange)> = Vec::new();
    for config_dir_rel in ["config", "common/config"] {
        let dir = project_root.join(config_dir_rel);
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&dir).follow_links(false).into_iter().flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("php") {
                continue;
            }
            if let Ok(source) = fs::read_to_string(path)
                && source.contains('@')
                && let Some(tree) = parse_php_tree(&source)
            {
                extract_alias_pairs_from_ast(tree.root_node(), &source, path, &mut raw_configured);
            }
        }
    }

    // Resolve configured aliases (supporting chained aliases like `'@src' => '@root/src'`)
    for (alias, value, cfg_path, range) in raw_configured {
        let resolved = if value == "__DIRNAME_ROOT__" {
            project_root.to_path_buf()
        } else if value.starts_with('@') {
            expand_alias_string(&value, &map).unwrap_or_else(|| project_root.join(&value))
        } else {
            project_root.join(value.trim_start_matches('/'))
        };
        map.insert(
            alias.clone(),
            YiiAliasEntry {
                alias,
                resolved_path: resolved,
                config_file: Some(cfg_path),
                range: Some(range),
            },
        );
    }

    map
}

fn extract_alias_pairs_from_ast(
    node: Node,
    source: &str,
    file_path: &Path,
    out: &mut Vec<(String, String, PathBuf, TextRange)>,
) {
    if node.kind() == "array_element_initializer" {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        if children.len() == 2 {
            let key_node = children[0];
            let val_node = children[1];
            if (key_node.kind() == "string" || key_node.kind() == "encapsed_string")
                && let Some(key_str) = unquote_string(&source[key_node.byte_range()])
                && key_str.starts_with('@')
            {
                let val_raw = &source[val_node.byte_range()];
                if let Some(val_str) = unquote_string(val_raw) {
                    out.push((
                        key_str,
                        val_str,
                        file_path.to_path_buf(),
                        TextRange::from_node(key_node),
                    ));
                } else if val_raw.contains("dirname") {
                    out.push((
                        key_str,
                        "__DIRNAME_ROOT__".to_string(),
                        file_path.to_path_buf(),
                        TextRange::from_node(key_node),
                    ));
                }
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        extract_alias_pairs_from_ast(child, source, file_path, out);
    }
}

pub fn expand_alias_string(
    input: &str,
    aliases: &BTreeMap<String, YiiAliasEntry>,
) -> Option<PathBuf> {
    if !input.starts_with('@') {
        return None;
    }
    let (prefix, rest) = match input.find('/') {
        Some(idx) => (&input[..idx], Some(&input[idx + 1..])),
        None => (input, None),
    };
    let entry = aliases.get(prefix)?;
    let candidate = match rest {
        Some(r) if !r.is_empty() => entry.resolved_path.join(r),
        _ => entry.resolved_path.clone(),
    };
    if candidate.exists() {
        return Some(candidate);
    }
    if candidate.extension().is_none() {
        let with_php = candidate.with_extension("php");
        if with_php.exists() {
            return Some(with_php);
        }
    }
    Some(candidate)
}

#[derive(Debug, Clone)]
pub struct StringLiteralAtCursor {
    pub value: String,
    pub prefix: String,
    pub content_range: TextRange,
    pub full_node_range: TextRange,
}

pub fn string_literal_at_cursor(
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
    let raw = &source[node.byte_range()];
    let value = unquote_string(raw)?;
    let start = node.start_position();
    let end = node.end_position();
    let content_start_col = (start.column as u32) + 1;
    let content_end_col = (end.column as u32).saturating_sub(1);

    let prefix_len = if line == start.row as u32 && character >= content_start_col {
        ((character - content_start_col) as usize).min(value.len())
    } else {
        value.len()
    };

    Some(StringLiteralAtCursor {
        prefix: value[..prefix_len].to_string(),
        value,
        content_range: TextRange {
            start_line: start.row as u32,
            start_character: content_start_col,
            end_line: end.row as u32,
            end_character: content_end_col,
        },
        full_node_range: TextRange::from_node(node),
    })
}

// ── 2. Translations (Yii2 `Yii::t` & Yii3 `$translator->translate`) ──────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationEntry {
    pub category: String,
    pub key: String,
    pub value: String,
    pub language: String,
    pub file_path: PathBuf,
    pub range: TextRange,
}

pub fn index_yii_translations(project_root: &Path) -> Vec<TranslationEntry> {
    let mut entries = Vec::new();
    let candidate_roots = [
        "messages",
        "resources/messages",
        "common/messages",
        "frontend/messages",
        "backend/messages",
    ];

    for rel_root in candidate_roots {
        let root_dir = project_root.join(rel_root);
        if !root_dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&root_dir)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("php") {
                continue;
            }
            let Ok(rel) = path.strip_prefix(&root_dir) else {
                continue;
            };
            let components: Vec<String> = rel
                .iter()
                .filter_map(|c| c.to_str().map(ToOwned::to_owned))
                .collect();
            if components.len() < 2 {
                continue;
            }
            let lang = components[0].clone();
            let cat_rel = components[1..].join("/");
            let category = cat_rel.trim_end_matches(".php").to_string();

            if let Ok(source) = fs::read_to_string(path)
                && let Some(tree) = parse_php_tree(&source)
            {
                extract_translation_pairs(
                    tree.root_node(),
                    &source,
                    &category,
                    &lang,
                    path,
                    &mut entries,
                );
            }
        }
    }

    entries
}

fn extract_translation_pairs(
    node: Node,
    source: &str,
    category: &str,
    lang: &str,
    file_path: &Path,
    out: &mut Vec<TranslationEntry>,
) {
    if node.kind() == "array_element_initializer" {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        if children.len() == 2 {
            let key_node = children[0];
            let val_node = children[1];
            if let Some(key_str) = unquote_string(&source[key_node.byte_range()]) {
                let val_str = unquote_string(&source[val_node.byte_range()]).unwrap_or_default();
                out.push(TranslationEntry {
                    category: category.to_string(),
                    key: key_str,
                    value: val_str,
                    language: lang.to_string(),
                    file_path: file_path.to_path_buf(),
                    range: TextRange::from_node(key_node),
                });
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        extract_translation_pairs(child, source, category, lang, file_path, out);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranslationCursor {
    Yii2Category {
        category: String,
        prefix: String,
        range: TextRange,
    },
    Yii2Message {
        category: String,
        message: String,
        prefix: String,
        range: TextRange,
    },
    Yii3Translate {
        category: Option<String>,
        message: String,
        prefix: String,
        range: TextRange,
    },
}

pub fn detect_translation_call_at_cursor(
    source: &str,
    line: u32,
    character: u32,
) -> Option<TranslationCursor> {
    let tree = parse_php_tree(source)?;
    let point = Point {
        row: line as usize,
        column: character as usize,
    };
    let mut node = tree.root_node().descendant_for_point_range(point, point)?;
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
    let args: Vec<Node> = args_node
        .named_children(&mut cursor)
        .filter(|n| n.kind() == "argument")
        .collect();
    let arg_index = args.iter().position(|n| n.id() == arg_node.id())?;

    let str_info = string_literal_at_cursor(source, line, character)?;
    let call_node = args_node.parent()?;

    // Case 1: Yii::t('category', 'message')
    if call_node.kind() == "scoped_call_expression" {
        let scope = call_node
            .child_by_field_name("scope")
            .map(|n| &source[n.byte_range()])
            .unwrap_or("");
        let name = call_node
            .child_by_field_name("name")
            .map(|n| &source[n.byte_range()])
            .unwrap_or("");
        if (scope == "Yii" || scope.ends_with("\\Yii")) && name == "t" {
            if arg_index == 0 {
                return Some(TranslationCursor::Yii2Category {
                    category: str_info.value,
                    prefix: str_info.prefix,
                    range: str_info.content_range,
                });
            } else if arg_index == 1 {
                let first_arg = args.first()?;
                let mut c = first_arg.walk();
                let cat_node = first_arg
                    .named_children(&mut c)
                    .find(|n| n.kind() == "string" || n.kind() == "encapsed_string")?;
                let category = unquote_string(&source[cat_node.byte_range()])?;
                return Some(TranslationCursor::Yii2Message {
                    category,
                    message: str_info.value,
                    prefix: str_info.prefix,
                    range: str_info.content_range,
                });
            }
        }
    }

    // Case 2: Yii3 `$translator->translate('id', ..., category: 'cat')`
    if call_node.kind() == "member_call_expression" {
        let method_name = call_node
            .child_by_field_name("name")
            .map(|n| &source[n.byte_range()])
            .unwrap_or("");
        if method_name == "translate" && arg_index == 0 {
            let mut category = None;
            // Look for `category: 'x'` named argument or 3rd positional string argument
            for (idx, a) in args.iter().enumerate().skip(1) {
                let raw_arg = &source[a.byte_range()];
                if raw_arg.trim_start().starts_with("category:") || idx == 2 {
                    let mut c = a.walk();
                    if let Some(snode) = a
                        .named_children(&mut c)
                        .find(|n| n.kind() == "string" || n.kind() == "encapsed_string")
                        && let Some(cat) = unquote_string(&source[snode.byte_range()])
                    {
                        category = Some(cat);
                        break;
                    }
                }
            }
            return Some(TranslationCursor::Yii3Translate {
                category,
                message: str_info.value,
                prefix: str_info.prefix,
                range: str_info.content_range,
            });
        }
    }

    None
}

pub fn find_all_yii_t_calls(source: &str) -> Vec<(String, String, TextRange)> {
    let Some(tree) = parse_php_tree(source) else {
        return Vec::new();
    };
    let mut calls = Vec::new();
    walk_yii_t_calls(tree.root_node(), source, &mut calls);
    calls
}

fn walk_yii_t_calls(node: Node, source: &str, out: &mut Vec<(String, String, TextRange)>) {
    if node.kind() == "scoped_call_expression" {
        let scope = node
            .child_by_field_name("scope")
            .map(|n| &source[n.byte_range()])
            .unwrap_or("");
        let name = node
            .child_by_field_name("name")
            .map(|n| &source[n.byte_range()])
            .unwrap_or("");
        if (scope == "Yii" || scope.ends_with("\\Yii"))
            && name == "t"
            && let Some(args_node) = node.child_by_field_name("arguments")
        {
            let mut cursor = args_node.walk();
            let args: Vec<Node> = args_node
                .named_children(&mut cursor)
                .filter(|n| n.kind() == "argument")
                .collect();
            if args.len() >= 2 {
                let extract_str = |arg: Node| -> Option<(String, TextRange)> {
                    let mut c = arg.walk();
                    let s = arg
                        .named_children(&mut c)
                        .find(|n| n.kind() == "string" || n.kind() == "encapsed_string")?;
                    Some((
                        unquote_string(&source[s.byte_range()])?,
                        TextRange::from_node(s),
                    ))
                };
                if let (Some((cat, _)), Some((msg, msg_range))) =
                    (extract_str(args[0]), extract_str(args[1]))
                {
                    out.push((cat, msg, msg_range));
                }
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        walk_yii_t_calls(child, source, out);
    }
}

// ── 3. Migrations & ActiveRecord Columns/Relations (Yii2 & Yii3) ─────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnInfo {
    pub name: String,
    pub col_type: String,
    pub nullable: bool,
    pub source_file: PathBuf,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationInfo {
    pub name: String,
    pub kind: String,
    pub target_class: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRecordModelInfo {
    pub class_name: String,
    pub fqn: String,
    pub table_name: String,
    pub file_path: PathBuf,
    pub columns: Vec<ColumnInfo>,
    pub relations: Vec<RelationInfo>,
}

pub fn index_migration_tables(project_root: &Path) -> HashMap<String, Vec<ColumnInfo>> {
    let mut tables: HashMap<String, Vec<ColumnInfo>> = HashMap::new();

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
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("php") {
            continue;
        }
        let path_str = path.to_string_lossy();
        if !path_str.contains("Migration") && !path_str.contains("migrations") {
            continue;
        }
        let Ok(source) = fs::read_to_string(path) else {
            continue;
        };
        if !source.contains("createTable") {
            continue;
        }
        let Some(tree) = parse_php_tree(&source) else {
            continue;
        };
        extract_create_table_calls(tree.root_node(), &source, path, &mut tables);
    }

    tables
}

fn extract_create_table_calls(
    node: Node,
    source: &str,
    file_path: &Path,
    tables: &mut HashMap<String, Vec<ColumnInfo>>,
) {
    if node.kind() == "member_call_expression"
        && let Some(name_node) = node.child_by_field_name("name")
        && &source[name_node.byte_range()] == "createTable"
        && let Some(args_node) = node.child_by_field_name("arguments")
    {
        let mut cursor = args_node.walk();
        let args: Vec<Node> = args_node
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "argument")
            .collect();
        if args.len() >= 2 {
            let mut c0 = args[0].walk();
            let tbl_node = args[0]
                .named_children(&mut c0)
                .find(|n| n.kind() == "string" || n.kind() == "encapsed_string");
            let mut c1 = args[1].walk();
            let arr_node = args[1]
                .named_children(&mut c1)
                .find(|n| n.kind() == "array_creation_expression");

            if let (Some(tnode), Some(anode)) = (tbl_node, arr_node)
                && let Some(raw_tbl) = unquote_string(&source[tnode.byte_range()])
            {
                let table_name = clean_table_name(&raw_tbl);
                let cols = tables.entry(table_name).or_default();
                let mut ac = anode.walk();
                for elem in anode.named_children(&mut ac) {
                    if elem.kind() == "array_element_initializer" {
                        let mut ec = elem.walk();
                        let pair: Vec<Node> = elem.named_children(&mut ec).collect();
                        if pair.len() == 2
                            && let Some(col_name) = unquote_string(&source[pair[0].byte_range()])
                        {
                            let def_text = source[pair[1].byte_range()].trim();
                            let col_type = summarize_column_builder_type(def_text);
                            let nullable =
                                !def_text.contains("notNull") && !def_text.contains("primaryKey");
                            if !cols.iter().any(|c| c.name == col_name) {
                                cols.push(ColumnInfo {
                                    name: col_name,
                                    col_type,
                                    nullable,
                                    source_file: file_path.to_path_buf(),
                                    line: pair[0].start_position().row as u32,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        extract_create_table_calls(child, source, file_path, tables);
    }
}

fn summarize_column_builder_type(expr: &str) -> String {
    for known in [
        "primaryKey",
        "bigPrimaryKey",
        "string",
        "text",
        "integer",
        "bigInteger",
        "smallInteger",
        "tinyInteger",
        "boolean",
        "decimal",
        "float",
        "double",
        "datetime",
        "dateTime",
        "timestamp",
        "date",
        "time",
        "json",
        "binary",
        "money",
    ] {
        if let Some(pos) = expr.find(known) {
            let after = &expr[pos..];
            if let Some(close) = after.find(')') {
                return after[..=close].to_string();
            }
            return known.to_string();
        }
    }
    expr.to_string()
}

pub fn index_active_record_models(
    project_root: &Path,
    migration_tables: &HashMap<String, Vec<ColumnInfo>>,
) -> HashMap<String, ActiveRecordModelInfo> {
    let mut models = HashMap::new();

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
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("php") {
            continue;
        }
        let Ok(source) = fs::read_to_string(path) else {
            continue;
        };
        if !source.contains("ActiveRecord") {
            continue;
        }
        if let Some(model) = parse_active_record_model(&source, path, migration_tables) {
            models.insert(model.class_name.clone(), model);
        }
    }

    models
}

pub fn parse_active_record_model(
    source: &str,
    file_path: &Path,
    migration_tables: &HashMap<String, Vec<ColumnInfo>>,
) -> Option<ActiveRecordModelInfo> {
    let tree = parse_php_tree(source)?;
    let root = tree.root_node();

    let mut namespace = String::new();
    let mut class_node_opt = None;

    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        if child.kind() == "namespace_definition"
            && let Some(name_node) = child.child_by_field_name("name")
        {
            namespace = source[name_node.byte_range()].trim().to_string();
        } else if child.kind() == "class_declaration" {
            class_node_opt = Some(child);
        }
    }

    let class_node = class_node_opt?;
    let base_clause = class_node
        .children(&mut class_node.walk())
        .find(|c| c.kind() == "base_clause")?;
    if !source[base_clause.byte_range()].contains("ActiveRecord") {
        return None;
    }

    let class_name = class_node
        .child_by_field_name("name")
        .map(|n| source[n.byte_range()].trim().to_string())?;
    let fqn = if namespace.is_empty() {
        class_name.clone()
    } else {
        format!("{namespace}\\{class_name}")
    };

    // Default table name from class name (`Product` -> `product` / `products`), overridden by `tableName()`
    let mut table_name = kebab_from_studly(&class_name).replace('-', "_");
    let mut columns: Vec<ColumnInfo> = Vec::new();
    let mut relations: Vec<RelationInfo> = Vec::new();

    // Parse `@property` docblocks above class
    for (idx, line) in source.lines().enumerate() {
        let trimmed = line.trim().trim_start_matches('*').trim();
        if let Some(rest) = trimmed
            .strip_prefix("@property-read ")
            .or_else(|| trimmed.strip_prefix("@property "))
        {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() >= 2
                && let Some(prop) = parts[1].strip_prefix('$')
            {
                let ptype = parts[0].to_string();
                let nullable = ptype.starts_with('?') || ptype.contains("null");
                columns.push(ColumnInfo {
                    name: prop.to_string(),
                    col_type: ptype,
                    nullable,
                    source_file: file_path.to_path_buf(),
                    line: idx as u32,
                });
            }
        }
    }

    if let Some(body) = class_node.child_by_field_name("body") {
        let mut bc = body.walk();
        for member in body.named_children(&mut bc) {
            if member.kind() == "property_declaration" {
                let prop_type = member
                    .child_by_field_name("type")
                    .map(|n| source[n.byte_range()].trim().to_string())
                    .unwrap_or_else(|| "mixed".to_string());
                let nullable = prop_type.starts_with('?') || prop_type.contains("null");
                let mut pc = member.walk();
                for elem in member.named_children(&mut pc) {
                    if elem.kind() == "property_element"
                        && let Some(var_node) = elem.child_by_field_name("name")
                    {
                        let prop_name = source[var_node.byte_range()]
                            .trim()
                            .trim_start_matches('$')
                            .to_string();
                        if !columns.iter().any(|c| c.name == prop_name) {
                            columns.push(ColumnInfo {
                                name: prop_name,
                                col_type: prop_type.clone(),
                                nullable,
                                source_file: file_path.to_path_buf(),
                                line: member.start_position().row as u32,
                            });
                        }
                    }
                }
            } else if member.kind() == "method_declaration" {
                let mname = member
                    .child_by_field_name("name")
                    .map(|n| source[n.byte_range()].trim())
                    .unwrap_or("");
                let mtext = &source[member.byte_range()];

                if mname == "tableName" {
                    if let Some(tbl) = extract_returned_string_literal(member, source) {
                        table_name = clean_table_name(&tbl);
                    }
                } else if mname.starts_with("get")
                    && mname.len() > 3
                    && (mtext.contains("hasOne") || mtext.contains("hasMany"))
                {
                    // Yii2 relation getter: `getCategory()` -> `category`
                    let raw_rel = &mname[3..];
                    let mut chars = raw_rel.chars();
                    if let Some(first) = chars.next() {
                        let rel_name = first.to_ascii_lowercase().to_string() + chars.as_str();
                        let kind = if mtext.contains("hasOne") {
                            "hasOne"
                        } else {
                            "hasMany"
                        };
                        let target = extract_class_const_target(mtext).unwrap_or_default();
                        relations.push(RelationInfo {
                            name: rel_name,
                            kind: kind.to_string(),
                            target_class: target,
                            line: member.start_position().row as u32,
                        });
                    }
                } else if mname == "relationQuery" {
                    // Yii3 relationQuery(string $name): match ($name) { 'category' => $this->hasOne(Category::class, ...) }
                    extract_yii3_match_relations(member, source, &mut relations);
                }
            }
        }
    }

    // Merge columns from migrations (migration columns take precedence for SQL type and source file)
    let mut final_columns = Vec::new();
    let migration_cols = migration_tables.get(&table_name).or_else(|| {
        let plural = format!("{table_name}s");
        migration_tables.get(&plural)
    });

    if let Some(mcols) = migration_cols {
        for mc in mcols {
            final_columns.push(mc.clone());
        }
    }
    for col in columns {
        if !final_columns.iter().any(|c| c.name == col.name) {
            final_columns.push(col);
        }
    }

    Some(ActiveRecordModelInfo {
        class_name,
        fqn,
        table_name,
        file_path: file_path.to_path_buf(),
        columns: final_columns,
        relations,
    })
}

fn extract_returned_string_literal(method_node: Node, source: &str) -> Option<String> {
    if method_node.kind() == "return_statement" {
        let mut c = method_node.walk();
        for child in method_node.named_children(&mut c) {
            if (child.kind() == "string" || child.kind() == "encapsed_string")
                && let Some(val) = unquote_string(&source[child.byte_range()])
            {
                return Some(val);
            }
        }
    }
    let mut c = method_node.walk();
    for child in method_node.named_children(&mut c) {
        if let Some(found) = extract_returned_string_literal(child, source) {
            return Some(found);
        }
    }
    None
}

fn extract_class_const_target(text: &str) -> Option<String> {
    let idx = text.find("::class")?;
    let before = &text[..idx];
    let token: String = before
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '\\')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if token.is_empty() {
        None
    } else {
        Some(token.rsplit('\\').next().unwrap_or(&token).to_string())
    }
}

fn extract_yii3_match_relations(node: Node, source: &str, out: &mut Vec<RelationInfo>) {
    if node.kind() == "match_conditional_expression" {
        let text = &source[node.byte_range()];
        if text.contains("hasOne") || text.contains("hasMany") {
            let mut c = node.walk();
            let mut rel_name = None;
            for child in node.named_children(&mut c) {
                if child.kind() == "match_condition_list" {
                    let mut cc = child.walk();
                    if let Some(snode) = child
                        .named_children(&mut cc)
                        .find(|n| n.kind() == "string" || n.kind() == "encapsed_string")
                    {
                        rel_name = unquote_string(&source[snode.byte_range()]);
                    }
                }
            }
            if let Some(name) = rel_name {
                let kind = if text.contains("hasOne") {
                    "hasOne"
                } else {
                    "hasMany"
                };
                let target = extract_class_const_target(text).unwrap_or_default();
                out.push(RelationInfo {
                    name,
                    kind: kind.to_string(),
                    target_class: target,
                    line: node.start_position().row as u32,
                });
            }
        }
    }
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        extract_yii3_match_relations(child, source, out);
    }
}

#[derive(Debug, Clone)]
pub struct MemberAccessAtCursor {
    pub receiver_var: String,
    pub property_name: String,
    pub prefix: String,
    pub inferred_class: Option<String>,
}

pub fn detect_member_access_at_cursor(
    source: &str,
    line: u32,
    character: u32,
    known_models: &HashMap<String, ActiveRecordModelInfo>,
) -> Option<MemberAccessAtCursor> {
    let line_str = source.lines().nth(line as usize)?;
    let col = (character as usize).min(line_str.len());
    let before_cursor = &line_str[..col];

    // Look for `$var->prop` or `$var->` at or right before cursor
    let arrow_pos = before_cursor.rfind("->")?;
    let before_arrow = &before_cursor[..arrow_pos];
    let dollar_pos = before_arrow.rfind('$')?;
    let receiver_var = before_arrow[dollar_pos..].trim().to_string();
    if !receiver_var[1..]
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }

    let prefix = before_cursor[(arrow_pos + 2)..].to_string();
    if !prefix
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }

    // Extract full property identifier around cursor after `->`
    let after_arrow = &line_str[(arrow_pos + 2)..];
    let property_name: String = after_arrow
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();

    let inferred_class = infer_variable_model_class(source, &receiver_var, known_models);
    Some(MemberAccessAtCursor {
        receiver_var,
        property_name,
        prefix,
        inferred_class,
    })
}

pub fn infer_variable_model_class(
    source: &str,
    var_name: &str,
    known_models: &HashMap<String, ActiveRecordModelInfo>,
) -> Option<String> {
    if var_name == "$this" {
        for class_name in known_models.keys() {
            let pattern = format!("class {class_name}");
            if source.contains(&pattern) {
                return Some(class_name.clone());
            }
        }
    }

    for class_name in known_models.keys() {
        // 1. Type hint or `@var`: `Product $model` or `@var Product $model`
        let type_hint = format!("{class_name} {var_name}");
        if source.contains(&type_hint) {
            return Some(class_name.clone());
        }
        // 2. Constructor: `$model = new Product`
        let new_pat = format!("new {class_name}");
        for ln in source.lines() {
            if ln.contains(var_name)
                && (ln.contains(&new_pat) || ln.contains(&format!("{class_name}::")))
            {
                return Some(class_name.clone());
            }
        }
    }

    None
}
