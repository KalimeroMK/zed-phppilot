//! Small text helpers shared by the string-literal resolvers.

use crate::framework::yii3::TextRange;

/// A quoted string literal on one line, and the cursor's place in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quoted {
    pub value: String,
    /// The part of the value left of the cursor.
    pub prefix: String,
    /// Range of the value, without the quotes.
    pub range: TextRange,
    /// Byte offset in the whole text of the opening quote.
    pub open_offset: usize,
}

/// Byte offset of `(line, column)` in `text`.
pub fn offset_of(text: &str, line: u32, column: u32) -> usize {
    let mut offset = 0;
    for (idx, l) in text.split_inclusive('\n').enumerate() {
        if idx as u32 == line {
            return offset + (column as usize).min(l.trim_end_matches(['\n', '\r']).len());
        }
        offset += l.len();
    }
    text.len()
}

pub fn line_at(text: &str, line: u32) -> &str {
    text.lines().nth(line as usize).unwrap_or("")
}

/// The innermost quoted literal on `line` that contains `column`.
pub fn quoted_at(text: &str, line: u32, column: u32) -> Option<Quoted> {
    let line_str = line_at(text, line);
    let bytes = line_str.as_bytes();
    let col = (column as usize).min(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let q = bytes[i];
        if q == b'\'' || q == b'"' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != q {
                if bytes[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            let end = j.min(bytes.len());
            if i < col && col <= end {
                let value = line_str.get((i + 1)..end)?.to_string();
                let prefix = line_str.get((i + 1)..col.max(i + 1))?.to_string();
                return Some(Quoted {
                    value,
                    prefix,
                    range: TextRange {
                        start_line: line,
                        start_character: (i + 1) as u32,
                        end_line: line,
                        end_character: end as u32,
                    },
                    open_offset: offset_of(text, line, i as u32),
                });
            }
            i = end + 1;
            continue;
        }
        i += 1;
    }
    None
}

/// The run of characters accepted by `allowed` around `column`, for unquoted
/// tokens such as a YAML service id or class name.
pub fn token_at(
    text: &str,
    line: u32,
    column: u32,
    allowed: impl Fn(char) -> bool,
) -> Option<(String, String, TextRange)> {
    let line_str = line_at(text, line);
    let col = (column as usize).min(line_str.len());
    if !line_str.is_char_boundary(col) {
        return None;
    }
    let start = line_str[..col]
        .char_indices()
        .rev()
        .take_while(|(_, c)| allowed(*c))
        .last()
        .map_or(col, |(i, _)| i);
    let end = col
        + line_str[col..]
            .char_indices()
            .take_while(|(_, c)| allowed(*c))
            .last()
            .map_or(0, |(i, c)| i + c.len_utf8());
    if start == end {
        return None;
    }
    Some((
        line_str[start..end].to_string(),
        line_str[start..col].to_string(),
        TextRange {
            start_line: line,
            start_character: start as u32,
            end_line: line,
            end_character: end as u32,
        },
    ))
}

/// The call whose argument list contains a position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnclosingCall {
    /// Method or function name, e.g. `findBy`.
    pub name: String,
    /// The expression the method is called on, e.g. `$this->postRepository`
    /// or `Post::find()->where(['a' => 1])`. Empty for a plain function.
    pub receiver: String,
    /// The argument text between the opening `(` and the position.
    pub args_before: String,
}

fn is_ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Walks left from `offset` to the nearest unclosed `(` and reads the call it
/// belongs to. Brackets inside string literals are not understood; the
/// callers only use this on short, ordinary call chains.
pub fn enclosing_call(text: &str, offset: usize) -> Option<EnclosingCall> {
    let before = text.get(..offset.min(text.len()))?;
    let window_start = before.len().saturating_sub(1500);
    let window_start = (window_start..=before.len()).find(|i| before.is_char_boundary(*i))?;
    let window = &before[window_start..];

    let mut depth = 0i32;
    let mut open = None;
    for (i, c) in window.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' if depth > 0 => depth -= 1,
            '(' => {
                open = Some(i);
                break;
            }
            ';' | '{' | '}' if depth == 0 => return None,
            _ => {}
        }
    }
    let open = open?;
    let head = window[..open].trim_end();
    let name_start = head
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_ident(*c))
        .last()
        .map(|(i, _)| i)?;
    let name = head[name_start..].to_string();
    let receiver = receiver_before(&head[..name_start]);
    Some(EnclosingCall {
        name,
        receiver,
        args_before: window[(open + 1)..].to_string(),
    })
}

/// The expression that ends just before `->name` / `::name`.
fn receiver_before(head: &str) -> String {
    let head = head.trim_end();
    let Some(stripped) = head
        .strip_suffix("->")
        .or_else(|| head.strip_suffix("?->"))
        .or_else(|| head.strip_suffix("::"))
    else {
        return String::new();
    };
    let mut depth = 0i32;
    let mut start = 0;
    for (i, c) in stripped.char_indices().rev() {
        match c {
            ')' | ']' => depth += 1,
            '(' | '[' if depth > 0 => depth -= 1,
            '(' | '[' | ',' | ';' | '{' | '}' | '=' if depth == 0 => {
                start = i + c.len_utf8();
                break;
            }
            _ if depth == 0 && c.is_whitespace() => {
                // `return $x->y` and `new Foo` both end the expression here,
                // unless the whitespace only wraps a chained call.
                let rest = stripped[..i].trim_end();
                if !(rest.ends_with("->") || rest.ends_with("::") || rest.ends_with(')')) {
                    start = i + c.len_utf8();
                    break;
                }
            }
            _ => {}
        }
    }
    stripped[start..].trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_call_around_a_position() {
        let text = "<?php\n$posts = $this->postRepository->findBy(['title' => $t, 'sl";
        let call = enclosing_call(text, text.len()).unwrap();
        assert_eq!(call.name, "findBy");
        assert_eq!(call.receiver, "$this->postRepository");
        assert!(call.args_before.starts_with("['title'"));

        let chained = "return Post::find()\n    ->where(['status' => 1])\n    ->andWhere(['au";
        let call = enclosing_call(chained, chained.len()).unwrap();
        assert_eq!(call.name, "andWhere");
        assert!(call.receiver.starts_with("Post::find()"));

        assert_eq!(enclosing_call("<?php\n$a = 1;\n'x", 16), None);
    }

    #[test]
    fn reads_quoted_and_bare_tokens() {
        let text = "a\n  url: '%env(resolve:DATABASE_URL)%'\n";
        let q = quoted_at(text, 1, 30).unwrap();
        assert_eq!(q.value, "%env(resolve:DATABASE_URL)%");
        assert_eq!(q.range.start_character, 8);

        let yaml = "    App\\Service\\Mailer:\n";
        let (token, prefix, range) = token_at(yaml, 0, 8, |c| {
            c.is_ascii_alphanumeric() || c == '\\' || c == '_'
        })
        .unwrap();
        assert_eq!(token, "App\\Service\\Mailer");
        assert_eq!(prefix, "App\\");
        assert_eq!((range.start_character, range.end_character), (4, 22));
    }
}
