use crate::task::config;
use serde_json::{Value, json};

#[test]
fn reviewable_modes() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../tests/fixtures/review-modes.json")).unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let mode = &case["mode"];
        let mut options = vec![json!({"id": "mode", "currentValue": mode, "options": [{"value": mode}]})];
        for (id, category) in
            [("collaboration_mode", "collaboration_mode"), ("allow_all", "permissions"), ("approvals", "approval")]
        {
            if let Some(value) = case.get(id) {
                options.push(json!({"id": id, "category": category, "currentValue": value}));
            }
        }
        let mut settings = config::parse_options(&Value::Array(options));
        // The IDE adds this one: an agent cannot report it.
        if let Some(approvals) = settings.iter_mut().find(|o| o.id == "approvals") {
            approvals.id = config::CLIENT_APPROVAL.into();
            approvals.category = None;
        }
        let agent = case["provider"].as_str().unwrap();
        assert_eq!(config::reviewable(agent, &settings), case["eligible"].as_bool().unwrap(), "{case}");
    }
}
