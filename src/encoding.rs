//! Stable JSON encoding shared by grant fingerprints, history and prediction keys.
use serde_json::{Value, json};
pub fn canonical(data: &Value) -> String {
    match data {
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}: {}", canonical(&json!(k)), canonical(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::String(_) => {
            use std::fmt::Write;
            let mut s = String::new();
            for c in data.to_string().encode_utf16() {
                if c > 126 {
                    write!(s, "\\u{c:04x}").unwrap()
                } else {
                    s.push(c as u8 as char)
                }
            }
            s
        }
        _ => data.to_string(),
    }
}
