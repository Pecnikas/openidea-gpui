//! `nav_test_ids` and `nav_env_vars`: names that two files of a project share though no language server connects them.

use crate::common;

use ide_core::{Location, RequestId};
use ide_host::{Host, ops};
use std::path::PathBuf;
use std::sync::Arc;

const WINDOW: &str = "main";

struct Opened {
    host: Arc<Host>,
    root: PathBuf,
    _tmp: tempfile::TempDir,
}

async fn open(files: &[(&str, &str)]) -> Opened {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("proj");
    for (rel, text) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let host = Arc::new(Host::new(common::host_config(&tmp.path().join("app"))));
    host.trust.decide(&root, true, false).unwrap();
    ops::project::open(&host, WINDOW, &root).await.unwrap();
    Opened { host, root, _tmp: tmp }
}

impl Opened {
    fn text(&self, rel: &str) -> String {
        std::fs::read_to_string(self.root.join(rel)).unwrap()
    }

    /// The byte behind `mark` in the file `rel`.
    fn at(&self, rel: &str, mark: &str) -> u32 {
        (self.text(rel).find(mark).expect(mark) + mark.len()) as u32
    }

    fn list(&self, found: Option<Vec<Location>>) -> Vec<String> {
        let row = |l: &Location| {
            let rel = l.path.0.strip_prefix(&self.root).unwrap().to_string_lossy().replace('\\', "/");
            format!("{rel}:{}:{}", l.range.start.line, l.range.start.col)
        };
        let mut rows: Vec<String> = found.expect("a name").iter().map(row).collect();
        rows.sort();
        rows
    }

    async fn test_ids(&self, rel: &str, mark: &str) -> Vec<String> {
        let (path, text, at) = (self.root.join(rel), self.text(rel), self.at(rel, mark));
        self.list(ops::nav::nav_test_ids(&self.host, WINDOW, path, text, at, RequestId(1)).await.unwrap())
    }

    async fn env(&self, rel: &str, mark: &str) -> Vec<String> {
        let (path, text, at) = (self.root.join(rel), self.text(rel), self.at(rel, mark));
        self.list(ops::nav::nav_env_vars(&self.host, WINDOW, path, text, at, RequestId(1)).await.unwrap())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_test_id_leads_to_its_element_and_back() {
    let p = open(&[
        (".gitignore", "node_modules/\n"),
        ("src/Form.tsx", "export const F = () => <button data-testid=\"save-button\">Save</button>;\n"),
        ("src/Other.tsx", "export const O = () => <i data-testid=\"other\" />;\n"),
        ("e2e/form.spec.ts", "const p = 1;\nawait page.getByTestId('save-button').click();\n"),
        ("e2e/new.spec.ts", "page.getByTestId('')\n"),
        ("node_modules/a/index.jsx", "<b data-testid=\"save-button\" />\n"),
        ("app/src/main/res/layout/main.xml", "<Button\n    android:id=\"@+id/pay\" />\n"),
        ("app/src/androidTest/PayTest.kt", "fun t() { onView(withId(R.id.pay)).perform(click()) }\n"),
    ])
    .await;
    assert_eq!(p.test_ids("e2e/form.spec.ts", "getByTestId('sa").await, ["src/Form.tsx:0:44"]);
    assert_eq!(p.test_ids("src/Form.tsx", "data-testid=\"save").await, ["e2e/form.spec.ts:1:24"]);
    assert_eq!(
        p.test_ids("app/src/androidTest/PayTest.kt", "R.id.pa").await,
        ["app/src/main/res/layout/main.xml:1:21"]
    );

    let (path, text) = (p.root.join("e2e/new.spec.ts"), p.text("e2e/new.spec.ts"));
    let at = p.at("e2e/new.spec.ts", "('");
    let names = ops::nav::nav_test_id_names(&p.host, WINDOW, path, text, at, RequestId(1)).await.unwrap().unwrap();
    let names: Vec<(&str, &str)> = names.names.iter().map(|(name, file)| (name.as_str(), file.as_str())).collect();
    assert_eq!(names, [("other", "src/Other.tsx"), ("save-button", "src/Form.tsx")]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_variable_leads_to_the_env_files_around_the_code_and_back() {
    let p = open(&[
        (".gitignore", ".env*\n"),
        (".env", "# API_URL=old\nAPI_URL=https://example.com\nTOKEN=secret\n"),
        ("web/.env.local", "API_URL=http://localhost\n"),
        ("web/src/api.ts", "fetch(process.env.API_URL);\nprocess.env.\n"),
        ("job/main.py", "import os\nos.getenv('API_URL')\n"),
        ("other/.env", "API_URL=no\n"),
    ])
    .await;
    assert_eq!(p.env("web/src/api.ts", "process.env.API").await, [".env:1:0", "web/.env.local:0:0"]);
    assert_eq!(p.env(".env", "\nAPI_").await, ["job/main.py:1:11", "web/src/api.ts:0:18"]);

    let (path, text) = (p.root.join("web/src/api.ts"), p.text("web/src/api.ts"));
    let at = text.rfind("env.").unwrap() as u32 + 4;
    let names = ops::nav::nav_env_names(&p.host, WINDOW, path, text, at).await.unwrap().unwrap();
    let shown = serde_json::to_string(&names).unwrap();
    assert!(!shown.contains("secret") && !shown.contains("localhost"), "only names: {shown}");
    let names: Vec<(&str, &str)> = names.names.iter().map(|(name, file)| (name.as_str(), file.as_str())).collect();
    assert_eq!(names, [("API_URL", "web/.env.local"), ("TOKEN", ".env")]);
}
