use crate::log::history::indexed::log_indexed;
use crate::log::history::select::revision_args;
use crate::log::history::signatures::{LogSignature, LogSignatureCache, SIGNATURE_TTL};
use gix::ObjectId;
use std::time::{Duration, Instant};

#[test]
fn signature_cache_expires_and_ignores_results_from_before_refresh() {
    let mut cache = LogSignatureCache::default();
    let id = ObjectId::from_hex(b"0000000000000000000000000000000000000001").unwrap();
    let now = Instant::now();
    let entry = |code: &str| {
        [(
            id,
            LogSignature { code: code.into(), signer: String::new(), key: String::new(), fingerprint: String::new() },
        )]
        .into()
    };
    let before_refresh = cache.generation;
    cache.store(before_refresh, now, entry("E"));
    assert_eq!(cache.get(&id, now + SIGNATURE_TTL - Duration::from_millis(1)).unwrap().code, "E");
    assert!(cache.get(&id, now + SIGNATURE_TTL).is_none());

    cache.clear();
    let refreshed = now + Duration::from_secs(1);
    cache.store(cache.generation, refreshed, entry("G"));
    cache.store(before_refresh, refreshed, entry("E"));
    cache.store(cache.generation, now, entry("E"));
    assert_eq!(cache.get(&id, refreshed).unwrap().code, "G");
}

#[test]
fn the_single_commit_path_checks_for_cancellation() {
    let tmp = tempfile::tempdir().unwrap();
    let args = "-c user.name=t -c user.email=t@example.com -c commit.gpgsign=false commit -q --allow-empty -m one";
    for args in ["init -q", args] {
        let status = std::process::Command::new("git").args(args.split(' ')).current_dir(tmp.path()).status();
        assert!(status.unwrap().success());
    }
    let repo = crate::api::Repo::discover(tmp.path()).unwrap().unwrap();
    let query = crate::model::history::LogQuery { limit: 1, list_only: true, ..Default::default() };
    let cancel = ide_core::CancellationToken::new();
    assert_eq!(log_indexed(&repo, &query, &cancel, &Default::default()).unwrap().len(), 1);
    cancel.cancel();
    let error = log_indexed(&repo, &query, &cancel, &Default::default()).unwrap_err();
    assert_eq!(error.kind, ide_core::error::ErrorKind::Cancelled);
}

#[test]
fn small_revision_walks_keep_their_arguments() {
    let revs = vec!["HEAD".into(), "^HEAD~2".into()];
    let paths = vec!["src/[literal] file.rs".into()];
    for paths in [None, Some(paths.as_slice())] {
        for excluded in [vec![], vec!["^HEAD~1^@".into()]] {
            let mut args = vec!["log".into()];
            let stdin = revision_args(&mut args, &revs, &excluded, paths);
            let mut expected = vec!["log"];
            if !excluded.is_empty() {
                expected.push("--stdin");
            }
            expected.extend(["--end-of-options", "HEAD", "^HEAD~2"]);
            if paths.is_some() {
                expected.extend(["--", ":(literal)src/[literal] file.rs"]);
            }
            assert_eq!(args, expected);
            assert_eq!(stdin, (!excluded.is_empty()).then(|| "^HEAD~1^@\n".to_string()));
        }
    }
}

#[test]
fn revisions_and_paths_share_one_budget() {
    let revs = vec!["a".repeat(4084)];
    let mut paths = vec!["b".repeat(4084)];
    let mut args = vec!["log".into()];
    assert_eq!(revision_args(&mut args, &revs, &[], Some(&paths)), None);
    paths[0].push('b');
    let mut args = vec!["log".into()];
    assert_eq!(
        revision_args(&mut args, &revs, &[], Some(&paths)),
        Some(format!("{}\n--\n:(literal){}\n", revs[0], paths[0]))
    );
    let excluded = vec!["^HEAD".into()];
    let mut args = vec!["log".into()];
    let stdin = revision_args(&mut args, &revs, &excluded, Some(&paths));
    assert_eq!(args, ["log", "--stdin", "--end-of-options"]);
    assert_eq!(stdin, Some(format!("{}\n^HEAD\n--\n:(literal){}\n", revs[0], paths[0])));
}

#[test]
fn large_revision_walks_preserve_input_order_and_exclusions() {
    let revs = vec!["HEAD".into(); 600];
    let excluded = vec!["^HEAD~2".into()];
    let mut args = vec!["rev-list".into(), "--date-order".into()];
    let stdin = revision_args(&mut args, &revs, &excluded, None);
    assert_eq!(args, ["rev-list", "--date-order", "--stdin", "--end-of-options"]);
    assert_eq!(stdin, Some("HEAD\n".repeat(600) + "^HEAD~2\n"));
}
