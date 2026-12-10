//! JSON with comments and trailing commas, as VS Code writes its files.

/// `text` as plain JSON: comments become spaces (so positions in errors
/// stay right) and commas before a closing bracket go.
pub(crate) fn to_json(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    // Where a comma waits to be written, until it is known not to be trailing.
    let mut comma: Option<usize> = None;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                flush(&mut out, &mut comma);
                out.push(c);
                let mut escaped = false;
                for c in chars.by_ref() {
                    out.push(c);
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                    out.push(' ');
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                out.push_str("  ");
                let mut star = false;
                for c in chars.by_ref() {
                    out.push(if c == '\n' { '\n' } else { ' ' });
                    if star && c == '/' {
                        break;
                    }
                    star = c == '*';
                }
            }
            ',' => {
                flush(&mut out, &mut comma);
                comma = Some(out.len());
                out.push(' ');
            }
            '}' | ']' => {
                // A comma right before it is dropped.
                comma = None;
                out.push(c);
            }
            c if c.is_whitespace() => out.push(c),
            c => {
                flush(&mut out, &mut comma);
                out.push(c);
            }
        }
    }
    flush(&mut out, &mut comma);
    out
}

/// Writes the comma that waited, now that something other than a closing
/// bracket follows it.
fn flush(out: &mut String, comma: &mut Option<usize>) {
    if let Some(at) = comma.take() {
        out.replace_range(at..at + 1, ",");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_trailing_commas_go() {
        let text = "\u{feff}{\n  // Use IntelliSense\n  \"a\": \"// not a comment\", /* gone */\n  \"b\": [1, 2,],\n  \"c\": \"say \\\"hi\\\", // still\",\n}\n";
        let v: serde_json::Value = serde_json::from_str(&to_json(text)).unwrap();
        assert_eq!(v["a"], "// not a comment");
        assert_eq!(v["b"], serde_json::json!([1, 2]));
        assert_eq!(v["c"], "say \"hi\", // still");
    }

    #[test]
    fn line_numbers_stay() {
        let text = "{\n/* a\nb */ \"x\": 1,\n\"y\": }";
        let err = serde_json::from_str::<serde_json::Value>(&to_json(text)).unwrap_err();
        assert_eq!(err.line(), 4);
    }
}
