//! After a Gradle build wrote Kotlin classes, jdtls imports the build again: once it is done with the import it may
//! still be at, and again when it fails. A server of our own stands in for jdtls, a script for Gradle.
#![cfg(unix)]

use crate::common;
use crate::java_analyzer_encoding::eventually;
use ide_core::IdeEvent;
use ide_host::{Host, HostConfig, ops};
use ide_jsonrpc::{Handler, Peer};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const WINDOW: &str = "main";
const UPDATE: &str = "openidea.java.updateProjectConfigurations";

#[derive(Default)]
struct Jdtls {
    /// The files of each re-import it was asked for, by command or by notification.
    updates: Mutex<Vec<Value>>,
    /// How many of them it refuses.
    refuses: Mutex<usize>,
    peer: Mutex<Option<Peer>>,
}

impl Handler for Jdtls {
    fn on_notification(&self, method: &str, p: Value) {
        if method == "java/projectConfigurationsUpdate" {
            self.updates.lock().push(p);
        }
    }

    fn on_request(&self, method: &str, p: Value) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => Ok(json!({ "capabilities": {
                "textDocumentSync": 1,
                "executeCommandProvider": { "commands": [UPDATE] },
            } })),
            "workspace/executeCommand" if p["command"] == UPDATE => {
                self.updates.lock().push(p["arguments"].clone());
                let mut refuses = self.refuses.lock();
                if *refuses > 0 {
                    *refuses -= 1;
                    return Err((-32603, "the import failed".into()));
                }
                Ok(Value::Null)
            }
            _ => Ok(Value::Null),
        }
    }
}

struct Opened {
    host: Arc<Host>,
    jdtls: Arc<Jdtls>,
    events: Arc<Mutex<Vec<IdeEvent>>>,
    root: PathBuf,
    _tmp: tempfile::TempDir,
}

/// A Gradle project with a Java file open, whose jdtls runs and has not imported it yet.
async fn open() -> Opened {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("app");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("settings.gradle"), "rootProject.name = 'app'\n").unwrap();
    std::fs::write(root.join("build.gradle"), "").unwrap();
    std::fs::write(root.join("Main.java"), "class Main {}\n").unwrap();
    let gradle = root.join("gradlew");
    let script = "#!/bin/sh\nmkdir -p build/classes/kotlin/main && echo class > build/classes/kotlin/main/A.class\n";
    std::fs::write(&gradle, script).unwrap();
    std::fs::set_permissions(&gradle, std::fs::Permissions::from_mode(0o755)).unwrap();

    let (events, jdtls) = (Arc::<Mutex<Vec<IdeEvent>>>::default(), Arc::<Jdtls>::default());
    let sink = events.clone();
    let host = Arc::new(Host::new(HostConfig {
        sink_for: Box::new(move |_| {
            let events = sink.clone();
            Arc::new(move |e: IdeEvent| events.lock().push(e))
        }),
        ..common::host_config(&base.join("data"))
    }));
    host.set_project_trust(&root, true, false).await.unwrap();
    host.open_project(WINDOW, &root).unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = jdtls.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (r, w) = stream.into_split();
            *server.peer.lock() = Some(Peer::connect(r, w, server.clone()));
        }
    });
    let cfg: ide_language::LanguageServerConfig = toml::from_str(&format!(
        "name='jdtls'\ncommand='no-process-required'\nconnect='127.0.0.1:{port}'\nroot-markers=['settings.gradle']"
    ))
    .unwrap();
    host.project(WINDOW).unwrap().lsp.set_servers_hook(Box::new(move |language, _| {
        if language.as_str() == "java" { vec![cfg.clone()] } else { Vec::new() }
    }));
    ops::doc::doc_open(&host, WINDOW, root.join("Main.java")).await.unwrap();
    eventually("jdtls to run", || {
        let servers = host.project(WINDOW).unwrap().lsp.servers();
        servers.iter().any(|s| s.name == "jdtls" && s.status == ide_core::event::ServerStatus::Ready)
    })
    .await;
    Opened { host, jdtls, events, root, _tmp: tmp }
}

impl Opened {
    /// Runs the build to its end.
    async fn build(&self) {
        let config = ide_run::RunConfig {
            id: "gradle:build".into(),
            name: "build".into(),
            kind: "gradle".into(),
            command: self.root.join("gradlew").to_string_lossy().into_owned(),
            args: vec!["build".into()],
            cwd: Some(self.root.clone().into()),
            env: Default::default(),
            detected: true,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let output = ops::Channel::new(|_: ide_run::OutputChunk| {});
        ops::run::run_start(&self.host, WINDOW, config, output, None).await.unwrap();
        let ended = |e: &IdeEvent| matches!(e, IdeEvent::RunExited { code: Some(0), .. });
        eventually("the build to end", || self.events.lock().iter().any(ended)).await;
    }

    fn imported(&self) {
        let peer = self.jdtls.peer.lock().clone().expect("connected");
        peer.notify("language/status", json!({ "type": "ServiceReady", "message": "ServiceReady" })).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_build_that_ends_during_the_import_is_imported_after_it() {
    let project = open().await;
    project.build().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(*project.jdtls.updates.lock(), Vec::<Value>::new(), "jdtls knows no project yet and would drop it");
    project.imported();
    eventually("the import", || !project.jdtls.updates.lock().is_empty()).await;
    let files = ["settings.gradle", "build.gradle"].map(|f| url::Url::from_file_path(project.root.join(f)).unwrap());
    assert_eq!(*project.jdtls.updates.lock(), [json!(files)]);
    project.host.close_project(WINDOW);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_import_after_a_build_is_repeated() {
    let project = open().await;
    project.imported();
    *project.jdtls.refuses.lock() = 1;
    project.build().await;
    eventually("the second import", || project.jdtls.updates.lock().len() == 2).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(project.jdtls.updates.lock().len(), 2, "one that succeeded is not repeated");
    project.host.close_project(WINDOW);
}
