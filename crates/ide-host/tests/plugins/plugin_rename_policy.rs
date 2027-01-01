//! `rename-policy` (API 1.27): a plugin refuses renames and checks new names before any edit is computed.
use crate::common;

use ide_core::{Pos, RequestId, error::ErrorKind};
use ide_host::{
    Host, HostConfig, ops,
    plugins::{Consent, PluginHost, navigation::Snapshot, set_editor_providers},
};
use ide_plugin::{Invocation, Limits};
use std::{path::Path, sync::Arc};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn indexed_rename_policy_vetoes_and_validates_before_edit_computation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let first = root.join("definition.idx");
    let guarded = root.join("guarded.idx");
    let other = root.join("other.idx");
    let source = "def route\nref route\n";
    let protected = "def protected\n";
    let unrelated = "def other\nref protected\n";
    for (path, text) in [(&first, source), (&guarded, protected), (&other, unrelated)] {
        std::fs::write(path, text).unwrap();
    }
    let host = Host::new(HostConfig { local_data_dir: root.join("local"), ..common::host_config(&root) });
    host.set_project_trust(&root, true, false).await.unwrap();
    let project = host.open_project("main", &root).unwrap();
    let plugins = Arc::new(
        PluginHost::new(
            root.join("plugins"),
            Arc::new(|_: Option<&str>, _| {}),
            Limits {
                edit_soft: std::time::Duration::from_secs(3),
                edit_hard: std::time::Duration::from_secs(5),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    plugins.set_project_policy(Arc::new(|_| true));
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures");
    plugins.install_from_dir(&fixtures.join("indexer"), &Consent::all()).unwrap();
    plugins.install_from_dir(&fixtures.join("rename-policy"), &Consent::all()).unwrap();
    set_editor_providers(Some(&plugins));
    let a = project.documents.open(&first).unwrap();
    let b = project.documents.open(&guarded).unwrap();
    let c = project.documents.open(&other).unwrap();
    for (path, text, version) in
        [(&first, source, a.version), (&guarded, protected, b.version), (&other, unrelated, c.version)]
    {
        plugins
            .index_navigation(
                &project.root,
                Snapshot { path, text, version: Some(version), symbols: &[], scope: "app" },
                Invocation {
                    client: Some("main".into()),
                    workspace_root: Some(project.root.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let at = Pos::new(0, 4);
    let veto = ops::lsp::lsp_prepare_rename(&host, "main", b.id, at).await.unwrap_err();
    assert_eq!(veto.kind, ErrorKind::InvalidInput);
    assert!(veto.message.contains("generated alias"));
    let referenced_veto = ops::lsp::lsp_prepare_rename(&host, "main", c.id, Pos::new(1, 4)).await.unwrap_err();
    assert_eq!(referenced_veto.kind, ErrorKind::InvalidInput, "a reference may not bypass its definition policy");
    let allowed = ops::lsp::lsp_rename_policy(&host, "main", a.id, at, None).await.unwrap();
    assert!(allowed.applies && allowed.reason.is_none());
    assert!(ops::lsp::lsp_prepare_rename(&host, "main", a.id, at).await.unwrap().is_some());
    let invalid = ops::lsp::lsp_rename_policy(&host, "main", a.id, at, Some("bad name".into())).await.unwrap();
    assert!(invalid.reason.as_deref().unwrap().contains("lowercase alias"));
    assert_eq!(
        ops::lsp::lsp_rename(&host, "main", RequestId(100), a.id, at, "bad name".into()).await.unwrap_err().kind,
        ErrorKind::InvalidInput
    );
    assert_eq!(
        ops::lsp::lsp_rename(&host, "main", RequestId(101), b.id, at, "newname".into()).await.unwrap_err().kind,
        ErrorKind::InvalidInput
    );
    let valid = ops::lsp::lsp_rename(&host, "main", RequestId(102), a.id, at, "new.route".into()).await.unwrap();
    assert!(!valid.edit.files.is_empty(), "indexed symbol still supplies its rename edits");
    let excluded = ops::lsp::lsp_rename_policy(&host, "main", c.id, at, Some("bad name".into())).await.unwrap();
    assert!(!excluded.applies && excluded.reason.is_none());
    assert_eq!(std::fs::read_to_string(&first).unwrap(), source);
    assert_eq!(std::fs::read_to_string(&guarded).unwrap(), protected);
}
