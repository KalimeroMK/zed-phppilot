use anyhow::{Context, Result, anyhow};
use serde_json::Value;
use std::ops::Range;
use tree_sitter::{Node, Parser};

fn parse_tree(text: &str) -> Result<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_json::LANGUAGE.into())
        .context("failed to load tree-sitter-json grammar")?;
    parser
        .parse(text, None)
        .ok_or_else(|| anyhow!("failed to parse JSONC text"))
}

pub fn parse_jsonc(text: &str) -> Result<Value> {
    if text.trim().is_empty() {
        return Ok(serde_json::json!({}));
    }
    let tree = parse_tree(text)?;
    let mut comment_ranges = Vec::new();
    collect_comments(tree.root_node(), &mut comment_ranges);

    let mut stripped = text.as_bytes().to_vec();
    for range in comment_ranges {
        for b in &mut stripped[range] {
            if *b != b'\n' && *b != b'\r' {
                *b = b' ';
            }
        }
    }

    strip_trailing_commas(&mut stripped);
    let cleaned = String::from_utf8(stripped).context("invalid UTF-8 in JSONC")?;
    if cleaned.trim().is_empty() {
        return Ok(serde_json::json!({}));
    }
    serde_json::from_str(&cleaned).context("failed to deserialize cleaned JSONC")
}

fn collect_comments(node: Node, out: &mut Vec<Range<usize>>) {
    if node.kind() == "comment" {
        out.push(node.byte_range());
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_comments(child, out);
    }
}

fn strip_trailing_commas(bytes: &mut [u8]) {
    let mut in_string = false;
    let mut escaped = false;
    let mut last_comma: Option<usize> = None;

    for i in 0..bytes.len() {
        let b = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => {
                in_string = true;
                last_comma = None;
            }
            b',' => {
                last_comma = Some(i);
            }
            b'}' | b']' => {
                if let Some(comma_idx) = last_comma.take() {
                    bytes[comma_idx] = b' ';
                }
            }
            b' ' | b'\t' | b'\r' | b'\n' => {}
            _ => {
                last_comma = None;
            }
        }
    }
}

fn find_root_object(root: Node) -> Option<Node> {
    if root.kind() == "object" {
        return Some(root);
    }
    let mut cursor = root.walk();
    root.named_children(&mut cursor)
        .find(|child| child.kind() == "object")
}

fn find_pair_in_object<'a>(
    object_node: Node<'a>,
    text: &str,
    key: &str,
) -> Option<(Node<'a>, Node<'a>)> {
    let expected_key = serde_json::to_string(key).ok()?;
    let mut cursor = object_node.walk();
    for child in object_node.named_children(&mut cursor) {
        if child.kind() == "pair"
            && let Some(key_node) = child.child_by_field_name("key")
            && text.get(key_node.byte_range()) == Some(expected_key.as_str())
            && let Some(val_node) = child.child_by_field_name("value")
        {
            return Some((child, val_node));
        }
    }
    None
}

fn format_value_with_indent(value: &Value, base_indent: usize, indent_step: usize) -> String {
    let pretty = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".to_string());
    let lines: Vec<&str> = pretty.lines().collect();
    if lines.len() <= 1 {
        return pretty;
    }
    let mut out = String::new();
    let pad = " ".repeat(base_indent);
    for (idx, line) in lines.iter().enumerate() {
        if idx == 0 {
            out.push_str(line);
        } else {
            out.push('\n');
            // serde_json::to_string_pretty uses 2 spaces per level; rescale if indent_step != 2
            let leading_spaces = line.bytes().take_while(|b| *b == b' ').count();
            let depth = leading_spaces / 2;
            let rest = &line[leading_spaces..];
            out.push_str(&pad);
            out.push_str(&" ".repeat(depth * indent_step));
            out.push_str(rest);
        }
    }
    out
}

pub fn set_jsonc_value(
    text: &str,
    key_path: &[&str],
    new_value: &Value,
    indent_step: usize,
) -> Result<String> {
    if key_path.is_empty() {
        return Ok(serde_json::to_string_pretty(new_value)? + "\n");
    }

    if text.trim().is_empty() {
        let mut current = new_value.clone();
        for key in key_path.iter().rev() {
            let mut map = serde_json::Map::new();
            map.insert((*key).to_string(), current);
            current = Value::Object(map);
        }
        return Ok(format_value_with_indent(&current, 0, indent_step) + "\n");
    }

    let tree = parse_tree(text)?;
    let Some(mut obj_node) = find_root_object(tree.root_node()) else {
        let mut current = new_value.clone();
        for key in key_path.iter().rev() {
            let mut map = serde_json::Map::new();
            map.insert((*key).to_string(), current);
            current = Value::Object(map);
        }
        return Ok(format_value_with_indent(&current, 0, indent_step) + "\n");
    };

    let mut matched_depth = 0;
    let mut target_value_node: Option<Node> = None;

    for (idx, key) in key_path.iter().enumerate() {
        if let Some((_pair, val_node)) = find_pair_in_object(obj_node, text, key) {
            matched_depth = idx + 1;
            if matched_depth == key_path.len() {
                target_value_node = Some(val_node);
                break;
            }
            if val_node.kind() == "object" {
                obj_node = val_node;
            } else {
                target_value_node = Some(val_node);
                break;
            }
        } else {
            break;
        }
    }

    // Full path exists or hits a non-object value node at `matched_depth`
    if let Some(val_node) = target_value_node {
        let replacement_value = if matched_depth == key_path.len() {
            new_value.clone()
        } else {
            let mut nested = new_value.clone();
            for key in key_path[matched_depth..].iter().rev() {
                let mut map = serde_json::Map::new();
                map.insert((*key).to_string(), nested);
                nested = Value::Object(map);
            }
            nested
        };

        if let Ok(existing_parsed) = parse_jsonc(&text[val_node.byte_range()])
            && existing_parsed == replacement_value
        {
            return Ok(text.to_string());
        }

        let base_indent = matched_depth * indent_step;
        let formatted = format_value_with_indent(&replacement_value, base_indent, indent_step);
        let mut updated = text.to_string();
        updated.replace_range(val_node.byte_range(), &formatted);
        return Ok(updated);
    }

    // Insert missing suffix `key_path[matched_depth..]` into `obj_node`
    let insert_key = key_path[matched_depth];
    let mut insert_val = new_value.clone();
    for key in key_path[(matched_depth + 1)..].iter().rev() {
        let mut map = serde_json::Map::new();
        map.insert((*key).to_string(), insert_val);
        insert_val = Value::Object(map);
    }

    let pair_indent = (matched_depth + 1) * indent_step;
    let obj_closing_indent = matched_depth * indent_step;
    let formatted_key = serde_json::to_string(insert_key)?;
    let formatted_val = format_value_with_indent(&insert_val, pair_indent, indent_step);
    let pair_str = format!(
        "{}{}: {}",
        " ".repeat(pair_indent),
        formatted_key,
        formatted_val
    );

    // Check if obj_node has existing pairs
    let mut cursor = obj_node.walk();
    let last_pair = obj_node
        .named_children(&mut cursor)
        .filter(|c| c.kind() == "pair")
        .last();

    let mut updated = text.to_string();
    if let Some(last_pair_node) = last_pair {
        let pair_end = last_pair_node.end_byte();
        let obj_end = obj_node.end_byte();
        let between = &text[pair_end..(obj_end - 1)];
        let has_trailing_comma = between.trim_start().starts_with(',');

        // Place comma right after `last_pair_node` if not already present,
        // and insert new pair right before the closing `}` of `obj_node` so any trailing comments stay intact.
        let closing_brace_pos = obj_end - 1;
        let before_brace = &text[pair_end..closing_brace_pos];
        let needs_newline_before_pair = !before_brace.ends_with('\n');
        let line_prefix = if needs_newline_before_pair { "\n" } else { "" };
        // Trim trailing horizontal spaces right before `}`
        let trim_back = before_brace
            .bytes()
            .rev()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
        let insert_pos = closing_brace_pos - trim_back;

        let suffix_insertion = format!(
            "{line_prefix}{pair_str}\n{}",
            " ".repeat(obj_closing_indent)
        );
        updated.replace_range(insert_pos..closing_brace_pos, &suffix_insertion);
        if !has_trailing_comma {
            updated.insert(pair_end, ',');
        }
    } else {
        // Object has no pairs (may still contain comments inside `{ ... }`)
        let closing_brace_pos = obj_node.end_byte() - 1;
        let inner = &text[(obj_node.start_byte() + 1)..closing_brace_pos];
        if inner.trim().is_empty() {
            let replacement = format!("{{\n{pair_str}\n{}}}", " ".repeat(obj_closing_indent));
            updated.replace_range(obj_node.byte_range(), &replacement);
        } else {
            let trim_back = inner
                .bytes()
                .rev()
                .take_while(|b| *b == b' ' || *b == b'\t')
                .count();
            let insert_pos = closing_brace_pos - trim_back;
            let prefix_nl = if inner[..(inner.len() - trim_back)].ends_with('\n') {
                ""
            } else {
                "\n"
            };
            let insertion = format!("{prefix_nl}{pair_str}\n{}", " ".repeat(obj_closing_indent));
            updated.replace_range(insert_pos..closing_brace_pos, &insertion);
        }
    }

    Ok(updated)
}

pub fn simple_line_diff(old: &str, new: &str) -> String {
    if old == new {
        return String::new();
    }
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut out = String::new();
    for line in &old_lines {
        if !new_lines.contains(line) {
            out.push_str("- ");
            out.push_str(line);
            out.push('\n');
        }
    }
    for line in &new_lines {
        if !old_lines.contains(line) {
            out.push_str("+ ");
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_parse_jsonc_with_comments_and_trailing_commas() {
        let input = r#"{
  // User theme comment
  "theme": "One Dark",
  /* Multi-line block comment */
  "auto_install_extensions": {
    "html": true,
    "dockerfile": false,
  },
}"#;
        let val = parse_jsonc(input).unwrap();
        assert_eq!(val["theme"], "One Dark");
        assert_eq!(val["auto_install_extensions"]["html"], true);
        assert_eq!(val["auto_install_extensions"]["dockerfile"], false);
    }

    #[test]
    fn test_set_jsonc_value_preserves_comments_and_formatting() {
        let input = r#"{
  // Keep this top comment!
  "theme": "One Dark",
  "auto_install_extensions": {
    // Keep this inner comment too!
    "dockerfile": false
  }
}
"#;
        let updated =
            set_jsonc_value(input, &["auto_install_extensions", "php"], &json!(true), 2).unwrap();

        assert!(updated.contains("// Keep this top comment!"));
        assert!(updated.contains("// Keep this inner comment too!"));
        let parsed = parse_jsonc(&updated).unwrap();
        assert_eq!(parsed["theme"], "One Dark");
        assert_eq!(parsed["auto_install_extensions"]["dockerfile"], false);
        assert_eq!(parsed["auto_install_extensions"]["php"], true);

        // Second call with identical value must be a no-op
        let updated_again = set_jsonc_value(
            &updated,
            &["auto_install_extensions", "php"],
            &json!(true),
            2,
        )
        .unwrap();
        assert_eq!(updated, updated_again);
    }
}
