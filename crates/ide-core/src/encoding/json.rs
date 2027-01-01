//! Edits of JSON whose shape somebody else decided: a setting, or what a server answered.

use serde_json::{Map, Value};

/// The object at `path`, keys from the outside in. What is missing or not an object on the way, `value` included,
/// becomes an empty one; `value["a"]["b"] = …` panics there.
pub fn object_at<'a>(value: &'a mut Value, path: &[&str]) -> &'a mut Map<String, Value> {
    let mut object = as_object(value);
    for key in path {
        object = as_object(object.entry(*key).or_insert(Value::Null));
    }
    object
}

fn as_object(value: &mut Value) -> &mut Map<String, Value> {
    if !value.is_object() {
        *value = Value::Object(Map::new());
    }
    value.as_object_mut().expect("made an object above")
}

/// Lays `layer` over `base`: objects key by key, everything else replaced.
pub fn merge(base: &mut Value, layer: Value) {
    match (base, layer) {
        (Value::Object(base), Value::Object(layer)) => {
            for (k, v) in layer {
                match base.get_mut(&k) {
                    Some(existing) => merge(existing, v),
                    None => {
                        base.insert(k, v);
                    }
                }
            }
        }
        (base, layer) => *base = layer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn objects_replace_what_is_in_their_way() {
        for mut value in [json!(null), json!([]), json!("x"), json!({"a": "x"}), json!({"a": {"b": [1]}})] {
            object_at(&mut value, &["a", "b"]).insert("c".into(), json!(1));
            assert_eq!(value, json!({"a": {"b": {"c": 1}}}));
        }
        let mut value = json!({"a": {"b": {"d": 2}, "e": 3}});
        object_at(&mut value, &["a", "b"]).insert("c".into(), json!(1));
        assert_eq!(value, json!({"a": {"b": {"c": 1, "d": 2}, "e": 3}}));
    }

    #[test]
    fn merging_keeps_the_keys_the_layer_leaves_out() {
        let mut value = json!({"a": {"b": 1, "c": 2}, "d": [1]});
        merge(&mut value, json!({"a": {"b": 3}, "d": [2], "e": null}));
        assert_eq!(value, json!({"a": {"b": 3, "c": 2}, "d": [2], "e": null}));
    }
}
