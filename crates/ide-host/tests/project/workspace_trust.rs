//! What a folder's own workspace file may bring into its window, by what the user trusts.

use crate::common;

use ide_core::IpcPath;
use ide_host::{Host, ops};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const WINDOW: &str = "main";

struct Rig {
    host: Arc<Host>,
    base: PathBuf,
    _tmp: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let host = Arc::new(Host::new(common::host_config(&base.join("app"))));
        Self { host, base, _tmp: tmp }
    }

    fn folder(&self, rel: &str) -> PathBuf {
        let path = self.base.join(rel);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// The file as it would come with a cloned folder.
    fn workspace(&self, root: &Path, projects: &[&Path]) {
        let projects: Vec<String> = projects.iter().map(|p| ide_core::ipc_path::to_ipc(p)).collect();
        let text = serde_json::json!({"version": 1, "name": "W", "projects": projects}).to_string();
        std::fs::create_dir_all(root.join(".openidea")).unwrap();
        std::fs::write(root.join(".openidea/workspace.json"), text).unwrap();
    }

    async fn open(&self, root: &Path) {
        ops::project::open(&self.host, WINDOW, root).await.unwrap();
    }

    fn roots(&self) -> Vec<PathBuf> {
        self.host.project(WINDOW).unwrap().content_roots()
    }

    async fn create(&self, path: PathBuf) -> bool {
        ops::fs::fs_create_project_file(&self.host, WINDOW, path.clone(), b"x".to_vec().into()).await.is_ok()
            && path.exists()
    }

    async fn trust(&self, path: &Path, trusted: bool) {
        self.host.set_project_trust(path, trusted, false).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_that_is_not_trusted_brings_in_only_what_is_inside_it() {
    let rig = Rig::new();
    let (app, other, inner) = (rig.folder("app"), rig.folder("other"), rig.folder("app/inner"));
    std::fs::write(other.join("notes.txt"), "x").unwrap();
    rig.workspace(&app, &[&app, &other, &inner]);
    rig.trust(&app, false).await;
    rig.open(&app).await;
    assert!(!rig.roots().contains(&other), "{:?}", rig.roots());
    assert!(!rig.create(other.join("new.txt")).await);
    assert!(rig.create(app.join("new.txt")).await);
    let info = ops::project::info(&rig.host.project(WINDOW).unwrap());
    assert_eq!(info.workspace.unwrap().projects, [app.clone(), inner]);

    // The user's own decision about the folder brings it in, and its end takes it out again.
    rig.trust(&other, true).await;
    assert_eq!(rig.roots(), std::slice::from_ref(&other));
    assert!(rig.create(other.join("new.txt")).await);
    rig.trust(&other, false).await;
    assert!(rig.roots().is_empty());
    assert!(!rig.create(other.join("more.txt")).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_trusted_folder_keeps_the_projects_attached_to_it() {
    let rig = Rig::new();
    let (app, other) = (rig.folder("app"), rig.folder("other"));
    rig.workspace(&app, &[&app, &other]);
    rig.trust(&app, true).await;
    rig.open(&app).await;
    // An attached project without trust restricts the window; its files stay there to read.
    assert!(!rig.host.project(WINDOW).unwrap().is_trusted());
    assert_eq!(rig.roots(), std::slice::from_ref(&other));
    rig.trust(&other, true).await;
    assert!(rig.host.project(WINDOW).unwrap().is_trusted());
    assert_eq!(rig.roots(), [other]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_workspace_of_links_follows_trust_also_after_a_restart() {
    let rig = Rig::new();
    let (shop, a, b) = (rig.folder("shop"), rig.folder("a"), rig.folder("b"));
    rig.workspace(&shop, &[&a, &b]);
    rig.trust(&shop, false).await;
    rig.trust(&a, true).await;
    rig.open(&shop).await;
    assert_eq!(rig.roots(), std::slice::from_ref(&a), "the one the user trusts");
    rig.trust(&shop, true).await;
    assert_eq!(rig.roots(), [a.clone(), b.clone()]);

    let again = Arc::new(Host::new(common::host_config(&rig.base.join("app"))));
    ops::project::open(&again, WINDOW, &shop).await.unwrap();
    assert_eq!(again.project(WINDOW).unwrap().content_roots(), [a, b]);
    let root: IpcPath = shop.into();
    assert_eq!(ops::project::info(&again.project(WINDOW).unwrap()).root, root);
}
