use crate::framework::yii_common::{parse_php_tree, should_skip_dir};
use crate::framework::yii3::TextRange;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::Node;
use walkdir::WalkDir;

// ── 1. Symfony Routes (`#[Route]`, YAML, XML, PHP route config) ──────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymfonyRoute {
    pub name: String,
    pub path: String,
    pub methods: Vec<String>,
    pub controller_action: String,
    pub file_path: PathBuf,
    pub range: TextRange,
}

fn join_uri_paths(prefix: &str, sub: &str) -> String {
    let mut segs = Vec::new();
    for part in [prefix, sub] {
        for seg in part.trim_matches('/').split('/') {
            if !seg.is_empty() {
                segs.push(seg);
            }
        }
    }
    if segs.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", segs.join("/"))
    }
}

pub fn index_symfony_routes(project_root: &Path) -> Vec<SymfonyRoute> {
    let mut routes = Vec::new();

    // A. PHP `#[Route(...)]` attributes under `src/` and `config/routes*.php`
    for sub in ["src", "config"] {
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
            if let Ok(source) = fs::read_to_string(path) {
                if source.contains("Route") {
                    parse_php_route_attributes(&source, path, &mut routes);
                }
                if sub == "config"
                    && source.contains("RoutingConfigurator")
                    && source.contains("->add(")
                {
                    parse_php_routing_configurator(&source, path, &mut routes);
                }
            }
        }
    }

    // B. YAML routes (`config/routes.yaml` and `config/routes/**/*.yaml|yml`)
    let mut yaml_files = Vec::new();
    for root_yaml in ["config/routes.yaml", "config/routes.yml"] {
        let p = project_root.join(root_yaml);
        if p.is_file() {
            yaml_files.push(p);
        }
    }
    let routes_dir = project_root.join("config/routes");
    if routes_dir.is_dir() {
        for entry in WalkDir::new(&routes_dir)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let p = entry.path();
            if p.is_file()
                && let Some(ext) = p.extension().and_then(|e| e.to_str())
            {
                if matches!(ext, "yaml" | "yml") {
                    yaml_files.push(p.to_path_buf());
                } else if ext == "xml"
                    && let Ok(xml_src) = fs::read_to_string(p)
                {
                    parse_xml_routes(&xml_src, p, &mut routes);
                }
            }
        }
    }
    yaml_files.sort();
    yaml_files.dedup();
    for yp in yaml_files {
        if let Ok(yaml_src) = fs::read_to_string(&yp) {
            parse_yaml_routes(&yaml_src, &yp, &mut routes);
        }
    }

    routes
}

fn parse_route_attribute_args(args_text: &str) -> (String, String, Vec<String>) {
    let mut path_val = String::new();
    let mut name_val = String::new();
    let mut methods = Vec::new();

    // Named `path: '/...'` or first positional string literal
    if let Some(pos) = args_text.find("path:") {
        if let Some((lit, _)) = first_quoted_in(&args_text[(pos + 5)..]) {
            path_val = lit;
        }
    } else if let Some((lit, _)) = first_quoted_in(args_text.trim_start())
        && (args_text.trim_start().starts_with('\'') || args_text.trim_start().starts_with('"'))
    {
        path_val = lit;
    }

    if let Some(pos) = args_text.find("name:")
        && let Some((lit, _)) = first_quoted_in(&args_text[(pos + 5)..])
    {
        name_val = lit;
    }

    if let Some(pos) = args_text.find("methods:") {
        let after = args_text[(pos + 8)..].trim_start();
        if after.starts_with('[')
            && let Some(end_bracket) = after.find(']')
        {
            let inner = &after[1..end_bracket];
            let mut rem = inner;
            while let Some((m, consumed)) = first_quoted_in(rem) {
                methods.push(m.to_ascii_uppercase());
                rem = &rem[consumed..];
            }
        } else if let Some((m, _)) = first_quoted_in(after) {
            methods.push(m.to_ascii_uppercase());
        }
    }

    (path_val, name_val, methods)
}

fn first_quoted_in(s: &str) -> Option<(String, usize)> {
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
                    let val = s[(i + 1)..j].to_string();
                    return Some((val, j + 1));
                }
                j += 1;
            }
        }
    }
    None
}

pub fn parse_php_route_attributes(source: &str, file_path: &Path, routes: &mut Vec<SymfonyRoute>) {
    let Some(tree) = parse_php_tree(source) else {
        return;
    };
    walk_classes_for_routes(tree.root_node(), source, file_path, routes);
}

fn walk_classes_for_routes(
    node: Node,
    source: &str,
    file_path: &Path,
    routes: &mut Vec<SymfonyRoute>,
) {
    if node.kind() == "class_declaration" {
        let class_name = node
            .child_by_field_name("name")
            .map(|n| source[n.byte_range()].trim())
            .unwrap_or("Controller");

        let mut class_path_prefix = String::new();
        let mut class_name_prefix = String::new();
        for (p, n, _, _) in extract_route_attrs_on_node(node, source) {
            class_path_prefix = p;
            class_name_prefix = n;
        }

        if let Some(body) = node.child_by_field_name("body") {
            let mut bc = body.walk();
            for member in body.named_children(&mut bc) {
                if member.kind() == "method_declaration" {
                    let method_name = member
                        .child_by_field_name("name")
                        .map(|n| source[n.byte_range()].trim())
                        .unwrap_or("index");
                    for (p, n, meths, range) in extract_route_attrs_on_node(member, source) {
                        let full_name = format!("{class_name_prefix}{n}");
                        if full_name.is_empty() {
                            continue;
                        }
                        let full_path = join_uri_paths(&class_path_prefix, &p);
                        let methods = if meths.is_empty() {
                            vec!["ANY".to_string()]
                        } else {
                            meths
                        };
                        routes.push(SymfonyRoute {
                            name: full_name,
                            path: full_path,
                            methods,
                            controller_action: format!("{class_name}::{method_name}"),
                            file_path: file_path.to_path_buf(),
                            range,
                        });
                    }
                }
            }
        }
        return;
    }

    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        walk_classes_for_routes(child, source, file_path, routes);
    }
}

fn extract_route_attrs_on_node(
    node: Node,
    source: &str,
) -> Vec<(String, String, Vec<String>, TextRange)> {
    let mut results = Vec::new();
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        if child.kind() == "attribute_list" {
            let mut gl = child.walk();
            for group in child.named_children(&mut gl) {
                if group.kind() == "attribute_group" {
                    let mut al = group.walk();
                    for attr in group.named_children(&mut al) {
                        if attr.kind() == "attribute" {
                            let attr_text = &source[attr.byte_range()];
                            let attr_head = attr_text.split('(').next().unwrap_or(attr_text).trim();
                            if (attr_head == "Route" || attr_head.ends_with("\\Route"))
                                && let Some(open) = attr_text.find('(')
                                && let Some(close) = attr_text.rfind(')')
                                && close > open
                            {
                                let args_str = &attr_text[(open + 1)..close];
                                let (p, n, m) = parse_route_attribute_args(args_str);
                                results.push((p, n, m, TextRange::from_node(attr)));
                            }
                        }
                    }
                }
            }
        }
    }
    results
}

fn parse_php_routing_configurator(source: &str, file_path: &Path, routes: &mut Vec<SymfonyRoute>) {
    for (idx, line) in source.lines().enumerate() {
        if let Some(pos) = line.find("->add(") {
            let after = &line[(pos + 6)..];
            if let Some((name, consumed)) = first_quoted_in(after) {
                let rest = &after[consumed..];
                let path = first_quoted_in(rest)
                    .map(|(p, _)| p)
                    .unwrap_or_else(|| "/".to_string());
                routes.push(SymfonyRoute {
                    name,
                    path,
                    methods: vec!["ANY".to_string()],
                    controller_action: "RoutingConfigurator".to_string(),
                    file_path: file_path.to_path_buf(),
                    range: TextRange {
                        start_line: idx as u32,
                        start_character: pos as u32,
                        end_line: idx as u32,
                        end_character: line.len() as u32,
                    },
                });
            }
        }
    }
}

pub fn parse_yaml_routes(source: &str, file_path: &Path, routes: &mut Vec<SymfonyRoute>) {
    let mut cur_name: Option<String> = None;
    let mut cur_line: u32 = 0;
    let mut cur_path = String::new();
    let mut cur_ctrl = String::new();
    let mut cur_methods: Vec<String> = Vec::new();

    let flush = |name: &Option<String>,
                 line: u32,
                 path: &str,
                 ctrl: &str,
                 methods: &[String],
                 out: &mut Vec<SymfonyRoute>| {
        if let Some(rname) = name
            && !path.is_empty()
        {
            out.push(SymfonyRoute {
                name: rname.clone(),
                path: if path.starts_with('/') {
                    path.to_string()
                } else {
                    format!("/{path}")
                },
                methods: if methods.is_empty() {
                    vec!["ANY".to_string()]
                } else {
                    methods.to_vec()
                },
                controller_action: ctrl.rsplit('\\').next().unwrap_or(ctrl).to_string(),
                file_path: file_path.to_path_buf(),
                range: TextRange {
                    start_line: line,
                    start_character: 0,
                    end_line: line,
                    end_character: rname.len() as u32,
                },
            });
        }
    };

    for (idx, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let is_top_level = !line.starts_with(' ') && !line.starts_with('\t');
        if is_top_level && let Some(key) = trimmed.strip_suffix(':') {
            let key = key.trim();
            if key != "controllers" && key != "when@dev" && key != "when@test" {
                flush(
                    &cur_name,
                    cur_line,
                    &cur_path,
                    &cur_ctrl,
                    &cur_methods,
                    routes,
                );
                cur_name = Some(key.to_string());
                cur_line = idx as u32;
                cur_path.clear();
                cur_ctrl.clear();
                cur_methods.clear();
                continue;
            }
        }

        if cur_name.is_some()
            && let Some((k, v)) = trimmed.split_once(':')
        {
            let k = k.trim();
            let v = v.trim().trim_matches(['\'', '"']);
            match k {
                "path" => cur_path = v.to_string(),
                "controller" => cur_ctrl = v.to_string(),
                "methods" => {
                    let inner = v.trim_matches(['[', ']']);
                    cur_methods = inner
                        .split(',')
                        .map(|m| m.trim().trim_matches(['\'', '"']).to_ascii_uppercase())
                        .filter(|m| !m.is_empty())
                        .collect();
                }
                _ => {}
            }
        }
    }
    flush(
        &cur_name,
        cur_line,
        &cur_path,
        &cur_ctrl,
        &cur_methods,
        routes,
    );
}

fn parse_xml_routes(source: &str, file_path: &Path, routes: &mut Vec<SymfonyRoute>) {
    for (idx, line) in source.lines().enumerate() {
        if line.contains("<route ")
            && let Some(id_pos) = line.find("id=")
            && let Some((name, _)) = first_quoted_in(&line[(id_pos + 3)..])
        {
            let path = line
                .find("path=")
                .and_then(|p| first_quoted_in(&line[(p + 5)..]))
                .map(|(v, _)| v)
                .unwrap_or_else(|| "/".to_string());
            routes.push(SymfonyRoute {
                name: name.clone(),
                path,
                methods: vec!["ANY".to_string()],
                controller_action: "xml".to_string(),
                file_path: file_path.to_path_buf(),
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

// ── 2. Twig Templates (`render`, `{% include %}`, `{% extends %}`, `{% embed %}`) ─

pub fn resolve_symfony_template_candidates(
    template_arg: &str,
    project_root: &Path,
) -> Vec<PathBuf> {
    let trimmed = template_arg.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    if let Some(stripped) = trimmed.strip_prefix('@')
        && let Some((bundle, sub)) = stripped.split_once('/')
    {
        let bundle_dir = if bundle.ends_with("Bundle") {
            bundle.to_string()
        } else {
            format!("{bundle}Bundle")
        };
        candidates.push(
            project_root
                .join("templates")
                .join("bundles")
                .join(bundle_dir)
                .join(sub),
        );
        candidates.push(project_root.join("templates").join(sub));
    } else {
        candidates.push(project_root.join("templates").join(trimmed));
        candidates.push(project_root.join("app/Resources/views").join(trimmed));
    }
    candidates
}

pub fn list_symfony_templates(project_root: &Path) -> Vec<(String, PathBuf)> {
    let mut results = Vec::new();
    let templates_dir = project_root.join("templates");
    if !templates_dir.is_dir() {
        return results;
    }
    for entry in WalkDir::new(&templates_dir)
        .follow_links(false)
        .into_iter()
        .flatten()
    {
        let path = entry.path();
        if path.is_file()
            && let Some(fname) = path.file_name().and_then(|n| n.to_str())
            && fname.ends_with(".twig")
            && let Ok(rel) = path.strip_prefix(&templates_dir)
            && let Some(rel_str) = rel.to_str()
        {
            let name = rel_str.replace('\\', "/");
            results.push((name, path.to_path_buf()));
        }
    }
    results.sort_by(|a, b| a.0.cmp(&b.0));
    results
}

// ── 3. Symfony Translations (`translations/*.yaml|xlf|php`) ──────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymfonyTranslationEntry {
    pub key: String,
    pub value: String,
    pub domain: String,
    pub locale: String,
    pub file_path: PathBuf,
    pub range: TextRange,
}

pub fn index_symfony_translations(project_root: &Path) -> Vec<SymfonyTranslationEntry> {
    let mut entries = Vec::new();
    let trans_dir = project_root.join("translations");
    if !trans_dir.is_dir() {
        return entries;
    }

    for entry in WalkDir::new(&trans_dir)
        .follow_links(false)
        .into_iter()
        .flatten()
    {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let parts: Vec<&str> = fname.split('.').collect();
        let (domain, locale, ext) = if parts.len() >= 3 {
            (
                parts[0].trim_end_matches("+intl-icu").to_string(),
                parts[parts.len() - 2].to_string(),
                parts[parts.len() - 1],
            )
        } else {
            continue;
        };

        let Ok(source) = fs::read_to_string(path) else {
            continue;
        };

        match ext {
            "yaml" | "yml" => {
                parse_yaml_translations(&source, &domain, &locale, path, &mut entries);
            }
            "xlf" | "xliff" => {
                parse_xliff_translations(&source, &domain, &locale, path, &mut entries);
            }
            "php" => {
                parse_php_translations(&source, &domain, &locale, path, &mut entries);
            }
            _ => {}
        }
    }

    entries
}

fn parse_yaml_translations(
    source: &str,
    domain: &str,
    locale: &str,
    file_path: &Path,
    out: &mut Vec<SymfonyTranslationEntry>,
) {
    let mut key_stack: Vec<(usize, String)> = Vec::new();
    for (idx, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.bytes().take_while(|b| *b == b' ').count();
        let Some((raw_k, raw_v)) = trimmed.split_once(':') else {
            continue;
        };
        let k = raw_k.trim().trim_matches(['\'', '"']).to_string();
        let v = raw_v.trim().trim_matches(['\'', '"']).to_string();

        while let Some((prev_indent, _)) = key_stack.last() {
            if *prev_indent >= indent {
                key_stack.pop();
            } else {
                break;
            }
        }

        if v.is_empty() {
            key_stack.push((indent, k));
        } else {
            let mut full_parts: Vec<&str> = key_stack.iter().map(|(_, s)| s.as_str()).collect();
            full_parts.push(&k);
            let full_key = full_parts.join(".");
            out.push(SymfonyTranslationEntry {
                key: full_key,
                value: v,
                domain: domain.to_string(),
                locale: locale.to_string(),
                file_path: file_path.to_path_buf(),
                range: TextRange {
                    start_line: idx as u32,
                    start_character: indent as u32,
                    end_line: idx as u32,
                    end_character: (indent + raw_k.len()) as u32,
                },
            });
        }
    }
}

fn parse_xliff_translations(
    source: &str,
    domain: &str,
    locale: &str,
    file_path: &Path,
    out: &mut Vec<SymfonyTranslationEntry>,
) {
    for (idx, line) in source.lines().enumerate() {
        if let Some(start) = line.find("<source>")
            && let Some(end) = line.find("</source>")
            && end > start + 8
        {
            let key = line[(start + 8)..end].trim().to_string();
            out.push(SymfonyTranslationEntry {
                key,
                value: String::new(),
                domain: domain.to_string(),
                locale: locale.to_string(),
                file_path: file_path.to_path_buf(),
                range: TextRange {
                    start_line: idx as u32,
                    start_character: (start + 8) as u32,
                    end_line: idx as u32,
                    end_character: end as u32,
                },
            });
        }
    }
}

fn parse_php_translations(
    source: &str,
    domain: &str,
    locale: &str,
    file_path: &Path,
    out: &mut Vec<SymfonyTranslationEntry>,
) {
    for (idx, line) in source.lines().enumerate() {
        if let Some((lhs, rhs)) = line.split_once("=>")
            && let Some((k, _)) = first_quoted_in(lhs)
        {
            let v = first_quoted_in(rhs).map(|(val, _)| val).unwrap_or_default();
            out.push(SymfonyTranslationEntry {
                key: k,
                value: v,
                domain: domain.to_string(),
                locale: locale.to_string(),
                file_path: file_path.to_path_buf(),
                range: TextRange {
                    start_line: idx as u32,
                    start_character: 0,
                    end_line: idx as u32,
                    end_character: lhs.len() as u32,
                },
            });
        }
    }
}

// ── 4. Symfony Container Parameters (`config/services.yaml`, `config/packages/*.yaml`) ─

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymfonyParameter {
    pub name: String,
    pub value: String,
    pub file_path: PathBuf,
    pub range: TextRange,
}

pub fn index_symfony_parameters(project_root: &Path) -> BTreeMap<String, SymfonyParameter> {
    let mut params = BTreeMap::new();
    let mut yaml_files = Vec::new();
    for base in ["config/services.yaml", "config/services.yml"] {
        let p = project_root.join(base);
        if p.is_file() {
            yaml_files.push(p);
        }
    }
    let pkg_dir = project_root.join("config/packages");
    if pkg_dir.is_dir() {
        for entry in WalkDir::new(&pkg_dir)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let p = entry.path();
            if p.is_file()
                && let Some(ext) = p.extension().and_then(|e| e.to_str())
                && matches!(ext, "yaml" | "yml")
            {
                yaml_files.push(p.to_path_buf());
            }
        }
    }

    for yp in yaml_files {
        if let Ok(source) = fs::read_to_string(&yp) {
            parse_yaml_parameters(&source, &yp, &mut params);
        }
    }
    params
}

fn parse_yaml_parameters(
    source: &str,
    file_path: &Path,
    out: &mut BTreeMap<String, SymfonyParameter>,
) {
    let mut in_parameters = false;
    let mut params_indent = 0usize;

    for (idx, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.bytes().take_while(|b| *b == b' ').count();

        if trimmed == "parameters:" {
            in_parameters = true;
            params_indent = indent;
            continue;
        }

        if in_parameters {
            if indent <= params_indent {
                in_parameters = false;
                continue;
            }
            if let Some((raw_k, raw_v)) = trimmed.split_once(':') {
                let k = raw_k.trim().trim_matches(['\'', '"']).to_string();
                let v = raw_v.trim().trim_matches(['\'', '"']).to_string();
                if !k.is_empty() {
                    out.insert(
                        k.clone(),
                        SymfonyParameter {
                            name: k,
                            value: v,
                            file_path: file_path.to_path_buf(),
                            range: TextRange {
                                start_line: idx as u32,
                                start_character: indent as u32,
                                end_line: idx as u32,
                                end_character: (indent + raw_k.len()) as u32,
                            },
                        },
                    );
                }
            }
        }
    }
}

// ── 5. Doctrine Entity ↔ Repository (`#[ORM\Entity(repositoryClass: ...)]`) ──

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctrineEntityRepoPair {
    pub entity_class: String,
    pub entity_file: PathBuf,
    pub entity_range: TextRange,
    pub repository_class: String,
    pub repository_file: PathBuf,
    pub repository_range: TextRange,
}

pub fn index_doctrine_entity_repositories(project_root: &Path) -> Vec<DoctrineEntityRepoPair> {
    let mut classes: BTreeMap<String, (PathBuf, TextRange, String)> = BTreeMap::new();
    let src_dir = project_root.join("src");
    if !src_dir.is_dir() {
        return Vec::new();
    }

    for entry in WalkDir::new(&src_dir)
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
        let Some(tree) = parse_php_tree(&source) else {
            continue;
        };
        let mut c = tree.root_node().walk();
        for child in tree.root_node().named_children(&mut c) {
            if child.kind() == "class_declaration"
                && let Some(name_node) = child.child_by_field_name("name")
            {
                let cname = source[name_node.byte_range()].trim().to_string();
                classes.insert(
                    cname,
                    (
                        path.to_path_buf(),
                        TextRange::from_node(name_node),
                        source.clone(),
                    ),
                );
            }
        }
    }

    let mut pairs = Vec::new();
    for (entity_name, (entity_file, entity_range, source)) in &classes {
        if let Some(pos) = source.find("repositoryClass") {
            let after = &source[pos..];
            if let Some(class_idx) = after.find("::class") {
                let before_class = &after[..class_idx];
                let token: String = before_class
                    .chars()
                    .rev()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '\\')
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                let repo_short = token.rsplit('\\').next().unwrap_or(&token).trim();
                if let Some((repo_file, repo_range, _)) = classes.get(repo_short) {
                    pairs.push(DoctrineEntityRepoPair {
                        entity_class: entity_name.clone(),
                        entity_file: entity_file.clone(),
                        entity_range: entity_range.clone(),
                        repository_class: repo_short.to_string(),
                        repository_file: repo_file.clone(),
                        repository_range: repo_range.clone(),
                    });
                }
            }
        }
    }

    pairs
}

// ── 6. Console Commands (`#[AsCommand(name: '...')]`) ────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymfonyConsoleCommand {
    pub name: String,
    pub description: Option<String>,
    pub class_name: String,
    pub file_path: PathBuf,
    pub range: TextRange,
}

pub fn index_symfony_commands(project_root: &Path) -> Vec<SymfonyConsoleCommand> {
    let mut commands = Vec::new();
    let src_dir = project_root.join("src");
    if !src_dir.is_dir() {
        return commands;
    }

    for entry in WalkDir::new(&src_dir)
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
        if !source.contains("AsCommand") {
            continue;
        }
        let Some(tree) = parse_php_tree(&source) else {
            continue;
        };
        extract_as_command_classes(tree.root_node(), &source, path, &mut commands);
    }

    commands.sort_by(|a, b| a.name.cmp(&b.name));
    commands
}

fn extract_as_command_classes(
    node: Node,
    source: &str,
    file_path: &Path,
    out: &mut Vec<SymfonyConsoleCommand>,
) {
    if node.kind() == "class_declaration" {
        let class_name = node
            .child_by_field_name("name")
            .map(|n| source[n.byte_range()].trim().to_string())
            .unwrap_or_default();

        let mut c = node.walk();
        for child in node.named_children(&mut c) {
            if child.kind() == "attribute_list" {
                let mut gl = child.walk();
                for group in child.named_children(&mut gl) {
                    if group.kind() == "attribute_group" {
                        let mut al = group.walk();
                        for attr in group.named_children(&mut al) {
                            if attr.kind() == "attribute" {
                                let attr_text = &source[attr.byte_range()];
                                let attr_head =
                                    attr_text.split('(').next().unwrap_or(attr_text).trim();
                                if (attr_head == "AsCommand" || attr_head.ends_with("\\AsCommand"))
                                    && let Some(open) = attr_text.find('(')
                                    && let Some(close) = attr_text.rfind(')')
                                    && close > open
                                {
                                    let args_str = &attr_text[(open + 1)..close];
                                    let cmd_name = if let Some(pos) = args_str.find("name:") {
                                        first_quoted_in(&args_str[(pos + 5)..]).map(|(s, _)| s)
                                    } else {
                                        first_quoted_in(args_str).map(|(s, _)| s)
                                    };
                                    let desc = args_str
                                        .find("description:")
                                        .and_then(|p| first_quoted_in(&args_str[(p + 12)..]))
                                        .map(|(s, _)| s);
                                    if let Some(name) = cmd_name {
                                        out.push(SymfonyConsoleCommand {
                                            name,
                                            description: desc,
                                            class_name: class_name.clone(),
                                            file_path: file_path.to_path_buf(),
                                            range: TextRange::from_node(attr),
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        return;
    }

    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        extract_as_command_classes(child, source, file_path, out);
    }
}

// ── 7. Symfony Cursor & Call Detectors (PHP, Twig, YAML) ─────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SymfonyCallAtCursor {
    Route {
        name: String,
        prefix: String,
        range: TextRange,
    },
    Template {
        name: String,
        prefix: String,
        range: TextRange,
    },
    Translation {
        key: String,
        prefix: String,
        range: TextRange,
    },
    Parameter {
        name: String,
        prefix: String,
        range: TextRange,
    },
}

pub fn detect_symfony_call_at_cursor(
    source: &str,
    file_path: &Path,
    line: u32,
    character: u32,
) -> Option<SymfonyCallAtCursor> {
    let ext = file_path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let line_str = source.lines().nth(line as usize)?;

    // 1. YAML files: `%param_name%`
    if matches!(ext, "yaml" | "yml") {
        return detect_yaml_percent_param(line_str, line, character);
    }

    // 2. Twig files (`.twig`): `path('x')`, `url('x')`, `{% extends/include/embed 'x.html.twig' %}`, `include('x')`, `'key'|trans`
    if ext == "twig" {
        return detect_twig_call_on_line(line_str, line, character);
    }

    // 3. PHP files: `$this->render('x.html.twig')`, `renderView`, `redirectToRoute`, `generateUrl`, `getParameter`, `hasParameter`, `trans`
    detect_php_symfony_call(line_str, line, character)
}

fn quoted_span_at_column(
    line_str: &str,
    line: u32,
    character: u32,
) -> Option<(String, String, TextRange)> {
    let bytes = line_str.as_bytes();
    let col = (character as usize).min(bytes.len());
    let mut best: Option<(usize, usize)> = None;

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
                    if i < col && col <= j {
                        let span_len = j - i;
                        if best.is_none_or(|(bi, bj)| span_len < (bj - bi)) {
                            best = Some((i, j));
                        }
                    }
                    break;
                }
                j += 1;
            }
        }
    }

    let (i, j) = best?;
    let value = line_str[(i + 1)..j].to_string();
    let prefix_end = col.min(j);
    let prefix = line_str[(i + 1)..prefix_end].to_string();
    Some((
        value,
        prefix,
        TextRange {
            start_line: line,
            start_character: (i + 1) as u32,
            end_line: line,
            end_character: j as u32,
        },
    ))
}

fn detect_yaml_percent_param(
    line_str: &str,
    line: u32,
    character: u32,
) -> Option<SymfonyCallAtCursor> {
    let bytes = line_str.as_bytes();
    let col = (character as usize).min(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != b'%' && !bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'%' && j > i + 1 {
                if i < col && col <= j {
                    let name = line_str[(i + 1)..j].to_string();
                    let prefix = line_str[(i + 1)..col.min(j)].to_string();
                    return Some(SymfonyCallAtCursor::Parameter {
                        name,
                        prefix,
                        range: TextRange {
                            start_line: line,
                            start_character: (i + 1) as u32,
                            end_line: line,
                            end_character: j as u32,
                        },
                    });
                }
                i = j;
            }
        }
        i += 1;
    }
    None
}

fn detect_twig_call_on_line(
    line_str: &str,
    line: u32,
    character: u32,
) -> Option<SymfonyCallAtCursor> {
    let (value, prefix, range) = quoted_span_at_column(line_str, line, character)?;
    let quote_open = (range.start_character as usize).saturating_sub(1);
    let before = line_str[..quote_open].trim_end();
    let after = line_str[(range.end_character as usize + 1).min(line_str.len())..].trim_start();

    // `'msg'|trans` filter
    if after.starts_with("|trans") || after.starts_with("| trans") {
        return Some(SymfonyCallAtCursor::Translation {
            key: value,
            prefix,
            range,
        });
    }

    // `{% extends '...' %}`, `{% include '...' %}`, `{% embed '...' %}`, `{% from '...' %}`
    for tag in ["extends", "include", "embed", "import", "from"] {
        if before.ends_with(tag) {
            return Some(SymfonyCallAtCursor::Template {
                name: value,
                prefix,
                range,
            });
        }
    }

    // `path('route')`, `url('route')`, `include('template.html.twig')`, `trans('id')`
    if let Some(before_paren) = before.strip_suffix('(') {
        let fn_name: String = before_paren
            .trim_end()
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        match fn_name.as_str() {
            "path" | "url" => {
                return Some(SymfonyCallAtCursor::Route {
                    name: value,
                    prefix,
                    range,
                });
            }
            "include" => {
                return Some(SymfonyCallAtCursor::Template {
                    name: value,
                    prefix,
                    range,
                });
            }
            "trans" => {
                return Some(SymfonyCallAtCursor::Translation {
                    key: value,
                    prefix,
                    range,
                });
            }
            _ => {}
        }
    }

    None
}

fn detect_php_symfony_call(
    line_str: &str,
    line: u32,
    character: u32,
) -> Option<SymfonyCallAtCursor> {
    let (value, prefix, range) = quoted_span_at_column(line_str, line, character)?;
    let quote_open = (range.start_character as usize).saturating_sub(1);
    let before = line_str[..quote_open].trim_end();
    let before_paren = before.strip_suffix('(')?.trim_end();

    // A literal followed by `.` is only one piece of a concatenated name
    // (`'blog/index.' . $format . '.twig'`); it cannot be resolved statically.
    let after_quote = line_str
        .get((range.end_character as usize + 1)..)
        .unwrap_or("")
        .trim_start();
    if after_quote.starts_with('.') {
        return None;
    }

    let fn_name: String = before_paren
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect::<String>()
        .chars()
        .rev()
        .collect();

    match fn_name.as_str() {
        "redirectToRoute" | "generateUrl" => Some(SymfonyCallAtCursor::Route {
            name: value,
            prefix,
            range,
        }),
        "render" | "renderView"
            if value.ends_with(".twig") || before_paren.contains("->render") =>
        {
            Some(SymfonyCallAtCursor::Template {
                name: value,
                prefix,
                range,
            })
        }
        "getParameter" | "hasParameter" => Some(SymfonyCallAtCursor::Parameter {
            name: value,
            prefix,
            range,
        }),
        "trans" => Some(SymfonyCallAtCursor::Translation {
            key: value,
            prefix,
            range,
        }),
        _ => None,
    }
}

pub fn find_all_symfony_references_in_document(
    source: &str,
    file_path: &Path,
) -> Vec<SymfonyCallAtCursor> {
    let mut results = Vec::new();
    for (line_idx, line_str) in source.lines().enumerate() {
        let bytes = line_str.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let q = bytes[i];
            if q == b'\'' || q == b'"' {
                let probe_col = (i + 1) as u32;
                if let Some(call) =
                    detect_symfony_call_at_cursor(source, file_path, line_idx as u32, probe_col)
                {
                    let end_col = call_range_end(&call) as usize;
                    results.push(call);
                    i = end_col + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    results
}

fn call_range_end(call: &SymfonyCallAtCursor) -> u32 {
    match call {
        SymfonyCallAtCursor::Route { range, .. }
        | SymfonyCallAtCursor::Template { range, .. }
        | SymfonyCallAtCursor::Translation { range, .. }
        | SymfonyCallAtCursor::Parameter { range, .. } => range.end_character,
    }
}
