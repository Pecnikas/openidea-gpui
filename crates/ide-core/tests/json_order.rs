//! The features that `Cargo.toml` asks of serde_json for the whole workspace. GPUI turns them on as well, so only a
//! build without it shows that one is missing: these tests, and the server for Windows and Linux on arm64.

#[test]
fn json_keeps_the_order_of_its_keys() {
    let package = r#"{"name":"app","version":"1.0.0","dependencies":{"zod":"4","axios":"1"}}"#;
    let value: serde_json::Value = serde_json::from_str(package).unwrap();
    assert_eq!(value.to_string(), package);
}

#[test]
fn json_keeps_the_last_digit_of_a_number() {
    for number in ["31.245270191439438", "121.48791951161945"] {
        let value: serde_json::Value = serde_json::from_str(number).unwrap();
        assert_eq!(value.to_string(), number);
    }
}
