//! The structs and tables of a project's Rust files follow what happens on disk.

use crate::common;

use ide_host::{Host, ops};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn row(name: &str) -> String {
    format!("#[derive(sqlx::FromRow)]\nstruct {name} {{ id: i64 }}\n")
}

/// Waits until the structs of the project are `wanted`.
async fn until(host: &Host, root: &Path, wanted: &[&str]) {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let found = ops::diesel::sqlx_project_structs(host, "main", root.join("none.rs").into()).await.unwrap();
        let mut names: Vec<_> = found.into_iter().map(|s| s.name).collect();
        names.sort();
        if names == wanted {
            return;
        }
        assert!(Instant::now() < end, "{names:?} instead of {wanted:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[test]
fn structs_follow_saved_new_moved_and_removed_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("project");
    std::fs::create_dir_all(root.join("src/rows")).unwrap();
    let write = |path: &str, text: String| std::fs::write(root.join(path), text).unwrap();
    write("src/rows/a.rs", row("A"));
    write("src/b.rs", row("B"));
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    runtime.block_on(async {
        let host = Arc::new(Host::new(common::host_config(tmp.path())));
        host.trust.decide(&root, true, false).unwrap();
        host.open_project("main", &root).unwrap();
        until(&host, &root, &["A", "B"]).await;
        write("src/b.rs", row("B2"));
        until(&host, &root, &["A", "B2"]).await;
        write("src/c.rs", row("C"));
        until(&host, &root, &["A", "B2", "C"]).await;
        std::fs::rename(root.join("src/rows"), root.join("src/other")).unwrap();
        write("src/other/a.rs", row("A2"));
        until(&host, &root, &["A2", "B2", "C"]).await;
        std::fs::remove_file(root.join("src/c.rs")).unwrap();
        until(&host, &root, &["A2", "B2"]).await;
        write(".gitignore", "other/\n".into());
        until(&host, &root, &["B2"]).await;

        // Nobody watches the files of a closed project.
        host.close_project("main");
        write("src/b.rs", row("B3"));
        host.open_project("main", &root).unwrap();
        until(&host, &root, &["B3"]).await;
        host.close_project("main");
    });
}
