use serde_json::{Map, Value};

/// JSON with sorted object keys and no extra whitespace, matching `json.dumps`.
pub fn canonical(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(&mut out, value);
    out
}

fn write_canonical(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => out.push_str(&serde_json::to_string(text).expect("string")),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(out, item);
            }
            out.push(']');
        }
        Value::Object(map) => write_object(out, map),
    }
}

fn write_object(out: &mut String, map: &Map<String, Value>) {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    out.push('{');
    for (index, key) in keys.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&serde_json::to_string(key).expect("key"));
        out.push(':');
        write_canonical(out, &map[*key]);
    }
    out.push('}');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_python_sorted_encoding() {
        let value = json!({
            "name": "count_words",
            "description": "Count words.",
            "input_schema": {"type": "object", "properties": {"text": {"type": "string"}}},
            "output_schema": null,
            "annotations": null
        });
        assert_eq!(
            canonical(&value),
            r#"{"annotations":null,"description":"Count words.","input_schema":{"properties":{"text":{"type":"string"}},"type":"object"},"name":"count_words","output_schema":null}"#
        );
    }
}
