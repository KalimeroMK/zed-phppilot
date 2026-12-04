//! Document symbols for the things an outline of a framework file should
//! list: the routes a controller or route file defines, and Twig blocks.

use crate::framework::detect::PhpFramework;
use crate::framework::yii3::TextRange;
use crate::index::ProjectIndex;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutlineKind {
    Route,
    TwigBlock,
    TwigMacro,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub name: String,
    pub detail: String,
    pub kind: OutlineKind,
    pub range: TextRange,
}

fn line_range(line: u32, text: &str) -> TextRange {
    let len = text.lines().nth(line as usize).map_or(0, str::len) as u32;
    TextRange {
        start_line: line,
        start_character: 0,
        end_line: line,
        end_character: len,
    }
}

pub fn document_outline(index: &mut ProjectIndex, path: &Path, text: &str) -> Vec<OutlineItem> {
    let mut items: Vec<OutlineItem> = Vec::new();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");

    if ext == "twig" {
        for (idx, line) in text.lines().enumerate() {
            for (tag, kind) in [
                ("block", OutlineKind::TwigBlock),
                ("macro", OutlineKind::TwigMacro),
            ] {
                // `{% block x %}` and the whitespace-control form `{%- block x %}`.
                let Some(pos) = ["{% ", "{%- "].iter().find_map(|opener| {
                    let needle = format!("{opener}{tag} ");
                    line.find(&needle).map(|p| p + needle.len())
                }) else {
                    continue;
                };
                let name: String = line[pos..]
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    items.push(OutlineItem {
                        name,
                        detail: tag.to_string(),
                        kind,
                        range: line_range(idx as u32, text),
                    });
                }
            }
        }
        return items;
    }

    match index.framework {
        Some(PhpFramework::Symfony) => {
            for route in index.symfony_routes() {
                if route.file_path == path {
                    items.push(OutlineItem {
                        name: format!("{} {}", route.methods.join("|"), route.path),
                        detail: route.name,
                        kind: OutlineKind::Route,
                        range: line_range(route.range.start_line, text),
                    });
                }
            }
        }
        Some(PhpFramework::Yii3) => {
            for route in index.yii3_routes() {
                if route.file_path == path {
                    items.push(OutlineItem {
                        name: format!("{} {}", route.methods.join("|"), route.pattern),
                        detail: route.name,
                        kind: OutlineKind::Route,
                        range: line_range(route.range.start_line, text),
                    });
                }
            }
        }
        _ => {}
    }
    items.sort_by_key(|i| i.range.start_line);
    items
}
