use crate::framework::symfony::{SymfonyConsoleCommand, SymfonyRoute};
use crate::framework::yii_common::{
    ActiveRecordModelInfo, ColumnInfo, RelationInfo, kebab_from_studly, parse_php_tree,
    should_skip_dir, unquote_string,
};
use crate::framework::yii3::TextRange;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::Node;
use walkdir::WalkDir;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigEntry {
    pub key: String,
    pub value: String,
    pub file_path: PathBuf,
    pub line: u32,
}

// ── 1. Static Laravel Routes (`routes/*.php`, `app/Modules/**/Routes/*.php`) ─

pub fn index_laravel_routes(project_root: &Path) -> Vec<SymfonyRoute> {
    let mut routes = Vec::new();
    let mut route_files = Vec::new();

    for std_name in ["web.php", "api.php", "console.php", "channels.php"] {
        let p = project_root.join("routes").join(std_name);
        if p.is_file() {
            route_files.push(p);
        }
    }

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
        if path.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("php")
            && path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|d| d.eq_ignore_ascii_case("routes"))
            && !route_files.contains(&path.to_path_buf())
        {
            route_files.push(path.to_path_buf());
        }
    }

    for rf in route_files {
        if let Ok(source) = fs::read_to_string(&rf) {
            parse_laravel_routes_in_file(&source, &rf, &mut routes);
        }
    }

    routes
}

fn parse_laravel_routes_in_file(source: &str, file_path: &Path, out: &mut Vec<SymfonyRoute>) {
    const VERBS: [&str; 10] = [
        "get",
        "post",
        "put",
        "patch",
        "delete",
        "options",
        "any",
        "match",
        "resource",
        "apiResource",
    ];
    let lines: Vec<&str> = source.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        for verb in VERBS {
            let needle = format!("Route::{verb}(");
            let Some(pos) = line.find(&needle) else {
                continue;
            };
            // The statement runs to the first `;`, which may be a few lines down
            // when `->name()` / `->middleware()` are chained on their own lines.
            let window_end = (idx + 8).min(lines.len());
            let mut statement = lines[idx][(pos + needle.len())..].to_string();
            for extra in &lines[(idx + 1)..window_end] {
                if statement.contains(';') {
                    break;
                }
                statement.push(' ');
                statement.push_str(extra.trim());
            }
            if let Some(end) = statement.find(';') {
                statement.truncate(end);
            }

            let range = TextRange {
                start_line: idx as u32,
                start_character: pos as u32,
                end_line: idx as u32,
                end_character: line.len() as u32,
            };
            let mut args = statement.as_str();
            let mut methods = vec![verb.to_ascii_uppercase()];
            if verb == "match" {
                // Route::match(['get', 'post'], '/uri', ...)
                let Some(close) = args.find(']') else {
                    continue;
                };
                methods = args[..close]
                    .split(',')
                    .filter_map(|m| first_quoted_str(m).map(|(v, _)| v.to_ascii_uppercase()))
                    .collect();
                args = &args[(close + 1)..];
            }
            let Some((uri, consumed)) = first_quoted_str(args) else {
                continue;
            };
            let rest = &args[consumed..];
            let formatted_uri = if uri.starts_with('/') {
                uri.clone()
            } else {
                format!("/{uri}")
            };

            if verb == "resource" || verb == "apiResource" {
                push_resource_routes(
                    &uri,
                    &formatted_uri,
                    rest,
                    verb == "apiResource",
                    file_path,
                    &range,
                    out,
                );
                continue;
            }

            out.push(SymfonyRoute {
                name: extract_chained_name(rest).unwrap_or_default(),
                path: formatted_uri,
                methods,
                controller_action: extract_laravel_action(rest).unwrap_or_default(),
                file_path: file_path.to_path_buf(),
                range,
            });
        }
    }
}

/// Expands `Route::resource('photos', PhotoController::class)` into the
/// conventional actions, honouring `->only([...])` and `->except([...])`.
fn push_resource_routes(
    uri: &str,
    formatted_uri: &str,
    rest: &str,
    api_only: bool,
    file_path: &Path,
    range: &TextRange,
    out: &mut Vec<SymfonyRoute>,
) {
    let controller = controller_class_before_class_keyword(rest).unwrap_or_default();
    let base_name = uri.trim_matches('/').replace('/', ".");
    let param = format!(
        "{{{}}}",
        uri.trim_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("id")
            .trim_end_matches('s')
            .replace('-', "_")
    );
    let listed = |call: &str| -> Option<Vec<String>> {
        let pos = rest.find(call)?;
        let tail = &rest[(pos + call.len())..];
        let end = tail.find(')')?;
        Some(
            tail[..end]
                .split(',')
                .filter_map(|p| first_quoted_str(p).map(|(v, _)| v))
                .collect(),
        )
    };
    let only = listed("->only(");
    let except = listed("->except(");

    let actions: [(&str, &str, String); 7] = [
        ("index", "GET", formatted_uri.to_string()),
        ("create", "GET", format!("{formatted_uri}/create")),
        ("store", "POST", formatted_uri.to_string()),
        ("show", "GET", format!("{formatted_uri}/{param}")),
        ("edit", "GET", format!("{formatted_uri}/{param}/edit")),
        ("update", "PUT", format!("{formatted_uri}/{param}")),
        ("destroy", "DELETE", format!("{formatted_uri}/{param}")),
    ];
    for (action, method, path) in actions {
        if api_only && matches!(action, "create" | "edit") {
            continue;
        }
        if only
            .as_ref()
            .is_some_and(|o| !o.iter().any(|a| a == action))
        {
            continue;
        }
        if except
            .as_ref()
            .is_some_and(|e| e.iter().any(|a| a == action))
        {
            continue;
        }
        out.push(SymfonyRoute {
            name: format!("{base_name}.{action}"),
            path,
            methods: vec![method.to_string()],
            controller_action: if controller.is_empty() {
                action.to_string()
            } else {
                format!("{controller}::{action}")
            },
            file_path: file_path.to_path_buf(),
            range: range.clone(),
        });
    }
}

fn first_quoted_str(s: &str) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        let q = bytes[i];
        if q == b'\'' || q == b'"' {
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if bytes[j] == q {
                    return Some((s[(i + 1)..j].to_string(), j + 1));
                }
                j += 1;
            }
        }
    }
    None
}

fn extract_chained_name(window: &str) -> Option<String> {
    let pos = window.find("->name(")?;
    first_quoted_str(&window[(pos + 7)..]).map(|(s, _)| s)
}

fn controller_class_before_class_keyword(text: &str) -> Option<String> {
    let class_pos = text.find("::class")?;
    let ctrl: String = text[..class_pos]
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '\\')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    Some(ctrl.rsplit('\\').next().unwrap_or(&ctrl).to_string())
}

/// `rest` is the route statement after the URI argument.
fn extract_laravel_action(rest: &str) -> Option<String> {
    // Only the action argument counts, not chained `->name('x')` calls.
    let action_arg = rest.split("->").next().unwrap_or(rest);
    if let Some(class_pos) = action_arg.find("::class") {
        let ctrl = controller_class_before_class_keyword(action_arg)?;
        let after = action_arg[(class_pos + 7)..].trim_start();
        // `[Controller::class, 'method']`; a bare `Controller::class` is invokable.
        if after.starts_with(',')
            && let Some((method, _)) = first_quoted_str(after)
        {
            return Some(format!("{ctrl}::{method}"));
        }
        return Some(format!("{ctrl}::__invoke"));
    }
    // `'Controller@method'`, or `'method'` inside `Route::controller(...)->group()`.
    let trimmed = action_arg.trim_start().strip_prefix(',')?.trim_start();
    if trimmed.starts_with('\'') || trimmed.starts_with('"') {
        return first_quoted_str(trimmed).map(|(s, _)| s.replace('@', "::"));
    }
    if trimmed.starts_with("function") || trimmed.starts_with("fn") {
        return Some("Closure".to_string());
    }
    None
}

// ── 2. Static Laravel & Doctrine Migrations → Schema ─────────────────────────

pub fn index_all_migration_tables(project_root: &Path) -> HashMap<String, Vec<ColumnInfo>> {
    let mut tables = crate::framework::yii_common::index_migration_tables(project_root);

    let mut files: Vec<PathBuf> = WalkDir::new(project_root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_dir()
                || !should_skip_dir(e.file_name().to_str().unwrap_or(""))
        })
        .flatten()
        .map(|e| e.into_path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("php"))
        .collect();
    // Migrations apply in file-name order (the timestamp prefix); a later
    // `dropColumn` or `renameColumn` must see the columns created before it.
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()).then_with(|| a.cmp(b)));

    for path in &files {
        let Ok(source) = fs::read_to_string(path) else {
            continue;
        };
        if source.contains("Schema::create") || source.contains("Schema::table") {
            // `down()` undoes the migration; reading it would drop the very
            // columns `up()` adds.
            let up_only = source
                .find("function down(")
                .map_or(source.as_str(), |pos| &source[..pos]);
            parse_laravel_schema_blocks(up_only, path, &mut tables);
        }
        if source.contains("CREATE TABLE") {
            parse_doctrine_sql_create_table(&source, path, &mut tables);
        }
    }

    tables
}

fn parse_laravel_schema_blocks(
    source: &str,
    file_path: &Path,
    tables: &mut HashMap<String, Vec<ColumnInfo>>,
) {
    for (idx, line) in source.lines().enumerate() {
        for op in ["Schema::create(", "Schema::table("] {
            if let Some(pos) = line.find(op) {
                let after = &line[(pos + op.len())..];
                if let Some((table_name, _)) = first_quoted_str(after) {
                    let cols = tables.entry(table_name).or_default();
                    // Scan following lines until `});`
                    for (sub_offset, body_line) in source.lines().skip(idx + 1).enumerate() {
                        let trimmed = body_line.trim();
                        if trimmed.starts_with("});") {
                            break;
                        }
                        if let Some(arrow_pos) = trimmed.find("$table->") {
                            let call_part = &trimmed[(arrow_pos + 8)..];
                            let Some(paren_pos) = call_part.find('(') else {
                                continue;
                            };
                            let method = call_part[..paren_pos].trim();
                            let args_part = &call_part[(paren_pos + 1)..];
                            let line_no = (idx + 1 + sub_offset) as u32;

                            match method {
                                // Indexes, keys and table options are not columns.
                                "index"
                                | "unique"
                                | "primary"
                                | "foreign"
                                | "fullText"
                                | "spatialIndex"
                                | "rawIndex"
                                | "dropIndex"
                                | "dropUnique"
                                | "dropPrimary"
                                | "dropForeign"
                                | "dropFullText"
                                | "dropSpatialIndex"
                                | "dropConstrainedForeignId"
                                | "renameIndex"
                                | "comment"
                                | "engine"
                                | "charset"
                                | "collation"
                                | "after"
                                | "dropTimestamps"
                                | "dropSoftDeletes"
                                | "dropRememberToken"
                                | "dropMorphs" => {}
                                "dropColumn" => {
                                    let dropped = quoted_strings(args_part);
                                    cols.retain(|c| !dropped.contains(&c.name));
                                }
                                "renameColumn" => {
                                    if let [from, to, ..] = quoted_strings(args_part).as_slice()
                                        && let Some(col) = cols.iter_mut().find(|c| &c.name == from)
                                    {
                                        col.name = to.clone();
                                    }
                                }
                                "morphs" | "nullableMorphs" | "uuidMorphs"
                                | "nullableUuidMorphs" | "ulidMorphs" | "nullableUlidMorphs" => {
                                    if let Some((base, _)) = first_quoted_str(args_part) {
                                        let nullable = method.starts_with("nullable");
                                        push_unique_col(
                                            cols,
                                            &format!("{base}_type"),
                                            "string",
                                            nullable,
                                            file_path,
                                            line_no,
                                        );
                                        push_unique_col(
                                            cols,
                                            &format!("{base}_id"),
                                            "bigint unsigned",
                                            nullable,
                                            file_path,
                                            line_no,
                                        );
                                    }
                                }
                                "id" => push_unique_col(
                                    cols,
                                    "id",
                                    "bigint unsigned",
                                    false,
                                    file_path,
                                    line_no,
                                ),
                                "uuid" | "ulid" => {
                                    let col_name = first_quoted_str(args_part)
                                        .map(|(s, _)| s)
                                        .unwrap_or_else(|| method.to_string());
                                    push_unique_col(
                                        cols, &col_name, method, false, file_path, line_no,
                                    );
                                }
                                "timestamps" | "timestampsTz" => {
                                    push_unique_col(
                                        cols,
                                        "created_at",
                                        "timestamp",
                                        true,
                                        file_path,
                                        line_no,
                                    );
                                    push_unique_col(
                                        cols,
                                        "updated_at",
                                        "timestamp",
                                        true,
                                        file_path,
                                        line_no,
                                    );
                                }
                                "softDeletes" | "softDeletesTz" => {
                                    push_unique_col(
                                        cols,
                                        "deleted_at",
                                        "timestamp",
                                        true,
                                        file_path,
                                        line_no,
                                    );
                                }
                                "rememberToken" => {
                                    push_unique_col(
                                        cols,
                                        "remember_token",
                                        "string(100)",
                                        true,
                                        file_path,
                                        line_no,
                                    );
                                }
                                _ => {
                                    if let Some((col_name, _)) = first_quoted_str(args_part) {
                                        let nullable = trimmed.contains("->nullable(");
                                        push_unique_col(
                                            cols, &col_name, method, nullable, file_path, line_no,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn parse_doctrine_sql_create_table(
    source: &str,
    file_path: &Path,
    tables: &mut HashMap<String, Vec<ColumnInfo>>,
) {
    for (idx, line) in source.lines().enumerate() {
        if let Some(pos) = line.find("CREATE TABLE ") {
            let after = &line[(pos + 13)..];
            let tbl_name: String = after
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !tbl_name.is_empty()
                && let Some(open_p) = after.find('(')
                && let Some(close_p) = after.rfind(')')
                && close_p > open_p
            {
                let cols_part = &after[(open_p + 1)..close_p];
                let cols = tables.entry(tbl_name).or_default();
                for part in cols_part.split(',') {
                    let tokens: Vec<&str> = part.split_whitespace().collect();
                    if tokens.len() >= 2 {
                        let first_upper = tokens[0].to_ascii_uppercase();
                        if matches!(
                            first_upper.as_str(),
                            "PRIMARY" | "UNIQUE" | "INDEX" | "KEY" | "CONSTRAINT" | "FOREIGN"
                        ) {
                            continue;
                        }
                        let col_name = tokens[0].trim_matches('`');
                        let col_type = tokens[1].to_ascii_lowercase();
                        let nullable = !part.to_ascii_uppercase().contains("NOT NULL");
                        push_unique_col(cols, col_name, &col_type, nullable, file_path, idx as u32);
                    }
                }
            }
        }
    }
}

/// Every quoted string up to the end of the call's argument list.
fn quoted_strings(args_part: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = args_part.split(");").next().unwrap_or(args_part);
    while let Some((value, consumed)) = first_quoted_str(rest) {
        out.push(value);
        rest = &rest[consumed..];
    }
    out
}

/// Tables that have a model with mapped columns but no migration, such as a
/// Symfony project that builds its schema from the Doctrine entities.
pub fn add_tables_from_models(
    tables: &mut HashMap<String, Vec<ColumnInfo>>,
    models: &[ActiveRecordModelInfo],
) {
    for model in models {
        if model.table_name.is_empty() || model.columns.is_empty() {
            continue;
        }
        tables
            .entry(model.table_name.clone())
            .or_insert_with(|| model.columns.clone());
    }
}

fn push_unique_col(
    cols: &mut Vec<ColumnInfo>,
    name: &str,
    col_type: &str,
    nullable: bool,
    file_path: &Path,
    line: u32,
) {
    if !cols.iter().any(|c| c.name == name) {
        cols.push(ColumnInfo {
            name: name.to_string(),
            col_type: col_type.to_string(),
            nullable,
            source_file: file_path.to_path_buf(),
            line,
        });
    }
}

// ── 3. Cross-Framework Models (Yii ActiveRecord, Laravel Eloquent, Doctrine ORM) ─

pub fn index_all_project_models(
    project_root: &Path,
    migration_tables: &HashMap<String, Vec<ColumnInfo>>,
) -> Vec<ActiveRecordModelInfo> {
    let mut models_map =
        crate::framework::yii_common::index_active_record_models(project_root, migration_tables);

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
        let is_eloquent = source.contains("extends Model")
            || source.contains("extends Authenticatable")
            || source.contains("extends Core")
            || source.contains("extends BaseModel")
            || source.contains("Illuminate\\Database\\Eloquent\\Model")
            || path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|d| d == "Models" || d == "Model");
        let is_doctrine = source.contains("ORM\\Entity")
            || source.contains("#[Entity")
            || source.contains("ORM\\Column");

        if (is_eloquent || is_doctrine)
            && let Some(model) = parse_eloquent_or_doctrine_model(&source, path, migration_tables)
        {
            models_map.entry(model.class_name.clone()).or_insert(model);
        }
    }

    let mut list: Vec<ActiveRecordModelInfo> = models_map.into_values().collect();
    list.sort_by(|a, b| a.class_name.cmp(&b.class_name));
    list
}

fn parse_eloquent_or_doctrine_model(
    source: &str,
    file_path: &Path,
    migration_tables: &HashMap<String, Vec<ColumnInfo>>,
) -> Option<ActiveRecordModelInfo> {
    let tree = parse_php_tree(source)?;
    let root = tree.root_node();

    let mut namespace = String::new();
    let mut class_node_opt = None;
    let mut c = root.walk();
    for child in root.named_children(&mut c) {
        if child.kind() == "namespace_definition"
            && let Some(name_node) = child.child_by_field_name("name")
        {
            namespace = source[name_node.byte_range()].trim().to_string();
        } else if child.kind() == "class_declaration" {
            class_node_opt = Some(child);
        }
    }

    let class_node = class_node_opt?;
    let class_name = class_node
        .child_by_field_name("name")
        .map(|n| source[n.byte_range()].trim().to_string())?;
    if class_name.ends_with("Test") {
        return None;
    }

    let in_models_dir = file_path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(|d| d == "Models" || d == "Model")
        && !file_path.to_string_lossy().contains("Tests");

    let is_actual_model_or_entity = {
        let mut cursor = class_node.walk();
        let has_model_base = class_node
            .children(&mut cursor)
            .find(|c| c.kind() == "base_clause")
            .is_some_and(|base| {
                let base_text = source[base.byte_range()].trim();
                let parent = base_text
                    .strip_prefix("extends")
                    .unwrap_or(base_text)
                    .trim()
                    .rsplit('\\')
                    .next()
                    .unwrap_or("");
                if parent == "TestCase" {
                    return false;
                }
                in_models_dir
                    || matches!(
                        parent,
                        "Model"
                            | "Authenticatable"
                            | "BaseModel"
                            | "Core"
                            | "Pivot"
                            | "MorphPivot"
                            | "ActiveRecord"
                    )
            });

        let mut cursor2 = class_node.walk();
        let has_entity_attr = class_node
            .children(&mut cursor2)
            .filter(|c| c.kind() == "attribute_list")
            .any(|attr_list| {
                let t = &source[attr_list.byte_range()];
                t.contains("Entity")
            });

        has_model_base || has_entity_attr
    };

    if !is_actual_model_or_entity {
        return None;
    }
    let fqn = if namespace.is_empty() {
        class_name.clone()
    } else {
        format!("{namespace}\\{class_name}")
    };

    let mut table_name = format!("{}s", kebab_from_studly(&class_name).replace('-', "_"));
    let mut columns = Vec::new();
    let mut relations = Vec::new();

    // Check Doctrine `#[ORM\Table(name: '...')]`
    if let Some(pos) = source.find("Table(")
        && let Some(name_pos) = source[pos..].find("name")
        && let Some((tbl, _)) = first_quoted_str(&source[(pos + name_pos + 4)..])
    {
        table_name = tbl;
    }

    // Check Eloquent `protected $table = '...'`
    for line in source.lines() {
        if line.contains("$table")
            && let Some(eq_pos) = line.find('=')
            && let Some((tbl, _)) = first_quoted_str(&line[(eq_pos + 1)..])
        {
            table_name = tbl;
        }
    }

    if let Some(body) = class_node.child_by_field_name("body") {
        let mut bc = body.walk();
        for member in body.named_children(&mut bc) {
            if member.kind() == "property_declaration" {
                let member_text = &source[member.byte_range()];
                let prop_type = member
                    .child_by_field_name("type")
                    .map(|n| source[n.byte_range()].trim().to_string())
                    .unwrap_or_else(|| "string".to_string());
                let nullable = prop_type.starts_with('?') || member_text.contains("nullable: true");

                let mut pc = member.walk();
                for elem in member.named_children(&mut pc) {
                    if elem.kind() == "property_element"
                        && let Some(var_node) = elem.child_by_field_name("name")
                    {
                        let prop_name = source[var_node.byte_range()]
                            .trim()
                            .trim_start_matches('$')
                            .to_string();

                        // Eloquent `$fillable = ['name', 'email']`
                        if prop_name == "fillable" {
                            let mut rem = member_text;
                            while let Some((col_name, consumed)) = first_quoted_str(rem) {
                                push_unique_col(
                                    &mut columns,
                                    &col_name,
                                    "string",
                                    false,
                                    file_path,
                                    member.start_position().row as u32,
                                );
                                rem = &rem[consumed..];
                            }
                            continue;
                        }

                        if !matches!(
                            prop_name.as_str(),
                            "table"
                                | "fillable"
                                | "guarded"
                                | "hidden"
                                | "casts"
                                | "appends"
                                | "dates"
                        ) {
                            // Check if Doctrine relation attribute (`ManyToOne`, `OneToMany`, `ManyToMany`, `OneToOne`)
                            let mut is_rel = false;
                            for rkind in ["ManyToOne", "OneToMany", "ManyToMany", "OneToOne"] {
                                if member_text.contains(rkind) {
                                    let target = prop_type
                                        .trim_start_matches('?')
                                        .rsplit('\\')
                                        .next()
                                        .unwrap_or(&prop_type)
                                        .to_string();
                                    relations.push(RelationInfo {
                                        name: prop_name.clone(),
                                        kind: rkind.to_string(),
                                        target_class: target,
                                        line: member.start_position().row as u32,
                                    });
                                    is_rel = true;
                                    break;
                                }
                            }
                            if !is_rel {
                                push_unique_col(
                                    &mut columns,
                                    &prop_name,
                                    &prop_type,
                                    nullable,
                                    file_path,
                                    member.start_position().row as u32,
                                );
                            }
                        }
                    }
                }
            } else if member.kind() == "method_declaration" {
                let mname = member
                    .child_by_field_name("name")
                    .map(|n| source[n.byte_range()].trim())
                    .unwrap_or("");
                let mtext = &source[member.byte_range()];

                for rkind in [
                    "belongsToMany",
                    "belongsTo",
                    "hasManyThrough",
                    "hasOneThrough",
                    "hasMany",
                    "hasOne",
                    "morphMany",
                    "morphOne",
                    "morphTo",
                ] {
                    let needle = format!("$this->{rkind}(");
                    if let Some(pos) = mtext.find(&needle) {
                        let after = &mtext[(pos + needle.len())..];
                        let target = if let Some(cpos) = after.find("::class") {
                            after[..cpos]
                                .trim()
                                .rsplit('\\')
                                .next()
                                .unwrap_or("")
                                .to_string()
                        } else {
                            String::new()
                        };
                        relations.push(RelationInfo {
                            name: mname.to_string(),
                            kind: rkind.to_string(),
                            target_class: target,
                            line: member.start_position().row as u32,
                        });
                        break;
                    }
                }
            }
        }
    }

    // Merge migration columns
    let mut final_cols = Vec::new();
    let singular = table_name.trim_end_matches('s').to_string();
    if let Some(mcols) = migration_tables
        .get(&table_name)
        .or_else(|| migration_tables.get(&singular))
    {
        final_cols.extend(mcols.clone());
    }
    for col in columns {
        if !final_cols.iter().any(|c| c.name == col.name) {
            final_cols.push(col);
        }
    }

    Some(ActiveRecordModelInfo {
        class_name,
        fqn,
        table_name,
        file_path: file_path.to_path_buf(),
        columns: final_cols,
        relations,
    })
}

// ── 4. Cross-Framework Console Commands & Configs ────────────────────────────

/// True when a class in `source` extends something named `…Command`
/// (`Command`, `Illuminate\\Console\\Command`, `BaseCommand`).
fn extends_a_command(source: &str) -> bool {
    source.split("extends").skip(1).any(|rest| {
        let parent: String = rest
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '\\'))
            .collect();
        parent
            .rsplit('\\')
            .next()
            .unwrap_or("")
            .ends_with("Command")
    })
}

/// `mail:send`, `app:sync-users`: what Artisan accepts as a command name.
fn is_command_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '.'))
}

pub fn index_all_console_commands(project_root: &Path) -> Vec<SymfonyConsoleCommand> {
    let mut commands = crate::framework::symfony::index_symfony_commands(project_root);

    // Also scan `app/Console/Commands` (Laravel) and `commands/` or `console/controllers/` (Yii2)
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

        // Laravel `$signature = 'mail:send {user}'`
        // Only a console command class: other classes also have a
        // `$signature` property (a signing helper, an HTML email signature).
        if source.contains("$signature") && extends_a_command(&source) {
            let class_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Command")
                .to_string();
            for (idx, line) in source.lines().enumerate() {
                if line.contains("$signature")
                    && let Some(eq_pos) = line.find('=')
                    && let Some((sig, _)) = first_quoted_str(&line[(eq_pos + 1)..])
                {
                    let cmd_name = sig.split_whitespace().next().unwrap_or(&sig).to_string();
                    if is_command_name(&cmd_name) && !commands.iter().any(|c| c.name == cmd_name) {
                        commands.push(SymfonyConsoleCommand {
                            name: cmd_name,
                            description: Some(sig),
                            class_name: class_name.clone(),
                            file_path: path.to_path_buf(),
                            range: TextRange {
                                start_line: idx as u32,
                                start_character: 0,
                                end_line: idx as u32,
                                end_character: line.len() as u32,
                            },
                        });
                    }
                }
            }
        }
    }

    commands.sort_by(|a, b| a.name.cmp(&b.name));
    commands
}

pub fn index_all_config_entries(project_root: &Path) -> Vec<ConfigEntry> {
    let mut entries = Vec::new();

    for (name, param) in crate::framework::symfony::index_symfony_parameters(project_root) {
        entries.push(ConfigEntry {
            key: name,
            value: param.value,
            file_path: param.file_path,
            line: param.range.start_line + 1,
        });
    }

    let config_dir = project_root.join("config");
    if config_dir.is_dir() {
        for entry in WalkDir::new(&config_dir)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("php") {
                continue;
            }
            let prefix = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("config");
            if let Ok(source) = fs::read_to_string(path)
                && let Some(tree) = parse_php_tree(&source)
            {
                extract_php_config_keys(tree.root_node(), &source, prefix, path, &mut entries);
            }
        }
    }

    entries
}

fn extract_php_config_keys(
    node: Node,
    source: &str,
    prefix: &str,
    file_path: &Path,
    out: &mut Vec<ConfigEntry>,
) {
    if node.kind() == "array_element_initializer" {
        let mut c = node.walk();
        let children: Vec<Node> = node.named_children(&mut c).collect();
        if children.len() == 2
            && let Some(key_str) = unquote_string(&source[children[0].byte_range()])
        {
            let val_raw = source[children[1].byte_range()].trim();
            let first_line = val_raw.lines().next().unwrap_or(val_raw).trim().to_string();
            out.push(ConfigEntry {
                key: format!("{prefix}.{key_str}"),
                value: first_line,
                file_path: file_path.to_path_buf(),
                line: children[0].start_position().row as u32 + 1,
            });
        }
    }
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        extract_php_config_keys(child, source, prefix, file_path, out);
    }
}
