//! A Subversion working copy as the project, against a repository `svnadmin` made: its changes, a commit, and
//! what the Subversion menu does.

use crate::common;

use common::{Rig, rig_prepared};
use gpui_kit::component::WindowExt as _;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::project::tree::cmd;
use ide_gpui::vcs::git::{Git, svn::open_properties, svn::view as svnview};
use std::path::{Path, PathBuf};
use std::process::Command;

fn svn(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("svn").args(args).arg("--non-interactive").current_dir(dir).output().expect("svn runs");
    assert!(out.status.success(), "svn {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The project as a checkout of `trunk`, with `a.txt` committed; none where Subversion is not installed.
fn checkout(cx: &mut TestAppContext) -> Option<(Rig, Entity<Git>, PathBuf, String, tempfile::TempDir)> {
    if Command::new("svnadmin").arg("--version").output().is_err()
        || Command::new("svn").arg("--version").output().is_err()
    {
        common::skipped("svn", "Subversion is not installed");
        return None;
    }
    let server = tempfile::tempdir().unwrap();
    let repo = dunce::canonicalize(server.path()).unwrap().join("repo");
    assert!(Command::new("svnadmin").arg("create").arg(&repo).status().unwrap().success());
    let url = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, repo.to_string_lossy().replace('\\', "/"));
    svn(server.path(), &["mkdir", "-q", "-m", "layout", &format!("{url}/trunk"), &format!("{url}/branches")]);
    let trunk = format!("{url}/trunk");
    let mut rig = rig_prepared(cx, &[("a.txt", b"one\n")], false, |project| {
        svn(project, &["checkout", "-q", "--force", &trunk, "."]);
        svn(project, &["add", "-q", "a.txt"]);
        svn(project, &["commit", "-q", "-m", "first"]);
    });
    rig.trust();
    let dir = dunce::canonicalize(rig.project()).unwrap();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    let probe = git.clone();
    rig.until("the working copy", |cx| probe.read_with(cx, |g, _| g.busy.is_none() && !g.svn_roots().is_empty()));
    Some((rig, git, dir, url, server))
}

fn wait(rig: &mut Rig, git: &Entity<Git>, what: &str, mut done: impl FnMut(&Git) -> bool) {
    let git = git.clone();
    rig.until(what, |cx| git.read_with(cx, |g, _| g.busy.is_none() && done(g)));
}

fn run(rig: &mut Rig, command: usize, paths: Vec<PathBuf>) {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.svn_command(command, paths, window, cx)));
    rig.cx.run_until_parked();
}

fn answer(rig: &mut Rig, text: &str, choice: &str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| {
        overlay.update(cx, |o, cx| {
            if let Some(input) = o.input().cloned() {
                input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx));
            }
            o.choose(choice, window, cx)
        })
    });
}

#[gpui_kit::test]
fn a_working_copy_lists_its_changes_and_commits_them(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, url, _server)) = checkout(cx) else { return };
    let a = dir.join("a.txt");
    std::fs::write(&a, "two\n").unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, &git, "the change", |g| g.changes.len() == 1 && g.changes[0].path.0 == a);
    let request = ide_gpui::vcs::git::CommitRequest {
        message: "second".into(),
        include: Some(vec![a.clone()]),
        ..Default::default()
    };
    // With the checks, as the Commit button: the one for large files has nothing to ask here.
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.commit_checked(request, window, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the commit, or a question about it", |cx| {
        git.read_with(cx, |g, _| g.changes.is_empty()) || overlay.read_with(cx, |o, _| o.is_open())
    });
    overlay.read_with(&rig.cx, |o, _| assert_eq!((o.title(), o.body()), (None, None)));
    assert_eq!(svn(&dir, &["cat", &format!("{url}/trunk/a.txt")]), "two\n");
}

/// Git has no part in a project that only has Subversion working copies.
#[gpui_kit::test]
fn a_working_copy_shows_no_controls_of_git(cx: &mut TestAppContext) {
    let Some((mut rig, git, _, _, _server)) = checkout(cx) else { return };
    git.read_with(&rig.cx, |g, _| assert!(g.only_svn()));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::shell::workspace::ToolId::Commit, cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.git_bar().update(cx, |b, cx| b.toggle(cx))));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    for there in ["commit-button", "commit-tab-shelf", "git-act-update", "git-act-commit", "git-act-new"] {
        assert!(rig.cx.debug_bounds(there).is_some(), "{there}");
    }
    let of_git = [
        "git-amend",
        "commit-push-button",
        "commit-options-button",
        "commit-tab-stash",
        "git-act-push",
        "git-act-sync",
        "git-act-rev",
    ];
    for gone in of_git {
        assert!(rig.cx.debug_bounds(gone).is_none(), "{gone}");
    }
    let available =
        |rig: &mut Rig, a: &dyn gpui_kit::Action| rig.cx.update(|window, cx| window.is_action_available(a, cx));
    assert!(available(&mut rig, &ide_gpui::shell::menus::GitCommit));
    assert!(
        !available(&mut rig, &ide_gpui::shell::menus::GitPush)
            && !available(&mut rig, &ide_gpui::shell::menus::GitFetch)
    );
}

/// Commits `text` as `name` and returns the revision.
fn commit(dir: &Path, name: &str, text: &str) -> String {
    std::fs::write(dir.join(name), text).unwrap();
    svn(dir, &["add", "-q", "--force", name]);
    svn(dir, &["commit", "-q", "-m", text.trim(), name]);
    svn(dir, &["update", "-q"]);
    svn(dir, &["info", "--show-item", "revision"]).trim().to_owned()
}

#[gpui_kit::test]
fn revisions_are_taken_back_newest_first_and_not_committed(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, url, _server)) = checkout(cx) else { return };
    let revisions = vec![commit(&dir, "a.txt", "two\n"), commit(&dir, "a.txt", "three\n")];
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.svn_reverse_merge(revisions, cx)));
    wait(&mut rig, &git, "the merge", |g| !g.changes.is_empty());
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n");
    assert!(!svn(&dir, &["status"]).contains('C'), "the other order conflicts");
    assert_eq!(svn(&dir, &["cat", &format!("{url}/trunk/a.txt")]), "three\n");
}

#[gpui_kit::test]
fn taking_revisions_back_stops_at_the_first_conflict(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, _, _server)) = checkout(cx) else { return };
    let (older, conflicting) = (commit(&dir, "b.txt", "b\n"), commit(&dir, "a.txt", "two\n"));
    commit(&dir, "a.txt", "three\n");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.svn_reverse_merge(vec![older, conflicting], cx)));
    wait(&mut rig, &git, "the conflict", |g| !g.changes.is_empty());
    assert!(svn(&dir, &["status", "a.txt"]).starts_with('C'));
    assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "b\n", "the older revision is left alone");
}

#[gpui_kit::test]
fn a_deleted_file_leaves_subversion_only_when_the_question_is_accepted(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, ..)) = checkout(cx) else { return };
    let a = dir.join("a.txt");
    let scope = ide_workspace::settings::SettingsScope::Project;
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let (key, ask) = ("vcs.confirmation.onDelete".into(), "\"ask\"".into());
    ide_host::ops::project::settings_set(&backend.host, &backend.window, scope, key, ask).unwrap();
    let delete = |rig: &mut Rig| {
        std::fs::remove_file(&a).unwrap();
        rig.cx.update(|window, cx| git.update(cx, |g, cx| g.deleted(vec![a.clone()], window, cx)));
        let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
        rig.until("the question", |cx| overlay.read_with(cx, |o, _| o.title() == Some("Remove from Subversion")));
    };
    delete(&mut rig);
    answer(&mut rig, "", "Cancel");
    rig.cx.run_until_parked();
    assert_eq!(svn(&dir, &["status", "a.txt"]).trim(), "!       a.txt");

    std::fs::write(&a, "one\n").unwrap();
    assert_eq!(svn(&dir, &["status", "a.txt"]), "");
    delete(&mut rig);
    answer(&mut rig, "", "Remove");
    rig.until("the removal", |_| svn(&dir, &["status", "a.txt"]).starts_with('D'));
}

#[gpui_kit::test]
fn the_subversion_menu_updates_ignores_locks_and_branches(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, url, server)) = checkout(cx) else { return };
    let a = dir.join("a.txt");

    // Someone else commits; Update of the file takes it.
    svn(server.path(), &["checkout", "-q", &format!("{url}/trunk"), "other"]);
    std::fs::write(server.path().join("other/a.txt"), "theirs\n").unwrap();
    svn(&server.path().join("other"), &["commit", "-q", "-m", "theirs"]);
    run(&mut rig, cmd::SVN_UPDATE, vec![a.clone()]);
    let file = a.clone();
    rig.until("the update", |_| std::fs::read_to_string(&file).unwrap() == "theirs\n");
    wait(&mut rig, &git, "the update to end", |_| true);

    std::fs::write(dir.join("x.log"), "").unwrap();
    std::fs::write(dir.join("y.log"), "").unwrap();
    run(&mut rig, cmd::SVN_IGNORE, vec![dir.join("x.log")]);
    answer(&mut rig, "*.log", "Ignore");
    wait(&mut rig, &git, "the ignore", |g| g.changes.iter().any(|c| c.path.0 == dir));
    assert_eq!(svn(&dir, &["propget", "svn:ignore", "."]).trim(), "*.log");
    assert!(!svn(&dir, &["status"]).contains(".log"));

    run(&mut rig, cmd::SVN_LOCK, vec![a.clone()]);
    answer(&mut rig, "mine", "Lock");
    let at = dir.clone();
    rig.until("the lock", |_| svn(&at, &["info", "a.txt"]).contains("Lock Comment"));
    wait(&mut rig, &git, "the lock to end", |_| true);
    run(&mut rig, cmd::SVN_UNLOCK, vec![a.clone()]);
    answer(&mut rig, "", "Unlock");
    rig.until("the unlock", |_| !svn(&at, &["info", "a.txt"]).contains("Lock Comment"));
    wait(&mut rig, &git, "the unlock to end", |_| true);

    run(&mut rig, cmd::SVN_LINE, vec![a]);
    answer(&mut rig, "feature", "Create");
    let want = format!("{url}/branches/feature");
    rig.until("the branch", |_| svn(&at, &["info", "--show-item", "url"]).trim() == want);
    wait(&mut rig, &git, "the switch to end", |_| true);

    // Trunk moves on; Merge From brings its change into the branch, uncommitted.
    std::fs::write(server.path().join("other/b.txt"), "from trunk\n").unwrap();
    svn(&server.path().join("other"), &["add", "-q", "b.txt"]);
    svn(&server.path().join("other"), &["commit", "-q", "-m", "more"]);
    run(&mut rig, cmd::SVN_MERGE, vec![dir.clone()]);
    answer(&mut rig, "trunk", "Merge");
    rig.until("the merge", |_| at.join("b.txt").is_file());
    wait(&mut rig, &git, "the merge to end", |_| true);
    assert!(svn(&at, &["status"]).contains("b.txt"));

    // Switch goes back to trunk; a name that is no branch says so and changes nothing.
    svn(&at, &["revert", "-q", "-R", "."]);
    std::fs::remove_file(at.join("b.txt")).ok();
    run(&mut rig, cmd::SVN_SWITCH, vec![dir.clone()]);
    answer(&mut rig, "nowhere", "Switch");
    wait(&mut rig, &git, "the refusal", |g| g.output.contains("nowhere"));
    assert_eq!(svn(&at, &["info", "--show-item", "url"]).trim(), want);
    run(&mut rig, cmd::SVN_SWITCH, vec![dir]);
    answer(&mut rig, "trunk", "Switch");
    let trunk = format!("{url}/trunk");
    rig.until("the switch", |_| svn(&at, &["info", "--show-item", "url"]).trim() == trunk);
    assert!(at.join("b.txt").is_file());
}

#[gpui_kit::test]
fn properties_are_listed_set_and_deleted(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, _url, _server)) = checkout(cx) else { return };
    let a = dir.join("a.txt");
    let dialog = rig.cx.update(|window, cx| open_properties(git.clone(), a.clone(), window, cx));
    let ready = |rig: &mut Rig, n: usize| {
        let probe = dialog.clone();
        rig.until("the properties", |cx| probe.read_with(cx, |d, _| !d.is_busy() && d.rows().len() == n));
    };
    ready(&mut rig, 0);
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_form("svn:eol-style", "LF", window, cx);
            d.set(cx)
        })
    });
    ready(&mut rig, 1);
    dialog.read_with(&rig.cx, |d, _| {
        assert_eq!((d.rows()[0].value.as_deref(), d.rows()[0].base_value.as_deref()), (Some("LF"), None));
    });
    assert_eq!(svn(&dir, &["propget", "svn:eol-style", "a.txt"]).trim(), "LF");
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.select(0, window, cx);
            d.delete(cx)
        })
    });
    ready(&mut rig, 0);
    assert_eq!(svn(&dir, &["proplist", "a.txt"]), "");
}

#[gpui_kit::test]
fn get_from_version_control_checks_out_a_subversion_url(cx: &mut TestAppContext) {
    let Some((mut rig, _git, _dir, url, server)) = checkout(cx) else { return };
    let trunk = format!("{url}/trunk");
    svn(server.path(), &["mkdir", "-q", "-m", "later", &format!("{trunk}/later")]);
    let ws = rig.ws.clone();
    let dialog = rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.get_from_vcs(window, cx)));
    let dest = dunce::canonicalize(server.path()).unwrap().join("copy");
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_subversion(true, window, cx);
            d.set_url(&trunk, window, cx);
            assert!(d.dir(cx).ends_with("repo"), "{}", d.dir(cx));
            d.set_dir(&dest.to_string_lossy(), window, cx);
            d.set_branch("2", window, cx);
            d.start(cx);
        })
    });
    let probe = dialog.clone();
    rig.until("the checkout", |cx| probe.read_with(cx, |d, _| !d.running()));
    dialog.read_with(&rig.cx, |d, _| assert_eq!((d.error(), d.cloned()), (None, Some(dest.as_path()))));
    assert_eq!(svn(&dest, &["info", "--show-item", "revision"]).trim(), "2");
    assert!(dest.join("a.txt").is_file() && !dest.join("later").exists(), "the revision asked for");
}

/// Commits `text` as `a.txt` of trunk from another checkout.
fn commit_elsewhere(server: &tempfile::TempDir, url: &str, name: &str, text: &str, message: &str) {
    let other = server.path().join("other");
    if other.exists() {
        svn(&other, &["update", "-q"]);
    } else {
        svn(server.path(), &["checkout", "-q", &format!("{url}/trunk"), "other"]);
    }
    let there = other.join(name).exists();
    std::fs::write(other.join(name), text).unwrap();
    if !there {
        svn(&other, &["add", "-q", name]);
    }
    svn(&other, &["commit", "-q", "-m", message]);
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("missing {selector}")).center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn incoming_changes_lists_newer_revisions_and_shows_what_they_changed(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, url, server)) = checkout(cx) else { return };
    commit_elsewhere(&server, &url, "a.txt", "two\n", "change a");
    commit_elsewhere(&server, &url, "b.txt", "new\n", "add b");
    let ws = rig.ws.downgrade();
    let view = rig.cx.update(|window, cx| svnview::open_incoming(git.clone(), ws, window, cx));
    rig.until("the revisions", |cx| view.read_with(cx, |v, _| !v.is_busy()));
    assert_eq!(view.read_with(&rig.cx, |v, _| v.error().map(str::to_owned)), None);
    let subjects: Vec<_> = view.read_with(&rig.cx, |v, _| v.revisions().iter().map(|r| r.message.clone()).collect());
    assert_eq!(subjects, ["add b", "change a"], "newest first");
    click(&mut rig, "svn-incoming-1");
    let files = view.read_with(&rig.cx, |v, _| v.files());
    assert_eq!(files.len(), 1);
    assert_eq!((files[0].0.action.as_str(), files[0].0.path.as_str()), ("M", "/trunk/a.txt"));
    click(&mut rig, "svn-incoming-file-0");
    let ws = rig.ws.clone();
    rig.until("the diff", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).diff_tab().is_some()));
    let tab = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab()).unwrap().0;
    rig.until("the change", |cx| tab.read_with(cx, |t, _| !t.is_loading() && t.hunks().len() == 1));
    assert!(!rig.cx.update(|window, cx| window.has_active_dialog(cx)), "the window makes way for the diff");
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n", "nothing is updated by looking");

    let ws = rig.ws.downgrade();
    rig.cx.update(|window, cx| svnview::open_incoming(git.clone(), ws, window, cx));
    rig.cx.run_until_parked();
    rig.until("the revisions again", |cx| {
        cx.update(|window, _| window.refresh());
        cx.debug_bounds("svn-incoming-1").is_some()
    });
    click(&mut rig, "svn-incoming-update");
    let a = dir.join("a.txt");
    rig.until("the update", |_| std::fs::read_to_string(&a).unwrap() == "two\n");
}

#[gpui_kit::test]
fn working_copies_shows_each_checkout_and_checks_a_partial_one_out_in_full(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, url, server)) = checkout(cx) else { return };
    commit_elsewhere(&server, &url, "b.txt", "new\n", "add b");
    svn(&dir, &["update", "-q", "--set-depth", "empty"]);
    let view = rig.cx.update(|window, cx| svnview::open_working_copies(git.clone(), window, cx));
    rig.until("the working copies", |cx| view.read_with(cx, |v, _| !v.is_busy()));
    let info = view.read_with(&rig.cx, |v, _| v.infos()[0].clone());
    assert_eq!((info.url.as_str(), info.depth.as_str()), (format!("{url}/trunk").as_str(), "empty"));
    click(&mut rig, "svn-copy-fix-0");
    assert!(!dir.join("b.txt").exists(), "it asks first");
    click(&mut rig, "svn-copy-fix-now");
    rig.until("the full checkout", |cx| {
        view.read_with(cx, |v, _| !v.is_busy() && v.infos().first().is_some_and(|i| i.depth == "infinity"))
    });
    assert!(dir.join("a.txt").exists() && dir.join("b.txt").exists());
}

#[gpui_kit::test]
fn the_repository_browser_opens_folders_shows_history_and_text_and_changes_the_repository(cx: &mut TestAppContext) {
    let Some((mut rig, git, _dir, url, _server)) = checkout(cx) else { return };
    let ws = rig.ws.downgrade();
    let root = url.clone();
    let view = rig.cx.update(|window, cx| svnview::open_browser(git.clone(), ws, Some(root), window, cx));
    let ready = |rig: &mut Rig| {
        rig.until("the repository", |cx| view.read_with(cx, |v, _| !v.is_busy()));
        assert_eq!(view.read_with(&rig.cx, |v, _| v.error().map(str::to_owned)), None);
        rig.cx.run_until_parked();
    };
    let names = |rig: &Rig| view.read_with(&rig.cx, |v, _| v.names());
    ready(&mut rig);
    assert_eq!(names(&rig), ["branches", "trunk"]);
    click(&mut rig, "svn-browser-toggle-1");
    ready(&mut rig);
    assert_eq!(names(&rig), ["branches", "trunk", "a.txt"]);
    click(&mut rig, "svn-browser-2");
    ready(&mut rig);
    assert_eq!(view.read_with(&rig.cx, |v, _| v.commits()[0].message.trim().to_owned()), "first");
    click(&mut rig, "svn-browser-preview");
    ready(&mut rig);
    assert_eq!(view.read_with(&rig.cx, |v, _| v.text().map(str::to_owned)).as_deref(), Some("one\n"));
    click(&mut rig, "svn-browser-history");
    ready(&mut rig);

    let change = |rig: &mut Rig, change, at: &str, target: &str| {
        rig.cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.ask(change, at.to_owned(), window, cx);
                v.fill_form(target, "from the browser", window, cx);
            })
        });
        click(rig, "svn-change-ok");
        ready(rig);
    };
    change(&mut rig, svnview::Change::Folder, &url, "my tags");
    assert_eq!(names(&rig), ["branches", "my tags", "trunk", "a.txt"]);
    change(&mut rig, svnview::Change::Copy, &format!("{url}/trunk"), &format!("{url}/v1"));
    assert_eq!(names(&rig), ["branches", "my tags", "trunk", "a.txt", "v1"]);
    change(&mut rig, svnview::Change::Delete, &format!("{url}/my%20tags"), "");
    assert_eq!(names(&rig), ["branches", "trunk", "a.txt", "v1"]);
    assert_eq!(svn(rig.dir.path(), &["log", "-q", &url]).lines().filter(|l| l.starts_with('r')).count(), 5);

    let out = tempfile::tempdir().unwrap();
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.export_to(format!("{url}/trunk"), out.path().into(), cx)));
    ready(&mut rig);
    assert_eq!(std::fs::read_to_string(out.path().join("trunk/a.txt")).unwrap(), "one\n");
    assert!(!out.path().join("trunk/.svn").exists());
}

/// A copy whose format is older than what svn writes can be converted, after a question; `svn` 1.15 is a script here
/// that answers for its version and its `upgrade`, and the installed svn does the rest.
#[cfg(unix)]
#[gpui_kit::test]
fn configured_branches_replace_the_layout_of_the_repository(cx: &mut TestAppContext) {
    use ide_gpui::vcs::git::svn::branches::open_branches;
    let Some((mut rig, git, dir, url, server)) = checkout(cx) else { return };
    svn(server.path(), &["mkdir", "-q", "-m", "work", &format!("{url}/work")]);
    let work = format!("{url}/work/feature");
    svn(server.path(), &["copy", "-q", "-m", "feature", &format!("{url}/trunk"), &work]);

    let open = |rig: &mut Rig| {
        let dialog = rig.cx.update(|window, cx| open_branches(git.clone(), dir.clone(), window, cx));
        let probe = dialog.clone();
        rig.until("the layout", |cx| !probe.read_with(cx, |d, _| d.is_busy()));
        dialog
    };
    let dialog = open(&mut rig);
    let mut layout = dialog.read_with(&rig.cx, |d, cx| d.layout(cx));
    assert_eq!(layout.trunk_url, format!("{url}/trunk"));
    assert!(layout.branch_locations.contains(&format!("{url}/branches")), "{layout:?}");

    layout.branch_locations = vec![format!("{url}/work/")];
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_layout(&layout, window, cx)));
    click(&mut rig, "svn-branches-save");
    rig.until("the window closed", |cx| !cx.update(|window, cx| window.has_active_dialog(cx)));

    let again = open(&mut rig);
    assert_eq!(again.read_with(&rig.cx, |d, cx| d.layout(cx)).branch_locations, [format!("{url}/work")]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let found = backend.host.project(&backend.window).unwrap().settings.effective().vcs.svn.branch_configurations;
    assert_eq!(found.len(), 1, "{found:?}");
}

#[gpui_kit::test]
fn working_copies_converts_a_copy_to_a_newer_format(cx: &mut TestAppContext) {
    let Some((mut rig, git, dir, _url, server)) = checkout(cx) else { return };
    let (tool, log) = (server.path().join("svn115"), server.path().join("upgrades"));
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in\n*--version*) echo 1.15.0; exit;;\nesac\nfor a; do\nif [ \"$a\" = upgrade ]; then echo \"$@\" >> '{}'; exit; fi\ndone\nexec svn \"$@\"\n",
        log.display()
    );
    std::fs::write(&tool, script).unwrap();
    common::make_executable(&tool);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "vcs.svn.executable".into(),
        serde_json::to_string(&tool).unwrap(),
    )
    .unwrap();
    let view = rig.cx.update(|window, cx| svnview::open_working_copies(git.clone(), window, cx));
    rig.until("the working copies", |cx| view.read_with(cx, |v, _| !v.is_busy()));
    click(&mut rig, "svn-copy-convert-0");
    assert!(!log.exists(), "it asks first");
    click(&mut rig, "svn-copy-convert-now");
    rig.until("the upgrade", |cx| log.exists() && view.read_with(cx, |v, _| !v.is_busy()));
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(ran.contains("--compatible-version 1.15") && ran.contains(&dir.display().to_string()), "{ran}");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.error().map(str::to_owned)), None);
}
