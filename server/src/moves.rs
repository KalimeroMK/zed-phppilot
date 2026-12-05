//! The edits that keep a project consistent when a PHP class file is moved or
//! renamed: the `namespace` and class name in the file itself, and every
//! `use`, fully qualified name and class-name string that refers to it.
//!
//! The class a file holds comes from the PSR-4 map in `composer.json`, so a
//! file outside that map, or one whose `namespace` does not match its
//! directory, is left alone.

use crate::framework::extra_index::project_files;
use crate::framework::yii_common::parse_php_tree;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use tree_sitter::Node;
use walkdir::WalkDir;

/// A class whose file moves from `old_path` to `new_path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassMove {
    pub old_path: PathBuf,
    pub new_path: PathBuf,
    pub old_fqcn: String,
    pub new_fqcn: String,
}

/// Replace the bytes `start..end` of a file with `new_text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByteEdit {
    pub start: usize,
    pub end: usize,
    pub new_text: String,
}

/// Files other than PHP where a class name is written out in full.
const CONFIG_EXTENSIONS: &[&str] = &["yaml", "yml", "xml", "neon", "twig", "json"];

/// Names that look like a class reference to the parser but are not one.
const RESERVED: &[&str] = &[
    "self", "static", "parent", "array", "callable", "iterable", "object", "mixed", "void", "null",
    "never", "true", "false", "int", "float", "string", "bool",
];

fn split_fqcn(fqcn: &str) -> (&str, &str) {
    match fqcn.rfind('\\') {
        Some(i) => (&fqcn[..i], &fqcn[i + 1..]),
        None => ("", fqcn),
    }
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii()
}

fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| is_ident_char(c) && !c.is_ascii_digit())
        && chars.all(is_ident_char)
}

/// The class a PHP file holds according to the PSR-4 map. When two roots
/// contain the file, the deeper directory wins.
pub fn fqcn_for_path(roots: &[(String, PathBuf)], path: &Path) -> Option<String> {
    if path.extension().and_then(|e| e.to_str()) != Some("php") {
        return None;
    }
    name_for_path(roots, &path.with_extension(""))
}

/// The namespace a directory stands for according to the PSR-4 map.
pub fn namespace_for_dir(roots: &[(String, PathBuf)], dir: &Path) -> Option<String> {
    name_for_path(roots, dir)
}

fn name_for_path(roots: &[(String, PathBuf)], path: &Path) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for (prefix, dir) in roots {
        let Ok(rest) = path.strip_prefix(dir) else {
            continue;
        };
        let parts: Vec<&str> = rest.iter().filter_map(|c| c.to_str()).collect();
        if parts.is_empty() || !parts.iter().all(|p| is_identifier(p)) {
            continue;
        }
        let prefix = prefix.trim_matches('\\');
        let fqcn = if prefix.is_empty() {
            parts.join("\\")
        } else {
            format!("{prefix}\\{}", parts.join("\\"))
        };
        let depth = dir.components().count();
        if best.as_ref().is_none_or(|b| depth > b.0) {
            best = Some((depth, fqcn));
        }
    }
    best.map(|b| b.1)
}

/// A renamed directory stands for every file under it.
pub fn expand_renames(renames: &[(PathBuf, PathBuf)]) -> Vec<(PathBuf, PathBuf)> {
    let mut out = Vec::new();
    for (old, new) in renames {
        if !old.is_dir() {
            out.push((old.clone(), new.clone()));
            continue;
        }
        for entry in WalkDir::new(old).follow_links(false).into_iter().flatten() {
            if entry.file_type().is_file()
                && let Ok(rel) = entry.path().strip_prefix(old)
            {
                out.push((entry.path().to_path_buf(), new.join(rel)));
            }
        }
    }
    out
}

struct UseItem {
    /// The name as written inside the statement, without an alias.
    written: String,
    fqcn: String,
    alias: Option<String>,
}

struct UseStmt {
    start: usize,
    end: usize,
    /// `use Prefix\{A, B};`, with `prefix` holding `Prefix\`.
    grouped: bool,
    prefix: String,
    items: Vec<UseItem>,
}

#[derive(Default)]
struct Header {
    namespace: String,
    namespace_range: Option<(usize, usize)>,
    /// Where a first `use` statement would go.
    after_namespace: Option<usize>,
    /// A file with several `namespace` blocks: names are not resolved in it.
    several_namespaces: bool,
    uses: Vec<UseStmt>,
    declarations: Vec<(String, usize, usize)>,
}

/// `use A\B;`, `use A\B as C, D\E;` or `use A\{B, C as D};`. A `use function`
/// or `use const` statement imports no class and yields nothing.
fn parse_use_statement(stmt: &str, start: usize, end: usize) -> Option<UseStmt> {
    let body = stmt
        .trim()
        .strip_prefix("use")?
        .trim_end_matches(';')
        .trim();
    if body.starts_with("function ") || body.starts_with("const ") {
        return None;
    }
    let item = |written: &str, prefix: &str| -> Option<UseItem> {
        let written = written.trim();
        if written.is_empty() || written.starts_with("function ") || written.starts_with("const ") {
            return None;
        }
        let mut words = written.split_whitespace();
        let name = words.next()?.trim_start_matches('\\').to_string();
        let alias = match (words.next(), words.next()) {
            (Some(kw), Some(alias)) if kw.eq_ignore_ascii_case("as") => Some(alias.to_string()),
            _ => None,
        };
        Some(UseItem {
            fqcn: format!("{prefix}{name}"),
            written: name,
            alias,
        })
    };
    if let (Some(open), Some(close)) = (body.find('{'), body.rfind('}')) {
        let prefix = body[..open].trim().trim_start_matches('\\').to_string();
        let parts: Vec<&str> = body[open + 1..close].split(',').collect();
        let items: Vec<UseItem> = parts.iter().filter_map(|p| item(p, &prefix)).collect();
        // A group that also imports functions or constants is not rebuilt.
        if items.len() != parts.iter().filter(|p| !p.trim().is_empty()).count() {
            return None;
        }
        return Some(UseStmt {
            start,
            end,
            grouped: true,
            prefix,
            items,
        });
    }
    Some(UseStmt {
        start,
        end,
        grouped: false,
        prefix: String::new(),
        items: body.split(',').filter_map(|p| item(p, "")).collect(),
    })
}

fn read_header(root: Node, src: &str) -> Header {
    let mut header = Header::default();
    let mut namespaces = 0;
    let visit = |node: Node, header: &mut Header| match node.kind() {
        "namespace_use_declaration" => {
            if let Some(stmt) =
                parse_use_statement(&src[node.byte_range()], node.start_byte(), node.end_byte())
            {
                header.uses.push(stmt);
            }
        }
        "class_declaration"
        | "interface_declaration"
        | "trait_declaration"
        | "enum_declaration" => {
            if let Some(name) = node.child_by_field_name("name") {
                header.declarations.push((
                    src[name.byte_range()].to_string(),
                    name.start_byte(),
                    name.end_byte(),
                ));
            }
        }
        _ => {}
    };
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if child.kind() != "namespace_definition" {
            visit(child, &mut header);
            continue;
        }
        namespaces += 1;
        if namespaces > 1 {
            continue;
        }
        if let Some(name) = child.child_by_field_name("name") {
            header.namespace = src[name.byte_range()].to_string();
            header.namespace_range = Some((name.start_byte(), name.end_byte()));
        }
        match child.child_by_field_name("body") {
            Some(body) => {
                header.after_namespace = Some(body.start_byte() + 1);
                let mut inner = body.walk();
                for stmt in body.children(&mut inner) {
                    visit(stmt, &mut header);
                }
            }
            None => header.after_namespace = Some(child.end_byte()),
        }
    }
    header.several_namespaces = namespaces > 1;
    header
}

/// Whether a `name` node stands where a class is expected: a type, `new`,
/// `extends`, `implements`, an attribute, a trait `use`, `X::…`, `instanceof`.
fn is_class_reference(node: Node) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        "named_type"
        | "object_creation_expression"
        | "base_clause"
        | "class_interface_clause"
        | "attribute"
        | "use_declaration" => true,
        "scoped_call_expression"
        | "class_constant_access_expression"
        | "scoped_property_access_expression" => parent.named_child(0) == Some(node),
        "binary_expression" => {
            let mut cursor = parent.walk();
            parent.named_child(1) == Some(node)
                && parent
                    .children(&mut cursor)
                    .any(|c| c.kind() == "instanceof")
        }
        _ => false,
    }
}

#[derive(Default)]
struct References {
    /// Unqualified class names: text, start, end.
    names: Vec<(String, usize, usize)>,
    comments: Vec<(usize, usize)>,
}

fn collect_references(node: Node, src: &str, out: &mut References) {
    match node.kind() {
        "comment" => {
            out.comments.push((node.start_byte(), node.end_byte()));
            return;
        }
        "name" if is_class_reference(node) => {
            out.names.push((
                src[node.byte_range()].to_string(),
                node.start_byte(),
                node.end_byte(),
            ));
            return;
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_references(child, src, out);
    }
}

/// Where `needle` is written as a whole class name: not the tail of a longer
/// namespace and not the head of a longer one. With `as_prefix` it may be
/// the head of a longer name, as a namespace is.
fn find_class_name(text: &str, needle: &str, as_prefix: bool) -> Vec<usize> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find(needle) {
        let start = from + pos;
        let end = start + needle.len();
        from = end;
        if text[end..]
            .chars()
            .next()
            .is_some_and(|c| is_ident_char(c) || (c == '\\' && !as_prefix))
        {
            continue;
        }
        let before = text[..start].trim_end_matches('\\');
        let qualified = before.len() < start;
        match before.chars().next_back() {
            Some(c) if is_ident_char(c) => continue,
            Some('$') if !qualified => continue,
            _ => {}
        }
        found.push(start);
    }
    found
}

/// Where `word` stands alone in a comment, as in `@var Thing|null`.
fn find_word(text: &str, word: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find(word) {
        let start = from + pos;
        let end = start + word.len();
        from = end;
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        if before.is_some_and(|c| is_ident_char(c) || matches!(c, '\\' | '$' | '>' | ':'))
            || after.is_some_and(|c| is_ident_char(c) || c == '\\')
        {
            continue;
        }
        found.push(start);
    }
    found
}

fn class_exists(roots: &[(String, PathBuf)], fqcn: &str) -> bool {
    roots.iter().any(|(prefix, dir)| {
        let prefix = prefix.trim_matches('\\');
        let rest = if prefix.is_empty() {
            Some(fqcn)
        } else {
            fqcn.strip_prefix(prefix).and_then(|r| r.strip_prefix('\\'))
        };
        rest.is_some_and(|rest| {
            dir.join(format!("{}.php", rest.replace('\\', "/")))
                .is_file()
        })
    })
}

/// Every full occurrence of a moved class name, in both the `A\B` and the
/// doubled `A\\B` spelling, outside the `excluded` ranges.
fn full_name_edits(text: &str, moves: &[ClassMove], excluded: &[(usize, usize)]) -> Vec<ByteEdit> {
    let mut edits = Vec::new();
    for m in moves {
        let spellings = [
            (m.old_fqcn.clone(), m.new_fqcn.clone()),
            (
                m.old_fqcn.replace('\\', "\\\\"),
                m.new_fqcn.replace('\\', "\\\\"),
            ),
        ];
        for (old, new) in spellings {
            for start in find_class_name(text, &old, false) {
                let end = start + old.len();
                if excluded.iter().any(|(s, e)| start < *e && end > *s) {
                    continue;
                }
                edits.push(ByteEdit {
                    start,
                    end,
                    new_text: new.clone(),
                });
            }
        }
    }
    edits
}

/// Adds the edits for namespaces that moved with a directory, wherever the
/// class edits have not already rewritten the name: a `namespace` line in a
/// file that holds no class, or a namespace kept in a string.
fn with_namespace_edits(
    text: &str,
    mut edits: Vec<ByteEdit>,
    namespaces: &[(String, String)],
) -> Vec<ByteEdit> {
    for (old_ns, new_ns) in namespaces {
        let spellings = [
            (old_ns.clone(), new_ns.clone()),
            (old_ns.replace('\\', "\\\\"), new_ns.replace('\\', "\\\\")),
        ];
        for (i, (old, new)) in spellings.iter().enumerate() {
            if i == 1 && old == &spellings[0].0 {
                continue;
            }
            for start in find_class_name(text, old, true) {
                let end = start + old.len();
                if edits
                    .iter()
                    .any(|e| start < e.end.max(e.start + 1) && end > e.start)
                {
                    continue;
                }
                edits.push(ByteEdit {
                    start,
                    end,
                    new_text: new.clone(),
                });
            }
        }
    }
    without_overlaps(edits)
}

/// The namespaces that move with renamed directories.
pub fn namespace_moves(
    roots: &[(String, PathBuf)],
    renames: &[(PathBuf, PathBuf)],
) -> Vec<(String, String)> {
    renames
        .iter()
        .filter(|(old, _)| old.is_dir())
        .filter_map(|(old, new)| {
            Some((
                namespace_for_dir(roots, old)?,
                namespace_for_dir(roots, new)?,
            ))
        })
        .filter(|(old, new)| old != new)
        .collect()
}

fn without_overlaps(mut edits: Vec<ByteEdit>) -> Vec<ByteEdit> {
    edits.sort_by_key(|e| (e.start, e.end));
    let mut out: Vec<ByteEdit> = Vec::new();
    for edit in edits {
        if out.last().is_some_and(|prev| edit.start < prev.end) {
            continue;
        }
        if out.last().is_some_and(|prev| *prev == edit) {
            continue;
        }
        out.push(edit);
    }
    out
}

/// The edits one PHP file needs for `moves`. `path` is where the file is now.
pub fn edits_for_php_file(
    roots: &[(String, PathBuf)],
    path: &Path,
    text: &str,
    moves: &[ClassMove],
) -> Vec<ByteEdit> {
    let Some(tree) = parse_php_tree(text) else {
        return without_overlaps(full_name_edits(text, moves, &[]));
    };
    let header = read_header(tree.root_node(), text);
    let mut refs = References::default();
    collect_references(tree.root_node(), text, &mut refs);

    let own = moves.iter().find(|m| m.old_path == path);
    let old_ns = header.namespace.clone();
    let new_ns = own
        .map(|m| split_fqcn(&m.new_fqcn).0.to_string())
        .unwrap_or_else(|| old_ns.clone());
    let resolves_names = !header.several_namespaces && !old_ns.is_empty();

    let mut edits: Vec<ByteEdit> = Vec::new();
    let mut excluded: Vec<(usize, usize)> = header.namespace_range.into_iter().collect();
    let mut new_uses: BTreeSet<String> = BTreeSet::new();
    let mut renames: BTreeMap<String, String> = BTreeMap::new();

    // What each local name is imported as.
    let mut imported: HashMap<String, (String, bool)> = HashMap::new();
    for item in header.uses.iter().flat_map(|u| u.items.iter()) {
        let local = item
            .alias
            .clone()
            .unwrap_or_else(|| split_fqcn(&item.fqcn).1.to_string());
        imported.insert(local, (item.fqcn.clone(), item.alias.is_some()));
    }
    let moved_to = |fqcn: &str| moves.iter().find(|m| m.old_fqcn == fqcn);

    // A group `use A\{B, C};` cannot hold a class from another namespace, so
    // a moved member leaves the group and gets a statement of its own.
    for stmt in header.uses.iter().filter(|u| u.grouped) {
        if !stmt.items.iter().any(|i| moved_to(&i.fqcn).is_some()) {
            continue;
        }
        let with_alias = |name: &str, alias: &Option<String>| match alias {
            Some(a) => format!("{name} as {a}"),
            None => name.to_string(),
        };
        let kept: Vec<String> = stmt
            .items
            .iter()
            .filter(|i| moved_to(&i.fqcn).is_none())
            .map(|i| with_alias(&i.written, &i.alias))
            .collect();
        let mut lines = Vec::new();
        if !kept.is_empty() {
            lines.push(format!("use {}{{{}}};", stmt.prefix, kept.join(", ")));
        }
        for item in &stmt.items {
            if let Some(m) = moved_to(&item.fqcn) {
                lines.push(format!("use {};", with_alias(&m.new_fqcn, &item.alias)));
            }
        }
        edits.push(ByteEdit {
            start: stmt.start,
            end: stmt.end,
            new_text: lines.join("\n"),
        });
        excluded.push((stmt.start, stmt.end));
    }

    for m in moves {
        let (m_old_ns, m_old_short) = split_fqcn(&m.old_fqcn);
        let (m_new_ns, m_new_short) = split_fqcn(&m.new_fqcn);
        let import = header
            .uses
            .iter()
            .flat_map(|u| u.items.iter())
            .find(|i| i.fqcn == m.old_fqcn);
        if let Some(item) = import {
            if item.alias.is_none() && m_old_short != m_new_short {
                renames.insert(m_old_short.to_string(), m_new_short.to_string());
            }
            continue;
        }
        // A class of the file's own namespace is used without an import.
        if !resolves_names || m_old_ns != old_ns || imported.contains_key(m_old_short) {
            continue;
        }
        let is_own = own.is_some_and(|o| o.old_fqcn == m.old_fqcn);
        if !is_own && !refs.names.iter().any(|(n, _, _)| n == m_old_short) {
            continue;
        }
        if m_new_ns != new_ns {
            new_uses.insert(m.new_fqcn.clone());
        }
        if m_old_short != m_new_short {
            renames.insert(m_old_short.to_string(), m_new_short.to_string());
        }
    }

    if let Some(own) = own {
        let (_, old_short) = split_fqcn(&own.old_fqcn);
        let (_, new_short) = split_fqcn(&own.new_fqcn);
        if old_ns != new_ns
            && let Some((start, end)) = header.namespace_range
        {
            edits.push(ByteEdit {
                start,
                end,
                new_text: new_ns.clone(),
            });
        }
        if old_short != new_short {
            for (name, start, end) in &header.declarations {
                if name == old_short {
                    edits.push(ByteEdit {
                        start: *start,
                        end: *end,
                        new_text: new_short.to_string(),
                    });
                }
            }
        }
        // The file leaves its namespace: the neighbours it used without an
        // import now need one.
        if resolves_names && old_ns != new_ns {
            let mut seen = BTreeSet::new();
            for (name, _, _) in &refs.names {
                if !seen.insert(name.as_str())
                    || imported.contains_key(name)
                    || RESERVED.contains(&name.to_ascii_lowercase().as_str())
                    || header.declarations.iter().any(|(d, _, _)| d == name)
                {
                    continue;
                }
                let target = format!("{old_ns}\\{name}");
                if moved_to(&target).is_none() && class_exists(roots, &target) {
                    new_uses.insert(target);
                }
            }
        }
    }

    edits.extend(full_name_edits(text, moves, &excluded));

    for (from, to) in &renames {
        for (name, start, end) in &refs.names {
            if name == from {
                edits.push(ByteEdit {
                    start: *start,
                    end: *end,
                    new_text: to.clone(),
                });
            }
        }
        for (start, end) in &refs.comments {
            for pos in find_word(&text[*start..*end], from) {
                edits.push(ByteEdit {
                    start: start + pos,
                    end: start + pos + from.len(),
                    new_text: to.clone(),
                });
            }
        }
    }

    // New imports go after the last `use`, or after the `namespace` line.
    let already = |fqcn: &str| {
        header
            .uses
            .iter()
            .flat_map(|u| u.items.iter())
            .any(|i| moved_to(&i.fqcn).map_or(i.fqcn.as_str(), |m| m.new_fqcn.as_str()) == fqcn)
    };
    let lines: Vec<String> = new_uses
        .iter()
        .filter(|fqcn| !already(fqcn))
        .map(|fqcn| format!("use {fqcn};"))
        .collect();
    if !lines.is_empty() {
        let last_use = header.uses.iter().map(|u| u.end).max();
        if let Some(pos) = last_use {
            let addition = format!("\n{}", lines.join("\n"));
            match edits.iter_mut().find(|e| e.end == pos && e.start < e.end) {
                Some(rebuilt) => rebuilt.new_text.push_str(&addition),
                None => edits.push(ByteEdit {
                    start: pos,
                    end: pos,
                    new_text: addition,
                }),
            }
        } else if let Some(pos) = header.after_namespace {
            edits.push(ByteEdit {
                start: pos,
                end: pos,
                new_text: format!("\n\n{}", lines.join("\n")),
            });
        }
    }

    without_overlaps(edits)
}

/// The class moves among renamed files: both paths are in the PSR-4 map, the
/// class changes, and the file really declares the class its path promises.
pub fn class_moves(
    roots: &[(String, PathBuf)],
    files: &[(PathBuf, PathBuf)],
    read: &dyn Fn(&Path) -> Option<String>,
) -> Vec<ClassMove> {
    let mut moves = Vec::new();
    for (old_path, new_path) in files {
        let (Some(old_fqcn), Some(new_fqcn)) = (
            fqcn_for_path(roots, old_path),
            fqcn_for_path(roots, new_path),
        ) else {
            continue;
        };
        let (old_ns, old_short) = split_fqcn(&old_fqcn);
        let (new_ns, _) = split_fqcn(&new_fqcn);
        if old_fqcn == new_fqcn || old_ns.is_empty() || new_ns.is_empty() {
            continue;
        }
        let Some(text) = read(old_path) else {
            continue;
        };
        let Some(tree) = parse_php_tree(&text) else {
            continue;
        };
        let header = read_header(tree.root_node(), &text);
        if header.several_namespaces
            || header.namespace != old_ns
            || !header.declarations.iter().any(|(n, _, _)| n == old_short)
        {
            continue;
        }
        moves.push(ClassMove {
            old_path: old_path.clone(),
            new_path: new_path.clone(),
            old_fqcn,
            new_fqcn,
        });
    }
    moves
}

/// The edits for every file of the project, keyed by the file's current
/// path. `namespaces` are the namespaces that moved with a directory.
pub fn plan_class_moves(
    root: &Path,
    roots: &[(String, PathBuf)],
    moves: &[ClassMove],
    namespaces: &[(String, String)],
    read: &dyn Fn(&Path) -> Option<String>,
) -> BTreeMap<PathBuf, Vec<ByteEdit>> {
    let mut plan = BTreeMap::new();
    if moves.is_empty() && namespaces.is_empty() {
        return plan;
    }
    let mut files: BTreeSet<PathBuf> = project_files(root, &["php"]).into_iter().collect();
    files.extend(moves.iter().map(|m| m.old_path.clone()));
    let mut shorts: Vec<&str> = moves.iter().map(|m| split_fqcn(&m.old_fqcn).1).collect();
    shorts.extend(namespaces.iter().map(|(old, _)| split_fqcn(old).1));
    let mentions = |text: &str| shorts.iter().any(|s| text.contains(s));

    for path in files {
        let Some(text) = read(&path) else {
            continue;
        };
        let own = moves.iter().any(|m| m.old_path == path);
        if !own && !mentions(&text) {
            continue;
        }
        let edits = edits_for_php_file(roots, &path, &text, moves);
        let edits = with_namespace_edits(&text, edits, namespaces);
        if !edits.is_empty() {
            plan.insert(path, edits);
        }
    }
    for path in project_files(root, CONFIG_EXTENSIONS) {
        let Some(text) = read(&path) else {
            continue;
        };
        if !mentions(&text) {
            continue;
        }
        let edits = with_namespace_edits(&text, full_name_edits(&text, moves, &[]), namespaces);
        if !edits.is_empty() {
            plan.insert(path, edits);
        }
    }
    plan
}

/// The LSP position (line, UTF-16 column) of a byte offset.
pub fn position_at(text: &str, offset: usize) -> (u32, u32) {
    let offset = offset.min(text.len());
    let before = &text[..offset];
    let line = before.matches('\n').count() as u32;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let column = before[line_start..].encode_utf16().count() as u32;
    (line, column)
}

/// Applies edits to a text. Used by the tests and by anything that needs the
/// result rather than the edits.
pub fn apply_edits(text: &str, edits: &[ByteEdit]) -> String {
    let mut sorted: Vec<&ByteEdit> = edits.iter().collect();
    sorted.sort_by_key(|e| (e.start, e.end));
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for edit in sorted {
        out.push_str(&text[at..edit.start]);
        out.push_str(&edit.new_text);
        at = edit.end;
    }
    out.push_str(&text[at..]);
    out
}
