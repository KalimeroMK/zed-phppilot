//! Where the project refers to a named framework symbol: the data behind
//! find references, rename and the reference counts in code lenses.

use crate::framework::detect::PhpFramework;
use crate::framework::extra_index::project_source_files;
use crate::framework::symfony::{
    SymfonyCallAtCursor, detect_symfony_call_at_cursor, find_all_symfony_references_in_document,
};
use crate::framework::yii_common::{
    TranslationCursor, detect_translation_call_at_cursor, find_all_yii_t_calls,
};
use crate::framework::yii3::{
    TextRange, detect_yii3_url_generator_call, find_all_yii3_url_generator_calls,
};
use crate::index::ProjectIndex;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    SymfonyRoute,
    SymfonyTemplate,
    SymfonyTranslation,
    SymfonyParameter,
    Yii3Route,
    /// `Yii::t('category', 'message')`; the name is `category` + `\u{1f}` + `message`.
    YiiTranslation,
}

impl SymbolKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::SymfonyRoute | Self::Yii3Route => "route",
            Self::SymfonyTemplate => "template",
            Self::SymfonyTranslation | Self::YiiTranslation => "translation",
            Self::SymfonyParameter => "parameter",
        }
    }

    /// Renaming is offered only where every definition and usage is a plain
    /// name in a file we parse: routes. A template is renamed by moving its
    /// file, and a translation key lives in one catalogue per locale.
    pub fn renameable(self) -> bool {
        matches!(self, Self::SymfonyRoute | Self::Yii3Route)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub kind: SymbolKind,
    pub name: String,
    pub file: PathBuf,
    /// Range of the name itself, without quotes.
    pub range: TextRange,
}

fn yii_t_name(category: &str, message: &str) -> String {
    format!("{category}\u{1f}{message}")
}

fn usages_in_document(
    framework: Option<PhpFramework>,
    path: &Path,
    text: &str,
    out: &mut Vec<Usage>,
) {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let mut push = |kind, name: String, range: TextRange| {
        out.push(Usage {
            kind,
            name,
            file: path.to_path_buf(),
            range,
        });
    };

    if framework == Some(PhpFramework::Symfony) {
        for call in find_all_symfony_references_in_document(text, path) {
            match call {
                SymfonyCallAtCursor::Route { name, range, .. } => {
                    push(SymbolKind::SymfonyRoute, name, range)
                }
                SymfonyCallAtCursor::Template { name, range, .. } => {
                    push(SymbolKind::SymfonyTemplate, name, range)
                }
                SymfonyCallAtCursor::Translation { key, range, .. } => {
                    push(SymbolKind::SymfonyTranslation, key, range)
                }
                SymfonyCallAtCursor::Parameter { name, range, .. } => {
                    push(SymbolKind::SymfonyParameter, name, range)
                }
            }
        }
        return;
    }
    if ext != "php" {
        return;
    }
    if framework == Some(PhpFramework::Yii3) {
        for (name, range) in find_all_yii3_url_generator_calls(text) {
            push(SymbolKind::Yii3Route, name, range);
        }
    }
    if matches!(
        framework,
        Some(PhpFramework::Yii2) | Some(PhpFramework::Yii3)
    ) {
        for (category, message, range) in find_all_yii_t_calls(text) {
            push(
                SymbolKind::YiiTranslation,
                yii_t_name(&category, &message),
                range,
            );
        }
    }
}

/// Scans every PHP, Twig and YAML file of the project. Open buffers are read
/// from the editor, so unsaved edits are seen.
pub fn collect_usages(index: &ProjectIndex) -> Vec<Usage> {
    let mut out = Vec::new();
    if !matches!(
        index.framework,
        Some(PhpFramework::Symfony) | Some(PhpFramework::Yii2) | Some(PhpFramework::Yii3)
    ) {
        return out;
    }
    for path in project_source_files(&index.root) {
        if let Some(text) = index.get_document_text(&path) {
            usages_in_document(index.framework, &path, &text, &mut out);
        }
    }
    out
}

/// Where a symbol is defined, as the range of its name. Only routes have a
/// single definition site that can be edited in place.
pub fn definition_sites(index: &mut ProjectIndex, kind: SymbolKind, name: &str) -> Vec<Usage> {
    let mut sites = Vec::new();
    match kind {
        SymbolKind::SymfonyRoute => {
            for route in index.symfony_routes() {
                if route.name != name {
                    continue;
                }
                let Some(text) = index.get_document_text(&route.file_path) else {
                    continue;
                };
                if let Some(range) = name_literal_near(&text, route.range.start_line, name) {
                    sites.push(Usage {
                        kind,
                        name: name.to_string(),
                        file: route.file_path.clone(),
                        range,
                    });
                }
            }
        }
        SymbolKind::Yii3Route => {
            for route in index.yii3_routes() {
                if route.name != name {
                    continue;
                }
                let Some(text) = index.get_document_text(&route.file_path) else {
                    continue;
                };
                if let Some(range) = name_literal_near(&text, route.range.start_line, name) {
                    sites.push(Usage {
                        kind,
                        name: name.to_string(),
                        file: route.file_path.clone(),
                        range,
                    });
                }
            }
        }
        _ => {}
    }
    sites
}

/// Finds `name` as a quoted string, or as a YAML key, on `line` or within the
/// few lines after it (an attribute or a chained call can wrap).
fn name_literal_near(text: &str, line: u32, name: &str) -> Option<TextRange> {
    for (offset, line_str) in text.lines().skip(line as usize).take(8).enumerate() {
        let row = line + offset as u32;
        for quote in ['\'', '"'] {
            let needle = format!("{quote}{name}{quote}");
            if let Some(pos) = line_str.find(&needle) {
                return Some(TextRange {
                    start_line: row,
                    start_character: (pos + 1) as u32,
                    end_line: row,
                    end_character: (pos + 1 + name.len()) as u32,
                });
            }
        }
        if offset == 0
            && let Some(rest) = line_str.strip_prefix(name)
            && rest.starts_with(':')
        {
            return Some(TextRange {
                start_line: row,
                start_character: 0,
                end_line: row,
                end_character: name.len() as u32,
            });
        }
    }
    None
}

fn contains(range: &TextRange, line: u32, character: u32) -> bool {
    range.start_line == line
        && range.start_character <= character
        && character <= range.end_character
}

/// The symbol under the cursor: a usage, or the name in a route definition.
pub fn symbol_at(
    index: &mut ProjectIndex,
    path: &Path,
    text: &str,
    line: u32,
    character: u32,
) -> Option<(SymbolKind, String, TextRange)> {
    let framework = index.framework;
    if framework == Some(PhpFramework::Symfony)
        && let Some(call) = detect_symfony_call_at_cursor(text, path, line, character)
    {
        return Some(match call {
            SymfonyCallAtCursor::Route { name, range, .. } => {
                (SymbolKind::SymfonyRoute, name, range)
            }
            SymfonyCallAtCursor::Template { name, range, .. } => {
                (SymbolKind::SymfonyTemplate, name, range)
            }
            SymfonyCallAtCursor::Translation { key, range, .. } => {
                (SymbolKind::SymfonyTranslation, key, range)
            }
            SymfonyCallAtCursor::Parameter { name, range, .. } => {
                (SymbolKind::SymfonyParameter, name, range)
            }
        });
    }
    if framework == Some(PhpFramework::Yii3)
        && let Some(call) = detect_yii3_url_generator_call(text, line, character)
    {
        return Some((
            SymbolKind::Yii3Route,
            call.route_name,
            call.arg_content_range,
        ));
    }
    if matches!(
        framework,
        Some(PhpFramework::Yii2) | Some(PhpFramework::Yii3)
    ) && let Some(TranslationCursor::Yii2Message {
        category,
        message,
        range,
        ..
    }) = detect_translation_call_at_cursor(text, line, character)
    {
        return Some((
            SymbolKind::YiiTranslation,
            yii_t_name(&category, &message),
            range,
        ));
    }

    // A route definition in this file.
    let routes: Vec<(SymbolKind, String)> = match framework {
        Some(PhpFramework::Symfony) => index
            .symfony_routes()
            .into_iter()
            .filter(|r| r.file_path == path)
            .map(|r| (SymbolKind::SymfonyRoute, r.name))
            .collect(),
        Some(PhpFramework::Yii3) => index
            .yii3_routes()
            .into_iter()
            .filter(|r| r.file_path == path)
            .map(|r| (SymbolKind::Yii3Route, r.name))
            .collect(),
        _ => Vec::new(),
    };
    for (kind, name) in routes {
        for site in definition_sites(index, kind, &name) {
            if site.file == path && contains(&site.range, line, character) {
                return Some((kind, name, site.range));
            }
        }
    }
    None
}

/// Usages of one symbol, optionally with its definition sites.
pub fn references_to(
    index: &mut ProjectIndex,
    kind: SymbolKind,
    name: &str,
    include_definition: bool,
) -> Vec<Usage> {
    let mut found: Vec<Usage> = index
        .usages()
        .into_iter()
        .filter(|u| u.kind == kind && u.name == name)
        .collect();
    if include_definition {
        for site in definition_sites(index, kind, name) {
            if !found
                .iter()
                .any(|u| u.file == site.file && u.range == site.range)
            {
                found.push(site);
            }
        }
    }
    found
}

/// A route name may hold letters, digits and the separators frameworks use.
pub fn is_valid_route_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '/' | ':'))
}
