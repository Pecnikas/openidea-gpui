use super::super::BuildEvent;
use std::sync::Mutex;

#[derive(Default)]
pub struct Events(Mutex<Vec<String>>);

impl Events {
    pub fn push(&self, e: BuildEvent) {
        let kind = serde_json::to_value(&e).unwrap()["kind"].as_str().unwrap().to_owned();
        self.0.lock().unwrap().push(kind);
    }
    pub fn kinds(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}
