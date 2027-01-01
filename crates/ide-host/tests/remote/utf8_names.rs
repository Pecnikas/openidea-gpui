//! File names outside ASCII work in what the server starts, whatever locale it was started with: over SSH the variables
//! are often missing, or name a locale of the other computer.

#![cfg(target_os = "linux")]

use ide_core::{IdeError, needs};
use ide_host::rpc::{self, Invoke};
use ide_jsonrpc::{Handler, Peer};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// Everything that the server streams and reports, as one text.
#[derive(Default)]
struct Client(Mutex<String>);

impl Handler for Client {
    fn on_notification(&self, _: &str, params: Value) {
        let mut seen = self.0.lock();
        if let Some(text) = params["data"]["text"].as_str().or_else(|| params["data"].as_str()) {
            seen.push_str(text);
        } else {
            seen.push_str(&params.to_string());
        }
    }
    fn on_request(&self, method: &str, _: Value) -> Result<Value, (i64, String)> {
        Err((ide_jsonrpc::codes::METHOD_NOT_FOUND, method.to_owned()))
    }
}

async fn invoke(peer: &Peer, cmd: &str, args: Value) -> Result<Value, IdeError> {
    let call = Invoke { window: "main".into(), cmd: cmd.into(), args };
    peer.request::<_, Value>("invoke", call, None).await.map_err(rpc::error_from_reply)
}

/// What the client has seen once `done` holds for it.
async fn until(client: &Client, done: impl Fn(&str) -> bool) -> String {
    for _ in 0..1500 {
        if done(&client.0.lock()) {
            return client.0.lock().clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out: {}", client.0.lock());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_without_a_usable_locale_builds_runs_and_lists_cyrillic_names() {
    if needs::on_path("javac").is_none() || needs::on_path("java").is_none() {
        return;
    }
    // No variable at all, as in a container; what a Mac and a Russian desktop send over SSH.
    for locale in [&[][..], &["LC_CTYPE=UTF-8"], &["LANG=ru_RU.UTF-8"], &["LANG=C", "LC_TIME=ru_RU.UTF-8"]] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let project = home.join("проект");
        std::fs::create_dir_all(project.join("папка")).unwrap();
        std::fs::write(
            project.join("папка/Отчёт.java"),
            "public class Отчёт { public static void main(String[] a) { \
             System.out.println(\"found \" + new java.io.File(a[0]).isFile()); } }\n",
        )
        .unwrap();

        let client = Arc::new(Client::default());
        let unset = ["LANG", "LC_ALL", "LC_CTYPE", "LC_TIME"].iter().flat_map(|name| ["-u", name]);
        let server = [env!("CARGO_BIN_EXE_openidea-server"), "--stdio"];
        let args: Vec<String> = unset.chain(locale.iter().copied()).chain(server).map(str::to_owned).collect();
        let env = [
            ("OPENIDEA_SERVER_HOME".to_owned(), home.join("server").to_str().unwrap().to_owned()),
            ("OPENIDEA_SKIP_SHELL_ENV".to_owned(), "1".to_owned()),
        ];
        let log = Box::new(|line: String| eprintln!("{line}"));
        let peer = Peer::spawn("env", &args, &home, &env, client.clone(), log).unwrap();
        let _: Value = peer.request("initialize", json!({ "version": rpc::PROTOCOL_VERSION }), None).await.unwrap();
        invoke(&peer, "open_project", json!({ "path": project })).await.unwrap();
        let trust = json!({ "path": project, "trusted": true, "folder": false });
        invoke(&peer, "project_trust_set", trust).await.unwrap();

        let script = "javac -encoding UTF-8 -d out папка/Отчёт.java && java -cp out Отчёт папка/Отчёт.java";
        let config = json!({ "id": "java", "name": "java", "kind": "shell", "command": "sh", "args": ["-c", script],
            "cwd": null, "env": {}, "detected": false, "isTest": false, "debugAdapter": null });
        invoke(&peer, "run_start", json!({ "config": config, "onOutput": { "$channel": 1 } })).await.unwrap();
        let seen = until(&client, |seen| seen.contains("runExited")).await;
        assert!(seen.contains("found true"), "{locale:?}: {seen}");

        client.0.lock().clear();
        let options = json!({ "cwd": project, "shell": "/bin/sh", "args": ["-c", "echo эхо; ls папка; echo done"],
            "env": {}, "cols": 80, "rows": 24, "shellIntegration": false });
        invoke(&peer, "term_spawn", json!({ "options": options, "onOutput": { "$channel": 2 } })).await.unwrap();
        let seen = until(&client, |seen| seen.contains("done")).await;
        assert!(seen.contains("эхо") && seen.contains("Отчёт.java"), "{locale:?}: {seen}");
    }
}
