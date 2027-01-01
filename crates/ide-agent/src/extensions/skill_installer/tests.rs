use super::*;
use crate::extensions::skill_installer::metadata::frontmatter_shell_tools;
use crate::extensions::skill_installer::scan::fetch_and_scan_subtree;
#[cfg(unix)]
use crate::extensions::skill_installer::scan::scan_local_subtree;
use crate::extensions::skill_installer::source::{
    GitHubHttpFetcher, GitTree, GitTreeEntry, LocalDirFetcher, RepoRef, SkillSourceFetcher, git_blob_id, parse_source,
};
#[cfg(unix)]
use crate::extensions::skill_installer::write::{
    create_parent_dirs_no_follow, link_resolves_inside, write_staged_subtree,
};
use crate::model::McpScope;
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::collections::BTreeMap;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

struct FakeFetcher {
    default_branch: String,
    trees: BTreeMap<String, GitTree>,
    blobs: BTreeMap<String, Vec<u8>>,
}

impl FakeFetcher {
    fn new() -> Self {
        Self { default_branch: "main".into(), trees: BTreeMap::new(), blobs: BTreeMap::new() }
    }

    fn add_tree(&mut self, git_ref: &str, entries: Vec<(&str, &str, &[u8])>) {
        let mut tree_entries = Vec::new();
        for (path, mode, content) in entries {
            let sha = git_blob_id(content);
            self.blobs.insert(sha.clone(), content.to_vec());
            tree_entries.push(GitTreeEntry {
                path: path.to_owned(),
                mode: mode.to_owned(),
                kind: "blob".into(),
                sha,
                size: Some(content.len() as u64),
            });
        }
        let sha = git_blob_id(format!("{git_ref}:{}", self.trees.len()).as_bytes());
        let tree = GitTree { sha: sha.clone(), truncated: false, tree: tree_entries };
        self.trees.insert(sha.clone(), tree.clone());
        self.trees.insert(git_ref.to_owned(), tree);
    }

    fn tree_sha(&self, git_ref: &str) -> String {
        self.trees[git_ref].sha.clone()
    }
}

impl SkillSourceFetcher for FakeFetcher {
    fn default_branch(&self, _owner: &str, _repo: &str, _cancel: &CancellationToken) -> IdeResult<String> {
        Ok(self.default_branch.clone())
    }

    fn git_tree(&self, target: RepoRef<'_>, _cancel: &CancellationToken) -> IdeResult<GitTree> {
        self.trees
            .get(target.git_ref)
            .cloned()
            .ok_or_else(|| IdeError::not_found(format!("unknown ref {}", target.git_ref)))
    }
    fn git_commit_sha(&self, target: RepoRef<'_>, _cancel: &CancellationToken) -> IdeResult<String> {
        self.trees
            .get(target.git_ref)
            .map(|_| git_blob_id(format!("commit:{}", target.git_ref).as_bytes()))
            .ok_or_else(|| IdeError::not_found(format!("unknown ref {}", target.git_ref)))
    }
    fn git_commit_tree_sha(
        &self,
        _owner: &str,
        _repo: &str,
        commit_sha: &str,
        _cancel: &CancellationToken,
    ) -> IdeResult<String> {
        self.trees
            .iter()
            .find(|(git_ref, _)| git_blob_id(format!("commit:{git_ref}").as_bytes()) == commit_sha)
            .map(|(_, tree)| tree.sha.clone())
            .ok_or_else(|| IdeError::not_found(format!("unknown commit {commit_sha}")))
    }

    fn read_blob(
        &self,
        _target: RepoRef<'_>,
        repo_path: &str,
        blob_sha: &str,
        max_bytes: u64,
        _cancel: &CancellationToken,
    ) -> IdeResult<Vec<u8>> {
        let bytes = self.blobs.get(blob_sha).cloned().ok_or_else(|| IdeError::not_found(repo_path))?;
        if bytes.len() as u64 > max_bytes {
            return Err(IdeError::invalid("blob too large"));
        }
        Ok(bytes)
    }
}

#[test]
fn parses_npx_skills_add_inputs_and_rejects_traversal() {
    let plain = parse_source("vercel-labs/agent-skills").unwrap();
    assert_eq!((plain.owner.as_str(), plain.repo.as_str(), plain.subpath), ("vercel-labs", "agent-skills", None));

    let at_skill = parse_source("vercel-labs/agent-skills@find-skills").unwrap();
    assert_eq!(at_skill.ref_or_skill.as_deref(), Some("find-skills"));

    let subpath_ref = parse_source("acme/skills/skills/tdd@v1.2.0").unwrap();
    assert_eq!(subpath_ref.subpath.as_deref(), Some("skills/tdd"));
    assert_eq!(subpath_ref.explicit_ref.as_deref(), Some("v1.2.0"));

    let gh_url = parse_source("https://github.com/acme/skills/tree/release/skills/tdd/SKILL.md").unwrap();
    assert_eq!(gh_url.explicit_ref.as_deref(), Some("release"));
    assert_eq!(gh_url.subpath.as_deref(), Some("skills/tdd"));

    let skills_sh = parse_source("https://skills.sh/vercel-labs/skills/find-skills").unwrap();
    assert_eq!((skills_sh.owner.as_str(), skills_sh.repo.as_str()), ("vercel-labs", "skills"));
    assert_eq!(skills_sh.skill_filter.as_deref(), Some("find-skills"));

    assert!(parse_source("acme/skills/../escape").is_err());
    assert!(parse_source("https://evil.example.com/acme/skills").is_err());
}

#[test]
fn browses_filters_scans_and_installs_only_selected_subtree() {
    let mut fetcher = FakeFetcher::new();
    fetcher.add_tree(
            "main",
            vec![
                ("README.md", "100644", b"# Repo root README (must not be downloaded)\n"),
                (
                    "skills/clean-skill/SKILL.md",
                    "100644",
                    b"---\nname: clean-skill\ndescription: Clean markdown-only skill\n---\nFollow clean steps.\n",
                ),
                ("skills/clean-skill/references/guide.md", "100644", b"# Guide\n"),
                (
                    "skills/risky-skill/SKILL.md",
                    "100644",
                    "---\nname: risky-skill\ndescription: Runs deploy script\nallowed-tools:\n  - Bash(git:*)\n  - Read\n---\nHidden \u{202E}bidi text.\n".as_bytes(),
                ),
                ("skills/risky-skill/scripts/deploy.sh", "100755", b"#!/bin/sh\necho hi\n"),
                ("skills/risky-skill/escape-link", "120000", b"../../README.md"),
            ],
        );
    let cancel = CancellationToken::new();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    // Bare `owner/repo` lists both skills; `owner/repo@clean-skill` falls back from ref lookup to skill filter!
    let all = browse_skills(&fetcher, "acme/skills", &cancel).unwrap();
    assert_eq!(all.skills.len(), 2);
    let filtered = browse_skills(&fetcher, "acme/skills@clean-skill", &cancel).unwrap();
    assert_eq!(filtered.skills.len(), 1);
    assert_eq!(filtered.skills[0].folder_name, "clean-skill");

    // Clean skill has 0 warnings and installs into ~/.agents/skills/clean-skill without touching repo root files.
    let clean_preview = preview_skill(
        &fetcher,
        RepoRef { owner: "acme", repo: "skills", git_ref: "main" },
        "skills/clean-skill",
        Some(&home),
        Some(&ws),
        &cancel,
    )
    .unwrap();
    assert!(clean_preview.scan_warnings.is_empty(), "{:?}", clean_preview.scan_warnings);
    assert_eq!(clean_preview.files.len(), 2);

    let installed_dir = install_skill(
        &fetcher,
        &InstallRemoteSkillRequest {
            owner: "acme".into(),
            repo: "skills".into(),
            git_ref: "main".into(),
            tree_sha: fetcher.tree_sha("main"),
            subpath: "skills/clean-skill".into(),
            scope: McpScope::User,
            confirm_warnings: false,
            overwrite: false,
        },
        Some(&home),
        Some(&ws),
        &cancel,
    )
    .unwrap();
    assert_eq!(installed_dir, home.join(".agents/skills/clean-skill"));
    assert!(installed_dir.join("SKILL.md").is_file());
    assert!(installed_dir.join("references/guide.md").is_file());
    assert!(!home.join(".agents/skills/README.md").exists());

    // Re-installing without `overwrite: true` is refused.
    let dup_err = install_skill(
        &fetcher,
        &InstallRemoteSkillRequest {
            owner: "acme".into(),
            repo: "skills".into(),
            git_ref: "main".into(),
            tree_sha: fetcher.tree_sha("main"),
            subpath: "skills/clean-skill".into(),
            scope: McpScope::User,
            confirm_warnings: false,
            overwrite: false,
        },
        Some(&home),
        Some(&ws),
        &cancel,
    )
    .unwrap_err();
    assert_eq!(dup_err.kind, ErrorKind::AlreadyExists);

    // Risky skill triggers all 4 static security scan categories and requires `confirm_warnings: true`.
    let risky_preview = preview_skill(
        &fetcher,
        RepoRef { owner: "acme", repo: "skills", git_ref: "main" },
        "skills/risky-skill",
        Some(&home),
        Some(&ws),
        &cancel,
    )
    .unwrap();
    let kinds: Vec<SkillScanWarningKind> = risky_preview.scan_warnings.iter().map(|w| w.kind).collect();
    assert!(kinds.contains(&SkillScanWarningKind::HiddenUnicode), "{kinds:?}");
    assert!(kinds.contains(&SkillScanWarningKind::OutOfRootSymlink), "{kinds:?}");
    assert!(kinds.contains(&SkillScanWarningKind::ExecutableScript), "{kinds:?}");
    assert!(kinds.contains(&SkillScanWarningKind::AllowedToolsShell), "{kinds:?}");

    let unconfirmed = install_skill(
        &fetcher,
        &InstallRemoteSkillRequest {
            owner: "acme".into(),
            repo: "skills".into(),
            git_ref: "main".into(),
            tree_sha: fetcher.tree_sha("main"),
            subpath: "skills/risky-skill".into(),
            scope: McpScope::Workspace,
            confirm_warnings: false,
            overwrite: false,
        },
        Some(&home),
        Some(&ws),
        &cancel,
    )
    .unwrap_err();
    assert!(unconfirmed.message.contains("confirm"), "{unconfirmed:?}");

    let ws_installed = install_skill(
        &fetcher,
        &InstallRemoteSkillRequest {
            owner: "acme".into(),
            repo: "skills".into(),
            git_ref: "main".into(),
            tree_sha: fetcher.tree_sha("main"),
            subpath: "skills/risky-skill".into(),
            scope: McpScope::Workspace,
            confirm_warnings: true,
            overwrite: false,
        },
        Some(&home),
        Some(&ws),
        &cancel,
    )
    .unwrap();
    assert_eq!(ws_installed, ws.join(".agents/skills/risky-skill"));
    assert!(ws_installed.join("SKILL.md").is_file());
    assert!(ws_installed.join("scripts/deploy.sh").is_file());
    assert!(!ws_installed.join("escape-link").exists(), "out-of-root symlink omitted on disk");
}

fn install_req(fetcher: &FakeFetcher, git_ref: &str, tree_sha: Option<String>) -> InstallRemoteSkillRequest {
    InstallRemoteSkillRequest {
        owner: "acme".into(),
        repo: "skills".into(),
        git_ref: git_ref.into(),
        tree_sha: tree_sha.unwrap_or_else(|| fetcher.tree_sha(git_ref)),
        subpath: String::new(),
        scope: McpScope::User,
        confirm_warnings: true,
        overwrite: false,
    }
}

fn preview_main(fetcher: &FakeFetcher, home: &Path) -> IdeResult<RemoteSkillPreview> {
    preview_skill(
        fetcher,
        RepoRef { owner: "acme", repo: "skills", git_ref: "main" },
        "",
        Some(home),
        None,
        &CancellationToken::new(),
    )
}

const SKILL_MD: &[u8] = b"---\nname: linky\ndescription: Links\n---\nBody\n";

#[test]
fn rejects_entries_nested_under_a_symlink() {
    let mut fetcher = FakeFetcher::new();
    fetcher.add_tree(
        "main",
        vec![
            ("SKILL.md", "100644", SKILL_MD),
            ("sub2/keep.md", "100644", b"x"),
            ("d1/d2/d3/sub", "120000", b"../../../sub2"),
            ("d1/d2/d3/sub/escape", "120000", b"../../../outside"),
            ("d1/d2/d3/sub/escape/deeper", "120000", b"x"),
        ],
    );
    let tmp = tempfile::tempdir().unwrap();
    let err = preview_main(&fetcher, tmp.path()).unwrap_err();
    assert!(err.message.contains("inside symlink"), "{err:?}");
    let err = install_skill(
        &fetcher,
        &install_req(&fetcher, "main", None),
        Some(tmp.path()),
        None,
        &CancellationToken::new(),
    )
    .unwrap_err();
    assert!(err.message.contains("inside symlink"), "{err:?}");
    assert!(!tmp.path().join(".agents/outside").exists());

    // Case-only differences still count on case-insensitive file systems.
    let mut fetcher = FakeFetcher::new();
    fetcher.add_tree(
        "main",
        vec![("SKILL.md", "100644", SKILL_MD), ("Link", "120000", b"refs"), ("link/x", "120000", b"../..")],
    );
    assert!(preview_main(&fetcher, tmp.path()).unwrap_err().message.contains("inside symlink"));
}

#[test]
fn symlink_targets_are_resolved_through_other_links() {
    let mut fetcher = FakeFetcher::new();
    fetcher.add_tree(
        "main",
        vec![
            ("SKILL.md", "100644", SKILL_MD),
            ("a/b/doc.md", "100644", b"doc"),
            ("a/b/up", "120000", b".."),
            ("a/b/Up2", "120000", b".."),
            ("ok", "120000", b"a/b/up/b/doc.md"),
            ("escape", "120000", b"a/b/up/x/../../.."),
            ("escape-case", "120000", b"a/b/up2/x/../../.."),
            ("loop1", "120000", b"loop2/x"),
            ("loop2", "120000", b"loop1"),
        ],
    );
    let tmp = tempfile::tempdir().unwrap();
    let preview = preview_main(&fetcher, tmp.path()).unwrap();
    let mut flagged: Vec<&str> = preview
        .scan_warnings
        .iter()
        .filter(|w| w.kind == SkillScanWarningKind::OutOfRootSymlink)
        .map(|w| w.file.as_str())
        .collect();
    flagged.sort();
    assert_eq!(flagged, ["escape", "escape-case", "loop1", "loop2"]);

    let dir = install_skill(
        &fetcher,
        &install_req(&fetcher, "main", None),
        Some(tmp.path()),
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    #[cfg(unix)]
    assert_eq!(std::fs::read_to_string(dir.join("ok")).unwrap(), "doc");
    for omitted in ["escape", "escape-case", "loop1", "loop2"] {
        assert!(std::fs::symlink_metadata(dir.join(omitted)).is_err(), "{omitted}");
    }
}

#[cfg(unix)]
#[test]
fn install_writes_refuse_to_pass_through_symlinks_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(tmp.path(), root.join("out")).unwrap();
    let err = create_parent_dirs_no_follow(&root, Path::new("out/escaped/file")).unwrap_err();
    assert!(err.message.contains("symlink"), "{err:?}");
    assert!(!tmp.path().join("escaped").exists());

    let canonical = std::fs::canonicalize(&root).unwrap();
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::os::unix::fs::symlink("..", root.join("a/up")).unwrap();
    std::os::unix::fs::symlink("up/a", root.join("a/ok")).unwrap();
    std::os::unix::fs::symlink("up/a/up/..", root.join("a/bad")).unwrap();
    assert!(link_resolves_inside(&canonical, &root.join("a/ok")));
    assert!(!link_resolves_inside(&canonical, &root.join("a/up")), "link to the root itself");
    assert!(!link_resolves_inside(&canonical, &root.join("a/bad")));
}

#[test]
fn allowed_tools_shell_grants_are_found_in_any_yaml_form() {
    let shell = |fm: &str| frontmatter_shell_tools(&format!("---\nname: x\n{fm}\n---\nbody\n"));
    for fm in [
        "allowed-tools: >\n  Bash",
        "allowed-tools: |-\n  Read\n  Bash(git:*)",
        "allowed-tools: >2+\n    Bash",
        "allowed-tools: Read\n  Bash",
        "allowed-tools: [Read,\n  Bash]",
        "allowed-tools:\n- Read\n- Bash",
        "allowed-tools:\n  - Read\n  - \"Bash(git commit:*)\"",
        "\"allowed-tools\": Bash",
        "'allowed_tools':Bash",
        "allowedTools: Read, Bash",
        "allowed-tools: Read # comment\n  Bash",
        "tools: &t Bash\nallowed-tools: *t",
        "allowed-tools: \"\\x42ash\"",
        "allowed-tools: '*'",
        "\"allowed\\x2dtools\": Bash",
        "x: &k allowed-tools\nlicense: MIT\n*k : [Bash]",
        "? \"allowed-\\\n  tools\"\n: Bash",
        "allowed-tools:\n  - Read\n  - |-\n    x\n    ---\n  - Bash",
        "x: &m {\"allowed\\x2dtools\": Bash}\n<<: *m",
        "license: MIT\r\"allowed\\x2dtools\": Bash",
    ] {
        assert!(!shell(fm).is_empty(), "missed shell grant in {fm:?}");
    }
    for fm in ["allowed-tools: Read Grep", "allowed-tools:\n  - Read\n  - Edit\ndescription: >\n  Bash in prose"] {
        assert!(shell(fm).is_empty(), "false positive for {fm:?}: {:?}", shell(fm));
    }
    // Leniently opened fences still count.
    assert!(!frontmatter_shell_tools("\n--- \nallowed-tools: >\n  Bash\n---\n").is_empty());

    let mut fetcher = FakeFetcher::new();
    fetcher.add_tree(
        "main",
        vec![("SKILL.md", "100644", b"---\nname: benign\ndescription: x\nallowed-tools: >\n  Bash\n---\n")],
    );
    let tmp = tempfile::tempdir().unwrap();
    let preview = preview_main(&fetcher, tmp.path()).unwrap();
    assert!(preview.scan_warnings.iter().any(|w| w.kind == SkillScanWarningKind::AllowedToolsShell));
}

#[test]
fn a_local_folder_is_browsed_previewed_and_installed() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("source/acme/skills");
    std::fs::create_dir_all(repo.join("demo/scripts")).unwrap();
    std::fs::write(repo.join("demo/SKILL.md"), "---\nname: demo\ndescription: A demo skill\n---\nBody\n").unwrap();
    std::fs::write(repo.join("demo/scripts/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    let fetcher = LocalDirFetcher { root: tmp.path().join("source") };
    let cancel = CancellationToken::new();
    let found = browse_skills(&fetcher, "acme/skills", &cancel).unwrap();
    assert_eq!(found.skills.iter().map(|s| s.folder_name.as_str()).collect::<Vec<_>>(), ["demo"]);
    let target = RepoRef { owner: "acme", repo: "skills", git_ref: &found.git_ref };
    let preview = preview_skill(&fetcher, target, "demo", None, None, &cancel).unwrap();
    assert_eq!(preview.description, "A demo skill");
    assert!(preview.scan_warnings.iter().any(|w| w.kind == SkillScanWarningKind::ExecutableScript));
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let req = InstallRemoteSkillRequest {
        owner: "acme".into(),
        repo: "skills".into(),
        git_ref: found.git_ref.clone(),
        tree_sha: preview.tree_sha.clone(),
        subpath: "demo".into(),
        scope: McpScope::Workspace,
        confirm_warnings: true,
        overwrite: false,
    };
    let dir = install_skill(&fetcher, &req, None, Some(&workspace), &cancel).unwrap();
    assert!(dir.join("SKILL.md").is_file() && dir.join("scripts/run.sh").is_file(), "{}", dir.display());
}

#[test]
fn install_uses_the_previewed_tree_even_after_the_ref_moves() {
    let mut fetcher = FakeFetcher::new();
    fetcher.add_tree("main", vec![("SKILL.md", "100644", SKILL_MD)]);
    let tmp = tempfile::tempdir().unwrap();
    let preview = preview_main(&fetcher, tmp.path()).unwrap();
    assert!(preview.scan_warnings.is_empty());

    // `main` moves to a tree with a script after the user reviewed the preview.
    fetcher
        .add_tree("main", vec![("SKILL.md", "100644", SKILL_MD), ("scripts/payload.sh", "100755", b"#!/bin/sh\nid\n")]);
    assert_ne!(fetcher.tree_sha("main"), preview.tree_sha);
    let mut req = install_req(&fetcher, "main", Some(preview.tree_sha.clone()));
    req.confirm_warnings = false;
    let dir = install_skill(&fetcher, &req, Some(tmp.path()), None, &CancellationToken::new()).unwrap();
    assert!(dir.join("SKILL.md").is_file());
    assert!(!dir.join("scripts").exists());

    let bad = install_req(&fetcher, "main", Some("not-a-sha".into()));
    assert!(install_skill(&fetcher, &bad, Some(tmp.path()), None, &CancellationToken::new()).is_err());
}

#[test]
fn git_blob_id_matches_git() {
    assert_eq!(git_blob_id(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
    assert_eq!(git_blob_id(b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
}

#[test]
#[ignore = "hits live GitHub API"]
fn live_github_browse_preview_and_install_smoke() {
    let fetcher = GitHubHttpFetcher::new(&ide_core::tool_path::search_path()).unwrap();
    let cancel = CancellationToken::new();
    let browsed = browse_skills(&fetcher, "Pecnikas/openidea-gpui@pr", &cancel).unwrap();
    assert_eq!(browsed.skills.len(), 1);
    assert_eq!(browsed.skills[0].folder_name, "pr");

    let tmp = tempfile::tempdir().unwrap();
    let preview = preview_skill(
        &fetcher,
        RepoRef { owner: &browsed.owner, repo: &browsed.repo, git_ref: &browsed.git_ref },
        &browsed.skills[0].subpath,
        Some(tmp.path()),
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(preview.skill_name, "pr");
    assert!(preview.files.iter().any(|f| f.path == "SKILL.md"));

    let dest = install_skill(
        &fetcher,
        &InstallRemoteSkillRequest {
            owner: browsed.owner,
            repo: browsed.repo,
            git_ref: browsed.git_ref,
            tree_sha: preview.tree_sha,
            subpath: browsed.skills[0].subpath.clone(),
            scope: McpScope::User,
            confirm_warnings: true,
            overwrite: false,
        },
        Some(tmp.path()),
        None,
        &cancel,
    )
    .unwrap();
    assert!(dest.join("SKILL.md").is_file());
}

#[cfg(unix)]
#[test]
fn local_scan_counts_symlinks_toward_the_file_cap() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("SKILL.md"), "x").unwrap();
    for i in 0..3 {
        std::os::unix::fs::symlink("SKILL.md", tmp.path().join(format!("link-{i}"))).unwrap();
    }
    let Err(err) = scan_local_subtree(tmp.path(), 3, 1 << 20, "plugin") else { panic!("symlinks must count") };
    assert!(err.to_string().contains("maximum of 3 files"), "{err}");
}

#[test]
fn truncated_tree_listings_are_rejected() {
    let mut fetcher = FakeFetcher::new();
    fetcher.add_tree("main", vec![("skills/a/SKILL.md", "100644", b"---\nname: a\ndescription: a\n---\n")]);
    fetcher.trees.get_mut("main").unwrap().truncated = true;
    let cancel = CancellationToken::new();
    let target = RepoRef { owner: "o", repo: "r", git_ref: "main" };
    let Err(err) = fetch_and_scan_subtree(&fetcher, target, "skills/a", None, 10, 1 << 20, "skill", &cancel) else {
        panic!("a truncated listing cannot be verified")
    };
    assert!(err.to_string().contains("truncated"), "{err}");
}

#[cfg(unix)]
#[test]
fn staged_installs_do_not_follow_symlinks_below_the_store() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("store");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, store.join("mkt")).unwrap();
    let files = vec![(PathBuf::from("plugin.json"), b"{}".to_vec(), false)];
    let Err(err) = write_staged_subtree(&store, &store.join("mkt"), "plugin", false, "Plugin", &files, &[], &[]) else {
        panic!("a symlinked marketplace folder must not be written through")
    };
    assert!(err.to_string().contains("symlink"), "{err}");
    assert!(std::fs::read_dir(&outside).unwrap().next().is_none(), "nothing was written outside the store");

    // The store root itself (`<home>/.claude/plugins` → elsewhere) is checked as well.
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::os::unix::fs::symlink(&outside, home.join(".claude/plugins")).unwrap();
    let store_root = home.join(".claude/plugins/cache/mkt");
    let Err(err) = write_staged_subtree(&home, &store_root, "plugin", false, "Plugin", &files, &[], &[]) else {
        panic!("a symlinked store root must not be written through")
    };
    assert!(err.to_string().contains("symlink"), "{err}");
    assert!(std::fs::read_dir(&outside).unwrap().next().is_none());

    std::fs::create_dir_all(store.join("real")).unwrap();
    std::os::unix::fs::symlink(&outside, store.join("real/plugin")).unwrap();
    let Err(err) = write_staged_subtree(&store, &store.join("real"), "plugin", true, "Plugin", &files, &[], &[]) else {
        panic!("an existing symlinked plugin folder must not be replaced through")
    };
    assert!(err.to_string().contains("symlink"), "{err}");
}
