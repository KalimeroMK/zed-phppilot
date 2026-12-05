//! What a class offers to a Yii configuration array: its public properties
//! and the properties its setters define, with those it inherits.
//!
//! Classes are found through the project's PSR-4 map and through Composer's
//! `vendor/composer/autoload_psr4.php`, so framework classes resolve too.

use crate::framework::extra_index::{Entry, psr4_roots};
use crate::framework::yii_common::parse_php_tree;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::Node;

/// How far up the `extends` chain properties are collected.
const MAX_DEPTH: usize = 12;

/// The PSR-4 map Composer generated for the installed packages.
fn vendor_psr4_roots(root: &Path) -> Vec<(String, PathBuf)> {
    let vendor = root.join("vendor");
    let Ok(body) = fs::read_to_string(vendor.join("composer/autoload_psr4.php")) else {
        return Vec::new();
    };
    let mut roots = Vec::new();
    // `'yii\\' => array($vendorDir . '/yiisoft/yii2'),`
    for line in body.lines() {
        let Some((key, value)) = line.split_once("=>") else {
            continue;
        };
        let prefix = key.trim().trim_matches('\'').replace("\\\\", "\\");
        if prefix.is_empty() || !key.contains('\'') {
            continue;
        }
        for part in value.split(',') {
            let base = if part.contains("$vendorDir") {
                &vendor
            } else if part.contains("$baseDir") {
                root
            } else {
                continue;
            };
            let Some(start) = part.find('\'') else {
                continue;
            };
            let Some(len) = part[start + 1..].find('\'') else {
                continue;
            };
            let rel = part[start + 1..start + 1 + len].trim_start_matches('/');
            roots.push((prefix.clone(), base.join(rel)));
        }
    }
    roots.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
    roots
}

/// The file that defines `fqcn`, in the project or in an installed package.
pub fn find_class_file(root: &Path, fqcn: &str) -> Option<PathBuf> {
    let fqcn = fqcn.trim_start_matches('\\');
    let mut roots = psr4_roots(root);
    roots.extend(vendor_psr4_roots(root));
    roots.iter().find_map(|(prefix, dir)| {
        let rest = fqcn.strip_prefix(prefix.as_str())?;
        let candidate = dir.join(format!("{}.php", rest.replace('\\', "/")));
        candidate.is_file().then_some(candidate)
    })
}

/// The namespace of a PHP file and what each imported name stands for.
pub fn namespace_and_imports(source: &str) -> (String, HashMap<String, String>) {
    let mut namespace = String::new();
    let mut imports = HashMap::new();
    for line in source.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("namespace ") {
            if namespace.is_empty() {
                namespace = rest.trim_end_matches([';', '{', ' ']).to_string();
            }
            continue;
        }
        let Some(rest) = line.strip_prefix("use ") else {
            if line.starts_with("class ")
                || line.starts_with("final class ")
                || line.starts_with("abstract class ")
            {
                break;
            }
            continue;
        };
        let rest = rest.trim_end_matches(';').trim();
        if rest.starts_with("function ") || rest.starts_with("const ") || rest.contains('{') {
            continue;
        }
        for item in rest.split(',') {
            let mut words = item.split_whitespace();
            let Some(name) = words.next() else {
                continue;
            };
            let name = name.trim_start_matches('\\');
            let local = match (words.next(), words.next()) {
                (Some(kw), Some(alias)) if kw.eq_ignore_ascii_case("as") => alias,
                _ => name.rsplit('\\').next().unwrap_or(name),
            };
            imports.insert(local.to_string(), name.to_string());
        }
    }
    (namespace, imports)
}

/// The full name a class name written in `source` stands for.
pub fn resolve_class_name(source: &str, written: &str) -> String {
    let written = written.trim();
    if let Some(absolute) = written.strip_prefix('\\') {
        return absolute.to_string();
    }
    let (namespace, imports) = namespace_and_imports(source);
    let (first, rest) = match written.split_once('\\') {
        Some((first, rest)) => (first, Some(rest)),
        None => (written, None),
    };
    if let Some(imported) = imports.get(first) {
        return match rest {
            Some(rest) => format!("{imported}\\{rest}"),
            None => imported.clone(),
        };
    }
    if namespace.is_empty() {
        written.to_string()
    } else {
        format!("{namespace}\\{written}")
    }
}

fn first_doc_line(comment: &str) -> String {
    comment
        .lines()
        .map(|l| l.trim().trim_start_matches("/**").trim_start_matches('*'))
        .map(|l| l.trim_end_matches("*/").trim())
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

/// `@var string|null the …` → `string|null`.
fn var_type(comment: &str) -> Option<String> {
    let at = comment.find("@var")?;
    comment[at + 4..]
        .split_whitespace()
        .next()
        .map(str::to_string)
}

fn has_modifier(node: Node, source: &str, wanted: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|c| c.kind().ends_with("_modifier") && &source[c.byte_range()] == wanted)
}

struct ClassBody {
    parent: Option<String>,
    members: Vec<Entry>,
}

/// The settable members a class declares itself, and the class it extends.
fn read_class(file: &Path, source: &str, short: &str) -> Option<ClassBody> {
    let tree = parse_php_tree(source)?;
    let mut stack = vec![tree.root_node()];
    let mut class = None;
    while let Some(node) = stack.pop() {
        if node.kind() == "class_declaration"
            && node
                .child_by_field_name("name")
                .is_some_and(|n| &source[n.byte_range()] == short)
        {
            class = Some(node);
            break;
        }
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
    }
    let class = class?;

    let mut parent = None;
    let mut cursor = class.walk();
    for child in class.children(&mut cursor) {
        if child.kind() == "base_clause"
            && let Some(name) = child.named_child(0)
        {
            parent = Some(resolve_class_name(source, &source[name.byte_range()]));
        }
    }

    let mut members = Vec::new();
    let body = class.child_by_field_name("body")?;
    let class_name = short.to_string();
    let entry = |name: &str, detail: String, at: Node| Entry {
        name: name.to_string(),
        detail,
        file: file.to_path_buf(),
        line: at.start_position().row as u32,
        character: at.start_position().column as u32,
    };
    let mut cursor = body.walk();
    for member in body.children(&mut cursor) {
        let doc = member
            .prev_sibling()
            .filter(|p| p.kind() == "comment")
            .map(|p| &source[p.byte_range()]);
        match member.kind() {
            "property_declaration"
                if has_modifier(member, source, "public")
                    && !has_modifier(member, source, "static") =>
            {
                let declared = member
                    .child_by_field_name("type")
                    .map(|t| source[t.byte_range()].to_string())
                    .or_else(|| doc.and_then(var_type));
                let mut inner = member.walk();
                for element in member.children(&mut inner) {
                    if element.kind() != "property_element" {
                        continue;
                    }
                    let Some(variable) = element.named_child(0) else {
                        continue;
                    };
                    let name = source[variable.byte_range()].trim_start_matches('$');
                    let summary = doc.map(first_doc_line).unwrap_or_default();
                    let mut detail = match &declared {
                        Some(t) => format!("{t} · {class_name}"),
                        None => class_name.clone(),
                    };
                    if !summary.is_empty() && !summary.starts_with('@') {
                        detail = format!("{detail} · {summary}");
                    }
                    members.push(entry(name, detail, variable));
                }
            }
            // Yii turns `setFoo($value)` into a writable property `foo`.
            "method_declaration"
                if has_modifier(member, source, "public")
                    && !has_modifier(member, source, "static") =>
            {
                let Some(name_node) = member.child_by_field_name("name") else {
                    continue;
                };
                let name = &source[name_node.byte_range()];
                let Some(rest) = name.strip_prefix("set") else {
                    continue;
                };
                let mut chars = rest.chars();
                let Some(first) = chars.next().filter(|c| c.is_ascii_uppercase()) else {
                    continue;
                };
                let property = format!("{}{}", first.to_ascii_lowercase(), chars.as_str());
                members.push(entry(
                    &property,
                    format!("{class_name}::{name}()"),
                    name_node,
                ));
            }
            _ => {}
        }
    }
    Some(ClassBody { parent, members })
}

/// The properties a configuration array may set on `fqcn`: its own first,
/// then each ancestor's. A name a child redeclares is listed once.
pub fn configurable_properties(root: &Path, fqcn: &str) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut current = Some(fqcn.trim_start_matches('\\').to_string());
    for _ in 0..MAX_DEPTH {
        let Some(class) = current.take() else {
            break;
        };
        if !visited.insert(class.clone()) {
            break;
        }
        let Some(file) = find_class_file(root, &class) else {
            break;
        };
        let Ok(source) = fs::read_to_string(&file) else {
            break;
        };
        let short = class.rsplit('\\').next().unwrap_or(&class);
        let Some(body) = read_class(&file, &source, short) else {
            break;
        };
        for member in body.members {
            if seen.insert(member.name.clone()) {
                out.push(member);
            }
        }
        current = body.parent;
    }
    out
}
