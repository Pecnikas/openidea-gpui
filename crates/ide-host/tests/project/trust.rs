use crate::common;

#[cfg(unix)]
use ide_host::ops;
use ide_host::{Host, HostConfig, catalogue::TrustClass, trust::TrustStore};
use std::path::Path;
use std::sync::Arc;
#[cfg(unix)]
use std::time::{Duration, Instant};

fn host(base: &Path, environment: bool) -> Arc<Host> {
    Arc::new(Host::new(HostConfig { project_environment: environment, ..common::host_config(base) }))
}

/// Each class against each window state: a trusted project, a Restricted one, and no project.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commands_trust_class_decides_where_it_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let restricted = tmp.path().join("restricted");
    let trusted = tmp.path().join("trusted");
    std::fs::create_dir(&restricted).unwrap();
    std::fs::create_dir(&trusted).unwrap();
    let host = host(&tmp.path().join("app"), false);
    assert!(host.project("welcome").is_err());
    assert!(ide_host::ops::project::project_roots(&host, "welcome").is_err());
    assert!(!host.open_project("main", &restricted).unwrap().is_trusted());
    host.set_project_trust(&trusted, true, false).await.unwrap();
    assert!(host.open_project("other", &trusted).unwrap().is_trusted());
    let allowed = |window, class| host.authorize(window, class).is_ok();
    for (class, in_trusted, in_restricted, without_project) in [
        (TrustClass::Always, true, true, true),
        (TrustClass::OutsideRestricted, true, false, true),
        (TrustClass::Trusted, true, false, false),
    ] {
        assert_eq!(allowed("other", class), in_trusted, "{class:?} in a trusted project");
        assert_eq!(allowed("main", class), in_restricted, "{class:?} in Restricted Mode");
        assert_eq!(allowed("welcome", class), without_project, "{class:?} without a project");
    }
    // Toolchain detection runs from Settings opened on the Welcome screen, but not in Restricted Mode.
    assert!(ide_host::ops::sdk::sdk_detect(&host, "welcome", ide_sdk::SdkKind::Zig).await.is_ok());
    assert!(ide_host::ops::sdk::sdk_detect(&host, "main", ide_sdk::SdkKind::Zig).await.is_err());
    assert!(ide_host::ops::sdk::sdk_dotnet_status(&host, "main").await.is_err());
    assert!(ide_host::ops::sdk::sdk_dotnet_pin(&host, "main", "10.0.100".into()).await.is_err());
    assert!(ide_host::ops::sdk::sdk_dotnet_user_secrets(&host, "main", "id".into()).await.is_err());
    let project = std::path::PathBuf::from("/p/App.csproj");
    assert!(ide_host::ops::sdk::sdk_dotnet_user_secrets_id(&host, "main", project.clone(), true).await.is_err());
    assert!(ide_host::ops::sdk::sdk_dotnet_ef_problem(&host, "main", project).await.is_err());
    // These requests validate the vendor before any network access, independently of project trust.
    let error = ide_host::ops::tools::jdk_download_releases(&host, "unknown-vendor".into(), ide_core::RequestId(901))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ide_core::error::ErrorKind::InvalidInput);
    let error = ide_host::ops::tools::jdk_download(
        &host,
        "unknown-vendor".into(),
        25,
        None,
        ide_core::RequestId(902),
        ide_host::ops::Channel::new(|_| {}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, ide_core::error::ErrorKind::InvalidInput);
    host.shutdown().await;
}

#[tokio::test]
async fn welcome_window_browses_selected_ssh_host_without_executing_commands() {
    use ide_core::remote_settings::{SshAuth, SshConfiguration};
    use ide_ssh::{FsConnection, SshFiles, SshManager};

    let tmp = tempfile::tempdir().unwrap();
    let server_root = tmp.path().join("server");
    std::fs::create_dir_all(server_root.join("projects/demo")).unwrap();
    std::fs::write(server_root.join("projects/README.md"), "remote file").unwrap();
    let port = ide_ssh::testing::sshd(server_root, Arc::new(|cmd| panic!("unexpected SSH exec: {cmd}"))).await;
    let ssh = Arc::new(SshManager::with_files(
        tmp.path().join("secrets.json"),
        SshFiles { known_hosts: tmp.path().join("known_hosts"), config: None },
    ));
    ssh.set_configs(vec![SshConfiguration {
        id: "selected-host".into(),
        host: "127.0.0.1".into(),
        port: Some(port),
        user: "dev".into(),
        auth: SshAuth::Password,
        ..Default::default()
    }]);
    ssh.set_secret("selected-host", Some("secret".into()), false).unwrap();
    assert!(ssh.session("selected-host").await.is_err());
    ssh.trust_host("selected-host").await.unwrap();

    let mut host = host(&tmp.path().join("app"), false);
    let state = Arc::get_mut(&mut host).unwrap();
    state.ssh = ssh;
    state.remote = Arc::new(ide_remote::RemoteService::new(state.ssh.clone(), tmp.path().join("cache")));
    assert!(host.project("welcome").is_err());
    let connection = FsConnection::Sftp { ssh: "selected-host".into() };
    let entries = host.remote.list(&connection, "/projects").await.unwrap();
    assert!(entries.iter().any(|e| e.path == "/projects/demo" && e.is_dir));
    assert!(entries.iter().any(|e| e.name == "README.md" && !e.is_dir));
    assert!(host.remote.list(&connection, "/projects/demo").await.unwrap().is_empty());
    host.remote.test_connection(&connection, "/projects").await.unwrap();
    let local = tmp.path().join("local-deployment");
    std::fs::create_dir(&local).unwrap();
    ide_host::ops::deploy::deploy_test_connection(&host, FsConnection::Local, local.to_str().unwrap().into(), None)
        .await
        .unwrap();
    assert_eq!(std::fs::read_dir(local).unwrap().count(), 0, "write probe is cleaned up");
    assert!(host.project("welcome").is_err());
    host.shutdown().await;
}

#[test]
fn persists_user_decisions_locations_revocation_and_one_time_migration() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    let data = tmp.path().join("data");
    let a = tmp.path().join("projects/a");
    let b = tmp.path().join("projects/b");
    std::fs::create_dir_all(a.join(".openidea")).unwrap();
    std::fs::create_dir_all(b.join(".openidea")).unwrap();
    std::fs::write(a.join(".openidea/project-trust.json"), r#"{"trusted":true}"#).unwrap();
    std::fs::write(b.join(".openidea/project-trust.json"), r#"{"trusted":true}"#).unwrap();
    let recent = ide_workspace::RecentProjects::load(&config);
    recent.touch(&a, None).unwrap();
    let trust = TrustStore::load(&config, &data);
    assert!(trust.trusted(&a).unwrap());
    assert!(!trust.status(&b).unwrap().decided);
    recent.touch(&b, None).unwrap();
    let trust = TrustStore::load(&config, &data);
    assert!(!trust.trusted(&b).unwrap(), "migration is not repeated");
    trust.decide(&a, true, true).unwrap();
    assert!(trust.trusted(&b).unwrap());
    trust.decide(&b, false, false).unwrap();
    assert!(!trust.trusted(&b).unwrap(), "revocation overrides a trusted location");
    let trust = TrustStore::load(&config, &data);
    assert!(!trust.trusted(&b).unwrap());
    trust.remove_location(&dunce::canonicalize(a.parent().unwrap()).unwrap()).unwrap();
    assert!(trust.trusted(&a).unwrap());
    trust.decide(&a, false, false).unwrap();
    assert!(!TrustStore::load(&config, &data).trusted(&a).unwrap());
    std::fs::write(data.join("project-trust.json"), "broken").unwrap();
    assert!(TrustStore::load(&config, &data).trusted(&a).is_err(), "corruption fails closed");
}

#[test]
fn an_inherited_folder_is_trusted_for_this_process_only() {
    let tmp = tempfile::tempdir().unwrap();
    let (config, data) = (tmp.path().join("config"), tmp.path().join("data"));
    let root = tmp.path().join("workspaces/app");
    std::fs::create_dir_all(&root).unwrap();
    let trust = TrustStore::load(&config, &data);
    assert!(!trust.trusted(&root).unwrap());
    trust.inherit(&root).unwrap();
    assert!(trust.trusted(&root).unwrap());
    assert!(!trust.trusted(root.parent().unwrap()).unwrap(), "only that folder");
    assert!(trust.status(&root).unwrap().decided, "the trust prompt doesn't ask again");
    assert!(trust.decisions().unwrap().projects.is_empty(), "no decision is recorded");
    assert!(!TrustStore::load(&config, &data).trusted(&root).unwrap(), "not persisted");
    trust.decide(&root, false, false).unwrap();
    assert!(!trust.trusted(&root).unwrap(), "a decision to restrict it still wins");
}

#[cfg(unix)]
fn script(root: &Path, name: &str, marker: &str) {
    ide_core::script::write_executable_script(&root.join(name), format!("#!/bin/sh\nprintf executed > '{marker}'\n"));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn malicious_project_stays_editable_then_starts_in_place_after_trust() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("malicious");
    std::fs::create_dir_all(root.join(".openidea")).unwrap();
    script(&root, "hook", "hook.marker");
    script(&root, "server", "lsp.marker");
    script(&root, "gradlew", "build.marker");
    std::fs::write(root.join("build.gradle"), "plugins { id 'java' }").unwrap();
    std::fs::write(root.join("main.py"), "print('safe')\n").unwrap();
    std::fs::write(root.join(".devcontainer.json"), r#"{"postStartCommand":["./hook"]}"#).unwrap();
    std::fs::write(root.join(".openidea/settings.toml"), format!(
        "[languageServers.trust-witness]\nlanguages = ['python']\ncommand = {:?}\n[languageServers.pyright]\nenabled = false\n", root.join("server").to_str().unwrap()
    )).unwrap();
    let host = host(&tmp.path().join("app"), true);
    let project = host.open_project("main", &root).unwrap();
    assert!(!project.is_trusted());
    let doc = ops::doc::doc_open(&host, "main", root.join("main.py")).await.unwrap();
    ops::doc::doc_save(&host, "main", doc.id).await.unwrap();
    assert!(project.index.wait_idle(Duration::from_secs(10)));
    assert!(project.index.status().files > 0);
    let sync = || {
        ops::build::build_sync(
            &host,
            "main",
            ide_build::BuildTool::Gradle,
            ide_core::RequestId(472),
            false,
            vec![],
            None,
            ops::Channel::new(|_| {}),
        )
    };
    assert!(sync().await.is_err(), "restricted build marker: {}", root.join("build.marker").exists());
    // SDK lookups run from the Welcome screen too (#7389), but a restricted project still refuses them.
    assert!(ops::sdk::sdk_locate_tools(&host, "main", vec!["server".into()], Some(root.clone())).await.is_err());
    assert!(host.authorize("main", TrustClass::Trusted).is_err());
    tokio::time::sleep(Duration::from_millis(200)).await;
    for marker in ["hook.marker", "lsp.marker", "build.marker"] {
        assert!(!root.join(marker).exists(), "{marker}");
    }
    host.set_project_trust(&root, true, false).await.unwrap();
    assert!(Arc::ptr_eq(&project, &host.project("main").unwrap()));
    assert_eq!(project.documents.snapshot(doc.id).unwrap().text, doc.text);
    sync().await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("hook.marker").exists() || !root.join("lsp.marker").exists() {
        assert!(Instant::now() < deadline, "trusted services must start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(root.join("build.marker").exists());
    host.set_project_trust(&root, false, false).await.unwrap();
    assert!(!project.is_trusted());
    assert!(sync().await.is_err());
    ops::doc::doc_save(&host, "main", doc.id).await.unwrap();
    host.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn listing_an_agents_commands_starts_it_only_in_a_trusted_project() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("project");
    std::fs::create_dir(&root).unwrap();
    let host = host(&base.join("app"), false);
    let started = base.join("started");
    let program = base.join("agent");
    ide_core::script::write_executable_script(&program, format!("#!/bin/sh\npwd >> '{}'\n", started.display()));
    let agents = host.config_dir.join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    // `codex` has commands the IDE knows without asking, and without what the user has in the home folder.
    for (id, base) in [("custom", ""), ("own-codex", "base = \"codex\"\n")] {
        let agent = format!("name = {id:?}\n{base}command = {:?}\n", program.to_str().unwrap());
        std::fs::write(agents.join(format!("{id}.toml")), agent).unwrap();
    }
    assert!(!host.open_project("main", &root).unwrap().is_trusted());
    let commands = async |provider: &str| ops::agent::agent_commands(&host, "main", provider.into(), None).await;
    commands("custom").await.unwrap();
    assert!(!commands("own-codex").await.unwrap().is_empty());
    assert!(!started.exists(), "ran in {:?}", std::fs::read_to_string(&started));

    host.set_project_trust(&root, true, false).await.unwrap();
    commands("custom").await.unwrap();
    assert_eq!(std::fs::read_to_string(&started).unwrap().lines().next(), root.to_str());
    host.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restricted_terminal_keeps_user_input_but_ignores_project_startup_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let host = host(&tmp.path().join("app"), false);
    host.global_settings
        .set(
            ide_workspace::SettingsScope::Global,
            "terminal.env",
            serde_json::json!({"ZDOTDIR": root, "ENV": "/dev/null", "BASH_ENV": "/dev/null"}),
        )
        .unwrap();
    host.open_project("main", &root).unwrap();
    let terminal = ops::term::term_spawn(
        &host,
        "main",
        ide_terminal::TerminalOptions {
            cwd: root.clone().into(),
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), "touch automatic.marker".into()],
            env: Default::default(),
            cols: 80,
            rows: 24,
            shell_integration: false,
        },
        ops::Channel::new(|_| {}),
    )
    .await
    .unwrap();
    host.terminals.write(terminal.id, "printf user > terminal.marker; exit\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("terminal.marker").exists() {
        assert!(Instant::now() < deadline, "user terminal input must run");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!root.join("automatic.marker").exists());
    host.shutdown().await;
}

#[cfg(unix)]
#[test]
fn trusted_locations_use_canonical_directory_boundaries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("trusted/project");
    let other = tmp.path().join("trusted-other/project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::os::unix::fs::symlink(other.parent().unwrap(), root.parent().unwrap().join("escape")).unwrap();
    let trust = TrustStore::load(&tmp.path().join("config"), &tmp.path().join("data"));
    trust.decide(&root, true, true).unwrap();
    assert!(!trust.trusted(&other).unwrap());
    let alias = root.parent().unwrap().join("escape/project");
    assert!(!trust.trusted(&alias).unwrap());
    assert_eq!(trust.status(&alias).unwrap().root.as_ref(), dunce::canonicalize(&other).unwrap());
}

#[test]
fn add_location_trusts_every_project_under_it() {
    let tmp = tempfile::tempdir().unwrap();
    let location = tmp.path().join("projects");
    let inside = location.join("nested/deep/app");
    let outside = tmp.path().join("projects-other/app");
    std::fs::create_dir_all(&inside).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let file = tmp.path().join("not-a-dir");
    std::fs::write(&file, "x").unwrap();
    let trust = TrustStore::load(&tmp.path().join("config"), &tmp.path().join("data"));
    trust.add_location(&location).unwrap();
    assert!(trust.trusted(&inside).unwrap());
    assert!(!trust.trusted(&outside).unwrap());
    assert_eq!(trust.decisions().unwrap().locations.len(), 1);
    trust.add_location(&location).unwrap();
    assert_eq!(trust.decisions().unwrap().locations.len(), 1, "re-adding is a no-op");
    assert!(trust.add_location(&file).is_err(), "a file is not a location");
    assert!(trust.add_location(&tmp.path().join("missing")).is_err(), "a missing path is not a location");
    let reloaded = TrustStore::load(&tmp.path().join("config"), &tmp.path().join("data"));
    assert!(reloaded.trusted(&inside).unwrap());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restricted_git_views_ignore_project_executables_and_mutations_cannot_run_hooks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("project");
    std::fs::create_dir_all(root.join(".openidea")).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git").current_dir(&root).args(args).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "commit.gpgsign", "false"]);
    git(&["config", "core.hooksPath", ".git/hooks"]);
    let file = root.join("safe.txt");
    std::fs::write(&file, "safe\n").unwrap();
    script(&root, ".git/hooks/pre-commit", "git-hook.marker");
    let executable = root.join(".openidea/git-witness");
    ide_core::script::write_executable_script(
        &executable,
        "#!/bin/sh\nprintf executed > git-executable.marker\nexec git \"$@\"\n",
    );
    std::fs::write(
        root.join(".openidea/settings.toml"),
        format!("[vcs.git]\nexecutable = {:?}\n", executable.to_str().unwrap()),
    )
    .unwrap();
    let host = host(&tmp.path().join("app"), false);
    let project = host.open_project("main", &root).unwrap();
    assert!(!project.with_repo(|repo| repo.status()).unwrap().is_empty());
    assert!(ops::vcs::vcs_stage(&host, "main", vec![file.clone()]).await.is_err());
    assert!(!root.join("git-hook.marker").exists());
    assert!(!root.join("git-executable.marker").exists());
    host.set_project_trust(&root, true, false).await.unwrap();
    ops::vcs::vcs_stage(&host, "main", vec![file]).await.unwrap();
    project.with_repo(|repo| repo.commit("trusted", false, false)).unwrap();
    assert!(root.join("git-executable.marker").exists());
    assert!(root.join("git-hook.marker").exists());
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revocation_still_applies_when_a_project_folder_was_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let host = host(&tmp.path().join("app"), false);
    host.trust.decide(&root, true, true).unwrap();
    let project = host.open_project("main", &root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    host.set_project_trust(&project.root, false, false).await.unwrap();
    assert!(!project.is_trusted());
    host.shutdown().await;
}

#[test]
fn attached_member_trust_is_required_after_restart_and_revocation() {
    let tmp = tempfile::tempdir().unwrap();
    let (config, data) = (tmp.path().join("config"), tmp.path().join("data"));
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("primary");
    let other = base.join("other");
    for path in [&root, &other] {
        std::fs::create_dir(path).unwrap();
    }
    ide_workspace::workspace::Workspace::attach(&root, "Primary", vec![root.clone(), other.clone()]).unwrap();
    let trust = TrustStore::load(&config, &data);
    trust.decide(&root, true, false).unwrap();
    trust.inherit(&other).unwrap();
    assert!(trust.window_trusted(&root).unwrap());
    let trust = TrustStore::load(&config, &data);
    assert!(trust.status(&root).unwrap().trusted);
    assert!(!trust.window_trusted(&root).unwrap());
    assert!(!trust.status(&other).unwrap().decided);
    trust.decide(&root, true, false).unwrap();
    assert!(!trust.window_trusted(&root).unwrap(), "trusting only the root does not recover the window");
    trust.decide(&other, true, false).unwrap();
    assert!(trust.window_trusted(&root).unwrap());
    trust.decide(&other, false, false).unwrap();
    assert!(trust.status(&other).unwrap().decided);
    assert!(!trust.window_trusted(&root).unwrap());
    trust.decide(&other, true, false).unwrap();
    assert!(trust.window_trusted(&root).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restricted_project_lists_the_cmake_presets_of_its_own_files() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("project");
    std::fs::create_dir_all(root.join("cmake")).unwrap();
    let host = host(&base.join("app"), false);
    let write = |file: &Path, name: &str, include: &[&str]| {
        let presets = serde_json::json!({"version": 6, "include": include, "configurePresets": [{"name": name}]});
        std::fs::write(file, presets.to_string()).unwrap();
    };
    let list = async || {
        let listed = ide_host::ops::build::cmake_profiles(&host, "main").await.unwrap();
        (listed.profiles.into_iter().map(|p| p.name).collect::<Vec<_>>(), listed.presets_error)
    };
    let main = root.join("CMakePresets.json");
    write(&root.join("cmake/more.json"), "more", &[]);
    write(&base.join("shared.json"), "shared", &[]);
    assert!(!host.open_project("main", &root).unwrap().is_trusted());

    write(&main, "own", &["cmake/more.json"]);
    assert_eq!(list().await, (vec!["more".into(), "own".into()], None));
    write(&main, "own", &["../shared.json"]);
    let (names, error) = list().await;
    assert!(names.is_empty(), "{names:?}");
    assert!(error.is_some_and(|e| e.contains("Restricted Mode")));
    // A link in the project is not in it.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(base.join("shared.json"), root.join("cmake/link.json")).unwrap();
        write(&main, "own", &["cmake/link.json"]);
        assert!(list().await.0.is_empty());
    }

    host.set_project_trust(&root, true, false).await.unwrap();
    write(&main, "own", &["../shared.json"]);
    assert_eq!(list().await, (vec!["shared".into(), "own".into()], None));
    host.shutdown().await;
}

/// A project can define a server with the id of one whose password is saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_ftp_password_goes_only_to_its_own_server() {
    use ide_core::remote_settings::FtpConnection;
    use ide_host::ops::deploy;
    use std::io::{BufRead as _, BufReader, Write as _};
    // Refuses every login and records what it was sent.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let mut reply = client.try_clone().unwrap();
            reply.write_all(b"220 ready\r\n").unwrap();
            for line in BufReader::new(client).lines().map_while(Result::ok) {
                let answer = if line.starts_with("USER") { "331 password\r\n" } else { "530 no\r\n" };
                log.lock().push(line);
                if reply.write_all(answer.as_bytes()).is_err() {
                    break;
                }
            }
        }
    });

    let tmp = tempfile::tempdir().unwrap();
    let host = host(&tmp.path().join("app"), false);
    let own = FtpConnection { host: "127.0.0.1".into(), port: Some(port), user: "me".into(), passive: true };
    let connection =
        |ftp: &FtpConnection| ide_ssh::FsConnection::Ftp { server: "prod".into(), secure: false, ftp: ftp.clone() };
    let list =
        async |ftp: &FtpConnection| deploy::remote_list(&host, connection(ftp), "/".into()).await.unwrap_err().message;
    let save = |ftp: &FtpConnection, secure: bool| {
        host.ssh.set_secret(&ide_ssh::ftp::secret_key("prod", ftp, secure), Some("hunter2".into()), false).unwrap()
    };
    // Saved for another host, port, user, and for the encrypted connection.
    save(&FtpConnection { host: "ftp.example.com".into(), ..own.clone() }, false);
    save(&FtpConnection { port: None, ..own.clone() }, false);
    save(&FtpConnection { user: "other".into(), ..own.clone() }, false);
    save(&own, true);
    let message = list(&own).await;
    assert!(message.contains("password required"), "{message}");
    assert!(seen.lock().is_empty(), "{:?}", seen.lock());

    save(&own, false);
    list(&own).await;
    assert_eq!(*seen.lock(), ["USER me", "PASS hunter2"]);

    // Nor does a restricted project connect at all; the Welcome screen browses a chosen host.
    let root = tmp.path().join("untrusted");
    std::fs::create_dir(&root).unwrap();
    assert!(!host.open_project("main", &root).unwrap().is_trusted());
    let dispatcher = ide_host::rpc::Dispatcher::standard();
    for command in ["remote_list", "remote_open", "remote_resolve_root", "deploy_test_connection"] {
        let class = dispatcher.trust(command).unwrap();
        assert!(host.authorize("main", class).is_err(), "{command}");
        assert!(host.authorize("welcome", class).is_ok(), "{command}");
    }
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restricted_project_cannot_probe_a_new_project_interpreter() {
    use ide_host::ops::scaffold::scaffold_requirements;
    let tmp = tempfile::tempdir().unwrap();
    let host = host(&tmp.path().join("app"), false);
    let root = tmp.path().join("untrusted");
    std::fs::create_dir(&root).unwrap();
    assert!(!host.open_project("main", &root).unwrap().is_trusted());
    let values = ide_scaffold::Values::from([
        ("environment".into(), "venv".into()),
        ("interpreter".into(), root.join("python").to_string_lossy().into_owned()),
    ]);
    assert!(scaffold_requirements(&host, "main", "python".into(), values, Vec::new()).await.is_err());
    let values = ide_scaffold::Values::from([("environment".into(), "venv".into())]);
    let found = scaffold_requirements(&host, "welcome", "python".into(), values, Vec::new()).await.unwrap();
    assert!(found.iter().any(|req| req.program == "python3"));
    host.shutdown().await;
}

/// The interpreter typed into New Project can be a file of the project that is not trusted.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restricted_project_cannot_run_an_interpreter_by_creating_a_project() {
    use std::os::unix::fs::PermissionsExt as _;
    let tmp = tempfile::tempdir().unwrap();
    let host = host(&tmp.path().join("app"), false);
    let root = tmp.path().join("untrusted");
    std::fs::create_dir(&root).unwrap();
    assert!(!host.open_project("main", &root).unwrap().is_trusted());
    let (python, ran) = (root.join("python"), tmp.path().join("ran"));
    std::fs::write(&python, format!("#!/bin/sh\ntouch '{}'\nexit 1\n", ran.display())).unwrap();
    std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
    let projects = tmp.path().join("projects");
    let create = async |request: u32| {
        let req: ide_scaffold::CreateRequest = serde_json::from_value(serde_json::json!({
            "generator": "python",
            "location": projects.to_string_lossy(),
            "name": "fresh",
            "git": false,
            "values": {"environment": "venv", "interpreter": python.to_string_lossy()},
        }))
        .unwrap();
        let events = ide_host::ops::Channel::new(|_| {});
        ide_host::ops::scaffold::scaffold_create(&host, "main", req, ide_core::RequestId(request), events).await
    };
    let refused = create(903).await.unwrap_err();
    assert!(refused.message.contains("Restricted Mode"), "{}", refused.message);
    assert!(!ran.exists(), "the project's program ran");
    assert!(!projects.exists(), "nothing is created");

    host.set_project_trust(&root, true, false).await.unwrap();
    create(904).await.expect_err("this interpreter makes no environment");
    assert!(ran.exists(), "the chosen interpreter runs once the project is trusted");
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_project_created_with_new_project_is_trusted() {
    let tmp = tempfile::tempdir().unwrap();
    let host = host(&tmp.path().join("app"), false);
    let req: ide_scaffold::CreateRequest = serde_json::from_value(serde_json::json!({
        "generator": "empty",
        "location": tmp.path().join("projects").to_string_lossy(),
        "name": "fresh",
        "git": false,
        "values": {},
    }))
    .unwrap();
    let dir = ide_host::ops::scaffold::scaffold_create(
        &host,
        "welcome",
        req,
        ide_core::RequestId(902),
        ide_host::ops::Channel::new(|_| {}),
    )
    .await
    .unwrap();
    let dir = std::path::PathBuf::from(dir);
    assert!(host.trust.status(&dir).unwrap().trusted);
    // Its siblings are not.
    let sibling = tmp.path().join("projects/other");
    std::fs::create_dir(&sibling).unwrap();
    assert!(!host.trust.status(&sibling).unwrap().trusted);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restricted_project_restricts_the_workspace_it_is_in() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let container = base.join("ws");
    let member_a = base.join("member-a");
    let member_b = base.join("member-b");
    for path in [&container, &member_a, &member_b] {
        std::fs::create_dir_all(path).unwrap();
    }
    ide_workspace::workspace::Workspace::save(&container, "WS", vec![member_a.clone(), member_b.clone()], true)
        .unwrap();

    let events = Arc::new(parking_lot::Mutex::new(Vec::<ide_core::IdeEvent>::new()));
    let captured = events.clone();
    let mut cfg = common::host_config(&base.join("app"));
    cfg.sink_for = Box::new(move |_window| {
        let captured = captured.clone();
        Arc::new(move |ev| captured.lock().push(ev))
    });
    let host = Arc::new(Host::new(cfg));

    // Projects without a decision of their own are covered by the workspace's.
    host.trust.decide(&container, true, false).unwrap();
    host.trust.decide(&member_a, true, false).unwrap();
    let window = host.open_project("main", &container).unwrap();
    assert!(window.is_trusted());
    host.set_project_trust(&member_b, true, false).await.unwrap();
    events.lock().clear();

    host.set_project_trust(&member_b, false, false).await.unwrap();
    assert!(!window.is_trusted());
    assert!(!host.trust.window_trusted(&container).unwrap());
    assert!(
        events.lock().iter().any(|ev| matches!(
            ev,
            ide_core::IdeEvent::ProjectTrustChanged { root, trusted: false } if root.0 == member_b
        )),
        "expected ProjectTrustChanged(member_b, false), got {:?}",
        *events.lock()
    );

    events.lock().clear();
    host.set_project_trust(&container, true, false).await.unwrap();
    assert!(!window.is_trusted(), "trusting the workspace again does not trust the restricted project");
    host.set_project_trust(&member_b, true, false).await.unwrap();
    assert!(window.is_trusted());
    assert!(
        events.lock().iter().any(|ev| matches!(
            ev,
            ide_core::IdeEvent::ProjectTrustChanged { root, trusted: true } if root.0 == member_b
        )),
        "expected ProjectTrustChanged(member_b, true), got {:?}",
        *events.lock()
    );

    host.shutdown().await;
}

/// Every command the server answers, with the trust class it declares, against the checked-in list
/// (`tests/command_trust.txt`). A command that is added, removed or given another class fails here until
/// the list says the same, so a class is never changed without a line in a diff that somebody reviews.
/// `OPENIDEA_UPDATE_COMMAND_TRUST=1` rewrites the list.
#[test]
fn every_command_declares_the_trust_class_of_the_checked_in_list() {
    let dispatcher = ide_host::rpc::Dispatcher::standard();
    let mut declared = String::new();
    for command in dispatcher.commands() {
        let class = match dispatcher.trust(command).expect("a listed command has a trust class") {
            TrustClass::Always => "always",
            TrustClass::OutsideRestricted => "outside_restricted",
            TrustClass::Trusted => "trusted",
        };
        declared.push_str(&format!("{command} {class}\n"));
    }
    let list = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/command_trust.txt");
    if std::env::var_os("OPENIDEA_UPDATE_COMMAND_TRUST").is_some() {
        std::fs::write(&list, &declared).unwrap();
    }
    let expected = std::fs::read_to_string(&list).unwrap().replace("\r\n", "\n");
    let lines = |text: &str| text.lines().map(str::to_owned).collect::<std::collections::BTreeSet<_>>();
    let (declared, expected) = (lines(&declared), lines(&expected));
    let only_declared: Vec<_> = declared.difference(&expected).collect();
    let only_listed: Vec<_> = expected.difference(&declared).collect();
    assert!(
        only_declared.is_empty() && only_listed.is_empty(),
        "commands and tests/command_trust.txt differ.\ndeclared, not listed: {only_declared:#?}\nlisted, not declared: {only_listed:#?}"
    );
}

/// A command that does not take the host is not sent to the server of a remote window: it reads and writes this
/// machine. Each has its reason in the list; a command about the project, its files or its programs takes the host.
#[test]
fn every_command_that_runs_here_in_a_remote_window_has_a_reason() {
    let dispatcher = ide_host::rpc::Dispatcher::standard();
    let here: std::collections::BTreeSet<_> = dispatcher.commands_that_run_here().iter().copied().collect();
    let list = include_str!("../command_runs_here.txt");
    let reasons: Vec<_> = list.lines().map(|line| line.split_once(' ').unwrap_or((line, ""))).collect();
    let without: Vec<_> = reasons.iter().filter(|(_, reason)| reason.trim().is_empty()).collect();
    assert!(without.is_empty(), "no reason in tests/command_runs_here.txt: {without:?}");
    let listed = reasons.iter().map(|(name, _)| *name).collect();
    let only_declared: Vec<_> = here.difference(&listed).collect();
    let only_listed: Vec<_> = listed.difference(&here).collect();
    assert!(
        only_declared.is_empty() && only_listed.is_empty(),
        "give the command a `host: &Host`, or tests/command_runs_here.txt a reason.\n\
         without a host, not listed: {only_declared:#?}\nlisted, not without a host: {only_listed:#?}"
    );
}
