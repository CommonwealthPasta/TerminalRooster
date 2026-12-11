use serde_json::Value;

use super::{Range, TextEdit};

/// One suggestion. Ranges use the encoding returned with the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub label: String,
    pub filter_text: String,
    pub sort_text: String,
    pub new_text: String,
    pub snippet: bool,
    /// Without an explicit edit the editor replaces the word being completed.
    pub range: Option<Range>,
    pub additional_edits: Vec<TextEdit>,
}

pub(super) fn is_trigger(capabilities: &Value, typed: char) -> bool {
    let mut buf = [0; 4];
    let typed = typed.encode_utf8(&mut buf);
    capabilities
        .pointer("/completionProvider/triggerCharacters")
        .and_then(Value::as_array)
        .is_some_and(|chars| chars.iter().any(|c| c.as_str() == Some(typed)))
}

pub(super) fn items(result: &Value) -> Vec<Completion> {
    let defaults = &result["itemDefaults"];
    let Some(items) = result.as_array().or_else(|| result["items"].as_array()) else { return vec![] };
    items
        .iter()
        .filter_map(|item| {
            let field = |key: &str| item.get(key).and_then(Value::as_str);
            let label = field("label")?;
            let snippet = item.get("insertTextFormat").unwrap_or(&defaults["insertTextFormat"]).as_u64() == Some(2);
            let (range, new_text) = if let Some(edit) = item.get("textEdit") {
                (Some(Range::of(edit.get("range").or_else(|| edit.get("replace"))?)?), edit["newText"].as_str()?)
            } else if let Some(range) = defaults.get("editRange") {
                (
                    Some(Range::of(range.get("replace").unwrap_or(range))?),
                    field("textEditText").or_else(|| field("insertText")).unwrap_or(label),
                )
            } else {
                (None, field("insertText").unwrap_or(label))
            };
            Some(Completion {
                label: label.into(),
                filter_text: field("filterText").unwrap_or(label).into(),
                sort_text: field("sortText").unwrap_or(label).into(),
                new_text: new_text.replace("\r\n", "\n"),
                snippet,
                range,
                additional_edits: TextEdit::list(&item["additionalTextEdits"]),
            })
        })
        .collect()
}
