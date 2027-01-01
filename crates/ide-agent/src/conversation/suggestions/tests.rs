use super::prompt_suggestions_of;
use serde_json::json;

#[test]
fn parses_text_and_resource_link_prompt_suggestions() {
    let update = json!({
        "sessionUpdate": "prompt_suggestions_update",
        "suggestions": [
            { "prompt": [{ "type": "text", "text": "Run the unit tests" }] },
            {
                "prompt": [
                    { "type": "text", "text": "Explain " },
                    { "type": "resource_link", "uri": "file:///repo/src/lib.rs", "name": "src/lib.rs" }
                ]
            },
            { "prompt": [{ "type": "text", "text": "   " }] },
            { "prompt": [{ "type": "text", "text": "Run the unit tests" }] }
        ]
    });
    assert_eq!(prompt_suggestions_of(&update), vec!["Run the unit tests", "Explain @src/lib.rs"]);
    assert!(prompt_suggestions_of(&json!({ "suggestions": [] })).is_empty());
}
