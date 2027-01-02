//! Appending a word to a custom dictionary file (Typo › Save to '…').
use ide_core::NullSink;
use ide_host::ops;
use ide_host::{Host, HostConfig};
use ide_workspace::SettingsScope;
use std::path::Path;
use std::sync::Arc;

fn host(base: &Path) -> Arc<Host> {
    Arc::new(Host::new(HostConfig {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        local_data_dir: base.join("data"),
        languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
        syntax: Arc::default(),
        sink_for: Box::new(|_| Arc::new(NullSink)),
        owner: |w| w,
        runtime: tokio::runtime::Handle::current(),
        project_environment: false,
    }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saves_words_to_configured_project_dictionaries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let host = host(&tmp.path().join("app"));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap();
    host.project("main")
        .unwrap()
        .settings
        .set(SettingsScope::Global, "spelling.customDictionaries", serde_json::json!([" docs/team.dic "]))
        .unwrap();

    // A missing file is created as a plain word list.
    let file =
        ops::spell::spell_save_to_dictionary(&host, "main", "docs/team.dic".into(), "Pyorm".into()).await.unwrap();
    assert_eq!(file, root.join("docs/team.dic").to_string_lossy());
    assert_eq!(std::fs::read_to_string(root.join("docs/team.dic")).unwrap(), "Pyorm\n");

    // A second word is appended; the first stays.
    ops::spell::spell_save_to_dictionary(&host, "main", "docs/team.dic".into(), "mesage".into()).await.unwrap();
    assert_eq!(std::fs::read_to_string(root.join("docs/team.dic")).unwrap(), "Pyorm\nmesage\n");

    // The same word again changes nothing and reports no file.
    let file =
        ops::spell::spell_save_to_dictionary(&host, "main", "docs/team.dic".into(), "MESAGE".into()).await.unwrap();
    assert_eq!(file, "");
    assert_eq!(std::fs::read_to_string(root.join("docs/team.dic")).unwrap(), "Pyorm\nmesage\n");

    // A file without a final newline is joined with one.
    std::fs::write(root.join("docs/team.dic"), "Pyorm\nmesage").unwrap();
    ops::spell::spell_save_to_dictionary(&host, "main", "docs/team.dic".into(), "wrng".into()).await.unwrap();
    assert_eq!(std::fs::read_to_string(root.join("docs/team.dic")).unwrap(), "Pyorm\nmesage\nwrng\n");

    assert!(ops::spell::spell_save_to_dictionary(&host, "main", "arbitrary.txt".into(), "kurz".into()).await.is_err());
    assert!(!root.join("arbitrary.txt").exists());

    // Not a word: no file is written.
    assert!(
        ops::spell::spell_save_to_dictionary(&host, "main", "docs/team.dic".into(), "two words".into()).await.is_err()
    );
    assert!(ops::spell::spell_save_to_dictionary(&host, "main", "docs/team.dic".into(), "123".into()).await.is_err());
    let dictionary = root.join("docs/team.dic");
    std::fs::write(&dictionary, [0xff, b'\n']).unwrap();
    assert!(ops::spell::spell_save_to_dictionary(&host, "main", "docs/team.dic".into(), "kurz".into()).await.is_err());
    assert_eq!(std::fs::read(&dictionary).unwrap(), [0xff, b'\n']);
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hunspell_dictionary_keeps_its_word_count_line() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let host = host(&tmp.path().join("app"));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap();
    host.project("main")
        .unwrap()
        .settings
        .set(SettingsScope::Global, "spelling.customDictionaries", serde_json::json!(["de_TEST.dic"]))
        .unwrap();

    std::fs::write(root.join("de_TEST.dic"), "\u{feff}# Test\r\n2\r\npyorm\r\nmesage").unwrap();
    std::fs::write(root.join("de_TEST.aff"), "SET UTF-8\n").unwrap();
    ops::spell::spell_save_to_dictionary(&host, "main", "de_TEST.dic".into(), "kurz".into()).await.unwrap();
    // The count line tracks the words, the entries keep their order.
    assert_eq!(
        std::fs::read_to_string(root.join("de_TEST.dic")).unwrap(),
        "\u{feff}# Test\r\n3\r\npyorm\r\nmesage\r\nkurz\r\n"
    );

    let dictionary = root.join("de_TEST.dic");
    let speller = ide_spell::Speller::new(std::iter::empty::<&str>(), std::slice::from_ref(&dictionary));
    assert!(speller.is_correct("mesage"));
    assert!(speller.is_correct("kurz"));

    // Without an .aff beside it, the same file is a word list: no count line.
    std::fs::remove_file(root.join("de_TEST.aff")).unwrap();
    std::fs::write(&dictionary, "3\npyorm\nmesage\nkurz\n").unwrap();
    ops::spell::spell_save_to_dictionary(&host, "main", "de_TEST.dic".into(), "wrng".into()).await.unwrap();
    assert_eq!(std::fs::read_to_string(root.join("de_TEST.dic")).unwrap(), "3\npyorm\nmesage\nkurz\nwrng\n");
    host.shutdown().await;
}

/// Each dictionary lists one word that is otherwise a typo.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restricted_project_brings_only_dictionaries_within_its_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("project");
    std::fs::create_dir_all(root.join(".openidea")).unwrap();
    let (own, outside, user) = (root.join("team.txt"), base.join("outside.txt"), base.join("user.txt"));
    for (file, word) in [(&own, "ownwrod"), (&outside, "outsidewrod"), (&user, "userwrod")] {
        std::fs::write(file, format!("{word}\n")).unwrap();
    }
    let names = ["team.txt", "../outside.txt", outside.to_str().unwrap(), user.to_str().unwrap()];
    std::fs::write(
        root.join(".openidea/settings.toml"),
        format!("[spelling]\ncustomDictionaries = {}\n", serde_json::json!(names)),
    )
    .unwrap();
    std::fs::write(root.join("a.md"), "ownwrod outsidewrod userwrod\n").unwrap();
    let host = host(&base.join("app"));
    host.global_settings
        .set(SettingsScope::Global, "spelling.customDictionaries", serde_json::json!([names[3]]))
        .unwrap();
    assert!(!host.open_project("main", &root).unwrap().is_trusted());
    let doc = ops::doc::doc_open(&host, "main", root.join("a.md")).await.unwrap().id;
    let typos = async |request: u32| {
        let found = ops::spell::spell_check(&host, "main", doc, Default::default(), ide_core::RequestId(request)).await;
        found.unwrap().into_iter().map(|t| t.word).collect::<Vec<_>>()
    };
    let save =
        async |entry: &str| ops::spell::spell_save_to_dictionary(&host, "main", entry.into(), "kurz".into()).await;

    assert_eq!(typos(1).await, ["outsidewrod"]);
    for entry in [names[1], names[2]] {
        assert!(save(entry).await.unwrap_err().message.contains("Restricted Mode"), "{entry}");
    }
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outsidewrod\n");
    for (entry, file) in [(names[0], &own), (names[3], &user)] {
        save(entry).await.unwrap();
        assert!(std::fs::read_to_string(file).unwrap().ends_with("kurz\n"), "{entry}");
    }
    // A link in the project is not in it.
    #[cfg(unix)]
    {
        for target in [outside.clone(), base.join("missing.txt")] {
            std::fs::remove_file(&own).unwrap();
            std::os::unix::fs::symlink(&target, &own).unwrap();
            assert!(save(names[0]).await.is_err(), "{}", target.display());
        }
        assert!(!base.join("missing.txt").exists());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outsidewrod\n");
    }

    host.set_project_trust(&root, true, false).await.unwrap();
    assert!(!typos(2).await.contains(&"outsidewrod".to_owned()));
    save(names[1]).await.unwrap();
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outsidewrod\nkurz\n");
    host.shutdown().await;
}
