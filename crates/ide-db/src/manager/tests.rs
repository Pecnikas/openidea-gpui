use super::{DbManager, cancellable};
use crate::model::TableSize;
use crate::source;
use crate::source::secrets::SecretStore;
use crate::source::{DataSource, DbAuth, DbDriver, DbExternalTunnel, DbSsh, DbSslMode, secrets};
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeResult};
use ide_ssh::SshManager;
use ide_ssh::secrets::testing::files_containing;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

fn size_row(index: Option<&str>) -> Vec<Option<String>> {
    vec![Some("orders".into()), Some("4096".into()), index.map(str::to_owned)]
}

#[test]
fn mysql_table_size_keeps_unknown_indexes_distinct_from_zero() {
    let parse = |index| TableSize::from_row(DbDriver::Mysql, size_row(index));
    let size = parse(None).unwrap();
    assert_eq!(size.data_bytes, 4096);
    assert_eq!(size.index_bytes, None);
    assert_eq!(size.total_bytes, 4096);
    assert_eq!(parse(Some("0")).unwrap().index_bytes, Some(0));
    assert_eq!(parse(Some("1024")).unwrap().total_bytes, 5120);
    assert!(parse(Some("invalid")).is_none());
}

#[test]
fn postgres_table_size_requires_indexes_to_derive_data_bytes() {
    let parse = |index| TableSize::from_row(DbDriver::Postgres, size_row(index));
    assert!(parse(None).is_none());
    let size = parse(Some("1024")).unwrap();
    assert_eq!(size.data_bytes, 3072);
    assert_eq!(size.index_bytes, Some(1024));
    assert_eq!(size.total_bytes, 4096);
}

fn manager(dir: &Path) -> DbManager {
    ide_ssh::secrets::testing::use_memory_store();
    let data = dir.join("data");
    let ssh = Arc::new(SshManager::new(data.join("ssh-passwords.json")));
    DbManager::new(dir.join("project"), data.join("db-passwords.json"), data.join("db-history.json"), ssh)
}

#[tokio::test]
async fn external_tunnel_approval_binds_the_command_destination_and_local_scope() {
    let tmp = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let name = "forward.exe";
    #[cfg(not(windows))]
    let name = "forward";
    let program = tmp.path().join(name);
    std::fs::write(&program, b"fixture version 1").unwrap();
    let app = tmp.path().join("app");
    let desktop = |root: &Path| manager(root).with_global_sources(app.clone()).with_local_external_tunnels(true);
    let db = desktop(tmp.path());
    let other = desktop(&tmp.path().join("other"));
    let mut source = DataSource {
        id: "pg".into(),
        name: "Example PostgreSQL".into(),
        driver: DbDriver::Postgres,
        host: "db.example".into(),
        external_tunnel: Some(DbExternalTunnel {
            executable: program.to_str().unwrap().into(),
            arguments: vec!["--listen={localPort}".into(), "{host}:{port}".into()],
        }),
        ..Default::default()
    };
    assert!(db.check_external_approval(&source).await.is_err());
    db.approve_external_tunnel(&source).await.unwrap();
    db.save_sources(vec![source.clone()]).await.unwrap();
    db.check_external_approval(&db.source("pg").unwrap()).await.unwrap();
    db.check_external_approval(&source).await.unwrap();
    assert!(other.check_external_approval(&source).await.is_err());
    for changed in [
        DataSource { host: "other.example".into(), ..source.clone() },
        DataSource { user: "other".into(), ..source.clone() },
        DataSource { ssl: DbSslMode::Require, ..source.clone() },
    ] {
        assert!(db.check_external_approval(&changed).await.is_err());
    }
    let mut changed = source.clone();
    changed.external_tunnel.as_mut().unwrap().arguments.push("--changed".into());
    assert!(db.check_external_approval(&changed).await.is_err());
    source.global = true;
    assert!(db.check_external_approval(&source).await.is_err());
    db.approve_external_tunnel(&source).await.unwrap();
    db.save_sources(vec![source.clone()]).await.unwrap();
    db.check_external_approval(&db.source("pg").unwrap()).await.unwrap();
    other.check_external_approval(&source).await.unwrap();
    std::fs::write(&program, b"fixture version 2").unwrap();
    assert!(db.check_external_approval(&source).await.is_err());
}

#[tokio::test]
async fn external_tunnel_rejects_incompatible_modes_and_implicit_test() {
    let tmp = tempfile::tempdir().unwrap();
    let source = DataSource {
        id: "pg".into(),
        driver: DbDriver::Postgres,
        external_tunnel: Some(DbExternalTunnel {
            executable: std::env::current_exe().unwrap().to_str().unwrap().into(),
            arguments: vec!["{localPort}".into()],
        }),
        ..Default::default()
    };
    let remote = manager(tmp.path()).with_global_sources(tmp.path().join("app"));
    assert!(remote.test_external_tunnel(&source, None).await.is_err());
    let db = remote.with_local_external_tunnels(true);
    assert!(db.test(&source, None, None).await.is_err());
    for bad in [
        DataSource { ssl: DbSslMode::VerifyFull, ..source.clone() },
        DataSource { url_only: true, ..source.clone() },
        DataSource { plugin_owner: Some("sample".into()), ..source.clone() },
        DataSource { driver: DbDriver::Jdbc, ..source.clone() },
        DataSource { driver: DbDriver::Sqlite, ..source.clone() },
        DataSource { driver: DbDriver::Snowflake, ..source.clone() },
        DataSource { ssh: Some(DbSsh { enabled: true, ..Default::default() }), ..source.clone() },
    ] {
        assert!(db.approve_external_tunnel(&bad).await.is_err());
    }
    // Every driver an SSH tunnel can carry can use a helper too (kubectl port-forward and the like).
    for driver in [DbDriver::Postgres, DbDriver::Mysql, DbDriver::SqlServer, DbDriver::Clickhouse, DbDriver::Oracle] {
        assert!(db.external_config(&DataSource { driver, ..source.clone() }).is_ok(), "{driver:?}");
    }
}

#[tokio::test]
async fn saved_passwords_stay_off_disk() {
    let tmp = tempfile::tempdir().unwrap();
    manager(tmp.path()).set_password("s1", Some("hunter2-db".into()), true).await.unwrap();
    manager(tmp.path()).set_ssh_secret("s1", Some("hunter2-tunnel".into()), true).await.unwrap();
    assert_eq!(files_containing(tmp.path(), "hunter2-db"), Vec::<PathBuf>::new());
    assert_eq!(files_containing(tmp.path(), "hunter2-tunnel"), Vec::<PathBuf>::new());
    let reopened = manager(tmp.path());
    assert_eq!(reopened.secret(&DataSource::default(), "s1".into(), true).await.as_deref(), Some("hunter2-db"));
    assert_eq!(
        reopened.secret(&DataSource::default(), secrets::ssh_key("s1"), true).await.as_deref(),
        Some("hunter2-tunnel")
    );
}

#[tokio::test]
async fn windows_auth_does_not_use_the_sql_login_password() -> IdeResult<()> {
    let tmp = tempfile::tempdir()?;
    let db = manager(tmp.path());
    let sql = DataSource { id: "sql".into(), driver: DbDriver::SqlServer, ..Default::default() };
    db.set_password(&sql.id, Some("draft".into()), false).await?;
    assert_eq!(db.password(&sql).await.as_deref(), Some("draft"));
    assert_eq!(db.password(&DataSource { auth: DbAuth::Windows, ..sql }).await, None);
    Ok(())
}

#[tokio::test]
async fn switching_from_snowflake_key_pair_keeps_the_jdbc_password_separate() -> IdeResult<()> {
    let tmp = tempfile::tempdir()?;
    let db = manager(tmp.path()).with_global_sources(tmp.path().join("global"));
    let native = DataSource {
        id: "snowflake".into(),
        name: "Snowflake".into(),
        driver: DbDriver::Snowflake,
        save_password: true,
        url_only: true,
        url: "jdbc:snowflake://example.invalid/?authenticator=SNOWFLAKE_JWT".into(),
        ..Default::default()
    };
    db.save_sources(vec![native.clone()]).await?;
    db.set_password(&native.id, Some("native-passphrase".into()), true).await?;
    let jdbc = DataSource { driver: DbDriver::Jdbc, url: "jdbc:fixture:".into(), ..native.clone() };

    // Test Connection can use the JDBC draft before the user saves it.
    assert_eq!(db.password(&jdbc).await, None);
    assert_eq!(db.password(&native).await.as_deref(), Some("native-passphrase"));

    db.approve_jdbc_source(&jdbc)?;
    db.save_sources(vec![jdbc.clone()]).await?;
    assert_eq!(db.password(&db.source(&jdbc.id)?).await, None);
    db.set_password(&jdbc.id, Some("jdbc-password".into()), true).await?;
    let reopened = manager(tmp.path()).with_global_sources(tmp.path().join("global"));
    let saved = reopened.source(&jdbc.id)?;
    assert_eq!(reopened.password(&saved).await.as_deref(), Some("jdbc-password"));
    let err = reopened.pool(&jdbc.id).await.err().expect("no JDBC profile installed");
    assert!(err.message.contains("Select an installed JDBC driver profile"));

    source::save(&reopened.root, std::slice::from_ref(&jdbc))?;
    let err = reopened.pool(&jdbc.id).await.err().expect("edited settings need approval");
    assert!(err.message.contains("Review this project's JDBC URL and properties"));
    source::save(&reopened.root, std::slice::from_ref(&saved))?;

    let global = DataSource { global: true, ..saved };
    reopened.save_sources(vec![global.clone()]).await?;
    assert_eq!(reopened.password(&reopened.source(&jdbc.id)?).await.as_deref(), Some("jdbc-password"));

    let native = DataSource { global: true, ..native };
    reopened.save_sources(vec![native.clone()]).await?;
    assert_eq!(reopened.password(&native).await.as_deref(), Some("native-passphrase"));
    reopened.save_sources(Vec::new()).await?;
    assert_eq!(reopened.password(&native).await, None);
    assert_eq!(reopened.password(&global).await, None);
    Ok(())
}

#[tokio::test]
async fn switching_from_snowflake_password_keeps_the_password() -> IdeResult<()> {
    let tmp = tempfile::tempdir()?;
    let db = manager(tmp.path());
    let native = DataSource {
        id: "snowflake".into(),
        name: "Snowflake".into(),
        driver: DbDriver::Snowflake,
        save_password: true,
        url_only: true,
        url: "jdbc:snowflake://example.invalid/?authenticator=snowflake".into(),
        ..Default::default()
    };
    db.save_sources(vec![native.clone()]).await?;
    db.set_password(&native.id, Some("existing-password".into()), true).await?;
    let jdbc = DataSource { driver: DbDriver::Jdbc, url: "jdbc:fixture:".into(), ..native };
    assert_eq!(db.password(&jdbc).await.as_deref(), Some("existing-password"));
    db.save_sources(vec![jdbc.clone()]).await?;
    let reopened = manager(tmp.path());
    assert_eq!(reopened.password(&reopened.source(&jdbc.id)?).await.as_deref(), Some("existing-password"));
    Ok(())
}

#[tokio::test]
async fn moves_plaintext_passwords_of_older_versions_off_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project").to_string_lossy().into_owned();
    let legacy = serde_json::json!({ project: { "s1": "old-db-pw" }, "/other": { "s2": "other-pw" } });
    std::fs::create_dir_all(tmp.path().join("data")).unwrap();
    std::fs::write(tmp.path().join("data/db-passwords.json"), legacy.to_string()).unwrap();
    let m = manager(tmp.path());
    assert_eq!(m.secret(&DataSource::default(), "s1".into(), true).await.as_deref(), Some("old-db-pw"));
    assert_eq!(files_containing(tmp.path(), "old-db-pw"), Vec::<PathBuf>::new());
    assert_eq!(files_containing(tmp.path(), "other-pw"), Vec::<PathBuf>::new());
    let other = SecretStore::new(tmp.path().join("data/db-passwords.json"), Path::new("/other"));
    assert_eq!(other.get("s2").as_deref(), Some("other-pw"));
}

#[tokio::test]
async fn global_data_sources_are_shared_by_projects_with_their_passwords() {
    ide_ssh::secrets::testing::use_memory_store();
    let tmp = tempfile::tempdir().unwrap();
    let (app, one, two) = (tmp.path().join("app"), tmp.path().join("one"), tmp.path().join("two"));
    let manager = |root: &std::path::Path| {
        let ssh = Arc::new(SshManager::new(app.join("ssh-passwords.json")));
        DbManager::new(root.to_path_buf(), app.join("passwords.json"), app.join("history.json"), ssh)
            .with_global_sources(app.clone())
    };
    let (a, b) = (manager(&one), manager(&two));
    let source = |id: &str, global: bool| DataSource {
        id: id.into(),
        name: id.into(),
        driver: DbDriver::Postgres,
        save_password: true,
        global,
        ..Default::default()
    };
    a.save_sources(vec![source("local", false), source("shared", false)]).await.unwrap();
    a.set_password("shared", Some("pw".into()), true).await.unwrap();
    // Made global: listed in the other project too, with its saved password.
    a.save_sources(vec![source("local", false), source("shared", true)]).await.unwrap();
    let ids = |m: &DbManager| m.sources().unwrap().into_iter().map(|s| (s.id, s.global)).collect::<Vec<_>>();
    assert_eq!(ids(&a), [("local".into(), false), ("shared".into(), true)]);
    assert_eq!(ids(&b), [("shared".into(), true)]);
    assert_eq!(b.password(&b.source("shared").unwrap()).await.as_deref(), Some("pw"));
    let project_file = std::fs::read_to_string(one.join(".openidea/data-sources.toml")).unwrap();
    assert!(!project_file.contains("shared") && !project_file.contains("global"), "{project_file}");
    assert!(!std::fs::read_to_string(app.join("data-sources.toml")).unwrap().contains("global"));
    // Made project-level again: gone from the other project, the password stays with it.
    a.save_sources(vec![source("local", false), source("shared", false)]).await.unwrap();
    assert!(b.sources().unwrap().is_empty());
    assert_eq!(a.password(&a.source("shared").unwrap()).await.as_deref(), Some("pw"));
}

#[tokio::test]
async fn clickhouse_rejects_manual_transactions_and_table_edits_without_connecting() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let ssh = Arc::new(SshManager::new(root.join("ssh-passwords.json")));
    let db = DbManager::new(root.clone(), root.join("passwords.json"), root.join("history.json"), ssh);
    db.save_sources(vec![DataSource {
        id: "clickhouse".into(),
        name: "clickhouse".into(),
        driver: DbDriver::Clickhouse,
        host: "127.0.0.1".into(),
        port: Some(1),
        ..Default::default()
    }])
    .await
    .unwrap();
    let error = db.set_manual_commit("clickhouse", true).await.unwrap_err();
    assert!(error.message.contains("manual transactions are unsupported"));
    assert!(db.sessions.lock().is_empty());
    for commit in [false, true] {
        let error = db.finish_transaction("clickhouse", commit).await.unwrap_err();
        assert!(error.message.contains("manual transactions are unsupported"));
    }
    let error = db.apply_edits("clickhouse", "default", "events", &[]).await.unwrap_err();
    assert!(error.message.contains("table editing is unsupported"));
    assert!(!db.is_connected("clickhouse"));
    db.set_manual_commit("clickhouse", false).await.unwrap();
}

#[tokio::test]
async fn cancelled_token_aborts_pending_connection_and_read_only_execution_immediately() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    // Accept sockets and never respond, simulating a stalled remote ClickHouse / Postgres handshake.
    let _server = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let ssh = Arc::new(SshManager::new(root.join("ssh-passwords.json")));
    let db = DbManager::new(root.clone(), root.join("passwords.json"), root.join("history.json"), ssh);
    db.save_sources(vec![DataSource {
        id: "ch".into(),
        name: "ch".into(),
        driver: DbDriver::Clickhouse,
        host: "127.0.0.1".into(),
        port: Some(port),
        ..Default::default()
    }])
    .await
    .unwrap();
    let cancel = CancellationToken::new();
    let stopper = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        stopper.cancel();
    });
    let started = std::time::Instant::now();
    let error = db.execute_in_console("ch", "SELECT 1", 0, 100, &cancel, None, None).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert!(started.elapsed() < std::time::Duration::from_secs(1));

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    let started = std::time::Instant::now();
    let error = cancellable(&pre_cancelled, std::future::pending::<IdeResult<()>>()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert!(started.elapsed() < std::time::Duration::from_millis(100));
}
