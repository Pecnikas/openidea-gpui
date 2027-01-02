use super::*;
use crate::documents::Documents;
use ide_core::{LanguageId, NullSink, WorkspaceEdit};
use std::sync::Arc;

/// The address of earlier versions, in parts: nothing here may name it as a place to get something from.
fn old(rest: &str) -> String {
    format!("https://github.com/{OLD_OWNER}/{OLD_REPOSITORY}{rest}")
}

fn manifest(value: &str) -> String {
    format!(
        "{{\n  \"dependencies\": {{\n    \"com.openidea.ide\": \"{value}\",\n    \"com.unity.ugui\": \"2.0.0\"\n  }}\n}}\n"
    )
}

const WITHOUT: &str = "{\n  \"dependencies\": {\n    \"com.unity.ugui\": \"2.0.0\"\n  }\n}\n";

fn project(manifest: &str) -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("Packages")).unwrap();
    std::fs::write(temp.path().join(MANIFEST), manifest).unwrap();
    temp
}

fn documents() -> Documents {
    Documents::new(Arc::new(NullSink), Box::new(|_, _| LanguageId::plain_text()))
}

/// Carries out the plan as the IDE does: what the project had, and the edit to undo it with.
fn add(docs: &Documents, root: &Path, overwrite: bool) -> IdeResult<(UnityPackage, Option<u32>)> {
    let text = std::fs::read_to_string(root.join(MANIFEST))?;
    let (before, plan) = plan(root, &text, overwrite)?;
    let Some(plan) = plan else { return Ok((before, None)) };
    let edit = WorkspaceEdit { files: plan.files, ..Default::default() };
    Ok((before, docs.apply_workspace_edit_with(&edit, &plan.contents)?))
}

/// Every file under `root`, by its path with `/`.
fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            if entry.file_type().unwrap().is_dir() {
                out.insert(format!("{name}/"), Vec::new());
                walk(root, &path, out);
            } else {
                out.insert(name, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// The folder as an earlier version of the IDE wrote it: `files` instead of what they hold now, a file that this
/// version does not have, and a lower version.
fn install_older(root: &Path) -> PathBuf {
    let dir = root.join(FOLDER);
    add(&documents(), root, false).unwrap();
    let package = std::fs::read_to_string(dir.join("package.json")).unwrap();
    let package = package.replace(&format!("\"{}\"", version()), "\"1.1.9\"");
    std::fs::create_dir_all(dir.join("Editor/Old/Deep")).unwrap();
    for (path, text) in [
        ("package.json", package.as_str()),
        ("Editor/Solution.cs", "class Solution {}\n"),
        ("Editor/Old.meta", "guid: 1\n"),
        ("Editor/Old/Gone.cs", "class Gone {}\n"),
        ("Editor/Old/Deep.meta", "guid: 2\n"),
        ("Editor/Old/Deep/Gone.cs", "class Gone2 {}\n"),
    ] {
        std::fs::write(dir.join(path), text).unwrap();
    }
    // This version has a file that one did not.
    std::fs::remove_file(dir.join("Editor/FileUtility.cs")).unwrap();
    let files = tree(&dir).into_iter().filter(|(path, _)| !path.ends_with('/') && path != RECORD);
    let record = Record { files: files.map(|(path, bytes)| (path, digest(&bytes))).collect() };
    std::fs::write(dir.join(RECORD), serde_json::to_vec(&record).unwrap()).unwrap();
    dir
}

/// The folder holds exactly this version.
fn assert_current(root: &Path) {
    let mut found = tree(&root.join(FOLDER));
    assert!(found.remove(RECORD).is_some());
    found.retain(|path, _| !path.ends_with('/'));
    let expected: BTreeMap<String, Vec<u8>> =
        FILES.iter().map(|(path, bytes)| ((*path).to_owned(), normalized(bytes).into_owned())).collect();
    assert_eq!(found.keys().collect::<Vec<_>>(), expected.keys().collect::<Vec<_>>());
    assert!(found == expected, "a file differs from the package");
    assert_eq!(status(root), UnityPackage::Installed);
}

#[test]
fn carries_every_file_of_the_package() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../toolkits/unity/editor");
    let files: Vec<String> =
        tree(&source).into_keys().filter(|path| !path.ends_with('/') && !path.starts_with("Tests~/")).collect();
    let mut listed: Vec<String> = FILES.iter().map(|(path, _)| (*path).to_owned()).collect();
    listed.sort();
    assert_eq!(listed, files, "list the files of toolkits/unity/editor in package/files.rs");
    assert_eq!(FILES.last().unwrap().0, "package.json");
}

/// A project is offered an update by the version alone.
#[test]
fn a_change_of_the_package_raises_its_version() {
    let mut all = blake3::Hasher::new();
    for (path, bytes) in FILES {
        all.update(path.as_bytes());
        all.update(digest(bytes).as_bytes());
    }
    let released = ("1.2.0", "931e467b0838936280646e9e5f1a429d36a633095cf24a1eaaa642f7d73bb1af");
    let now = (version().to_string(), all.finalize().to_hex().to_string());
    assert_eq!((now.0.as_str(), now.1.as_str()), released, "raise the version in package.json, then change both here");
}

#[test]
fn tells_the_old_address_from_every_other_source() {
    use UnityPackage::*;
    let temp = project("");
    let root = temp.path();
    let check = |text: &str, expected| {
        std::fs::write(root.join(MANIFEST), text).unwrap();
        assert_eq!(status(root), expected, "{text}");
    };
    for rest in ["", ".git", "/", ".git#stable", ".git#v1.0.0", ".git#v9.0.0", "#69cd2cd", ".git?path=/#main"] {
        check(&manifest(&old(rest)), Downloaded);
        check(&manifest(&format!("git+{}", old(rest))), Downloaded);
    }
    check(&manifest(&format!("git@github.com:{OLD_OWNER}/{OLD_REPOSITORY}.git#v1.0.0")), Downloaded);
    check(&manifest(&format!("ssh://git@github.com/{OLD_OWNER}/OpenIDEA-Unity.git")), Downloaded);
    for other in [
        "https://github.com/someone/openidea-unity.git#v1.0.0".to_owned(),
        old("-fork.git#v1.0.0"),
        old("").replace("github.com", "example.org"),
        "file:../openidea-unity".to_owned(),
        "1.0.0".to_owned(),
    ] {
        check(&manifest(&other), Installed);
    }
    check("{\"dependencies\":{\"com.openidea.ide\":{}}}", Installed);
    check(WITHOUT, Missing);
    check("{}", Missing);
    check("\u{feff}{\"dependencies\":{}}", Missing);
    for invalid in ["", "[]", "{", r#"{"dependencies":[]}"#, r#"{"dependencies":{},}"#] {
        check(invalid, Unreadable);
    }
    std::fs::remove_file(root.join(MANIFEST)).unwrap();
    assert_eq!(status(root), Unreadable);
}

#[test]
fn removes_only_its_line_from_the_manifest() {
    let ours = format!("\"{NAME}\": \"{}\"", old(".git#stable"));
    for (before, after) in [
        (format!("{{\n  \"dependencies\": {{\n    {ours},\n    \"a\": \"1\"\n  }},\n  \"testables\": []\n}}\n"), {
            "{\n  \"dependencies\": {\n    \"a\": \"1\"\n  },\n  \"testables\": []\n}\n"
        }),
        (
            format!("{{\n\t\"dependencies\": {{\n\t\t\"b\": \"2\",\n\t\t{ours},\n\t\t\"a\": \"1\"\n\t}}\n}}"),
            "{\n\t\"dependencies\": {\n\t\t\"b\": \"2\",\n\t\t\"a\": \"1\"\n\t}\n}",
        ),
        (
            format!("{{\n  \"dependencies\": {{\n    \"a\": \"1\",\n    {ours}\n  }}\n}}\n"),
            "{\n  \"dependencies\": {\n    \"a\": \"1\"\n  }\n}\n",
        ),
        (format!("{{\"dependencies\":{{{ours},\"a\":\"1\"}}}}"), r#"{"dependencies":{"a":"1"}}"#),
        (
            format!("{{\n  \"dependencies\": {{\n    {ours}\n  }},\n  \"é\": \"😀\"\n}}"),
            "{\n  \"dependencies\": {},\n  \"é\": \"😀\"\n}",
        ),
        (
            format!("{{ \"é😀\": 1, \"dependencies\": {{ {ours}, \"a\": \"1\" }} }}"),
            "{ \"é😀\": 1, \"dependencies\": { \"a\": \"1\" } }",
        ),
    ] {
        let Line::Old(edit) = line(&before).unwrap() else { panic!("{before}") };
        let mut document = Document::new(&before);
        document.apply_edits(&[edit]).unwrap();
        assert_eq!(document.text(), after);
        assert!(matches!(line(after).unwrap(), Line::Missing));
    }
}

#[test]
fn adds_the_folder_and_takes_it_back_in_one_step() {
    for (text, expected) in [
        (WITHOUT.to_owned(), UnityPackage::Missing),
        (manifest(&old(".git#stable")), UnityPackage::Downloaded),
        (manifest(&old(".git#stable")).replace('\n', "\r\n"), UnityPackage::Downloaded),
    ] {
        let (temp, docs) = (project(&text), documents());
        let root = temp.path();
        let before = tree(root);
        let (found, id) = add(&docs, root, false).unwrap();
        assert_eq!(found, expected);
        assert_current(root);
        let left = std::fs::read_to_string(root.join(MANIFEST)).unwrap();
        assert_eq!(left.replace("\r\n", "\n"), WITHOUT);
        assert_eq!(left.contains('\r'), text.contains('\r'));
        assert_eq!(add(&docs, root, true).unwrap(), (UnityPackage::Installed, None));
        docs.undo_workspace_edit(id.unwrap()).unwrap();
        assert!(tree(root) == before, "the undo left something behind");
    }
}

/// The settings for new files of the project are not for these: Unity reads UTF-8 and `.meta` files as they are.
#[test]
fn writes_the_files_byte_by_byte() {
    let (temp, docs) = (project(WITHOUT), documents());
    let config = "root = true\n[*]\ncharset = latin1\nend_of_line = crlf\ntrim_trailing_whitespace = true\n";
    std::fs::write(temp.path().join(".editorconfig"), config).unwrap();
    add(&docs, temp.path(), false).unwrap();
    assert_current(temp.path());
}

#[test]
fn updates_an_older_copy_and_removes_what_this_version_lacks() {
    let (temp, docs) = (project(WITHOUT), documents());
    let root = temp.path();
    let dir = install_older(root);
    assert_eq!(status(root), UnityPackage::Outdated);
    // A colleague's checkout has other line ends.
    let solution = dir.join("Editor/Solution.cs");
    std::fs::write(&solution, "class Solution {}\r\n").unwrap();
    std::fs::write(dir.join("Editor/Mine.cs"), "class Mine {}\n").unwrap();
    let before = tree(root);

    let (found, id) = add(&docs, root, false).unwrap();
    assert_eq!(found, UnityPackage::Outdated);
    assert!(!dir.join("Editor/Old").exists() && !dir.join("Editor/Old.meta").exists());
    assert_eq!(std::fs::read_to_string(dir.join("Editor/Mine.cs")).unwrap(), "class Mine {}\n");
    std::fs::remove_file(dir.join("Editor/Mine.cs")).unwrap();
    assert_current(root);
    std::fs::write(dir.join("Editor/Mine.cs"), "class Mine {}\n").unwrap();

    docs.undo_workspace_edit(id.unwrap()).unwrap();
    assert!(tree(root) == before, "the undo did not bring the older copy back");

    // Somebody's file keeps the folder it is in.
    std::fs::write(dir.join("Editor/Old/Mine.cs"), "class Mine {}\n").unwrap();
    add(&docs, root, false).unwrap();
    let old: Vec<String> = tree(&dir).into_keys().filter(|path| path.starts_with("Editor/Old")).collect();
    assert_eq!(old, ["Editor/Old/", "Editor/Old/Mine.cs"]);
}

#[test]
fn asks_before_it_replaces_a_changed_copy() {
    type Change = fn(&Path);
    let changes: [(&str, Change); 5] = [
        ("an edited file", |dir| std::fs::write(dir.join("Editor/Discovery.cs"), "mine").unwrap()),
        ("a deleted file", |dir| std::fs::remove_file(dir.join("README.md")).unwrap()),
        ("no record", |dir| std::fs::remove_file(dir.join(RECORD)).unwrap()),
        ("a record of files elsewhere", |dir| {
            std::fs::write(dir.join(RECORD), r#"{"files":{"../manifest.json":"1"}}"#).unwrap()
        }),
        ("a file where this version has one", |dir| std::fs::write(dir.join("Editor/FileUtility.cs"), "mine").unwrap()),
    ];
    for (what, change) in changes {
        let (temp, docs) = (project(&manifest(&old(".git"))), documents());
        let root = temp.path();
        let dir = install_older(root);
        std::fs::write(root.join(MANIFEST), manifest(&old(".git"))).unwrap();
        change(&dir);
        let before = tree(root);
        assert_eq!(status(root), UnityPackage::Changed, "{what}");
        assert_eq!(add(&docs, root, false).unwrap(), (UnityPackage::Changed, None), "{what}");
        assert!(tree(root) == before, "{what}: changed without asking");

        let (_, id) = add(&docs, root, true).unwrap();
        assert_current(root);
        assert_eq!(std::fs::read_to_string(root.join(MANIFEST)).unwrap(), WITHOUT, "{what}");
        docs.undo_workspace_edit(id.unwrap()).unwrap();
        assert!(tree(root) == before, "{what}: the undo did not bring the changes back");
    }
}

#[test]
fn leaves_a_package_that_is_not_the_ides() {
    let ours = r#"{"name":"com.openidea.ide","version":"1.0.0"}"#;
    // A clone under its own name, also beside a broken manifest or the old line, and a Git checkout in our folder.
    for (folder, git) in [("Packages/my-clone", false), (FOLDER, true)] {
        for text in [WITHOUT, "{", &manifest(&old(".git"))] {
            let temp = project(text);
            let dir = temp.path().join(folder);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("package.json"), ours).unwrap();
            if git {
                std::fs::write(dir.join(".git"), "gitdir: ../../.git/modules/x\n").unwrap();
            }
            let before = tree(temp.path());
            assert_eq!(status(temp.path()), UnityPackage::Installed, "{folder} {text}");
            _ = add(&documents(), temp.path(), true);
            assert!(tree(temp.path()) == before, "{folder} {text}");
        }
    }
    // Another package or anything else in our place.
    for file in ["package.json", "notes.txt"] {
        let temp = project(WITHOUT);
        let dir = temp.path().join(FOLDER);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(file), r#"{"name":"com.example.other"}"#).unwrap();
        assert_eq!(status(temp.path()), UnityPackage::Unreadable);
        let error = add(&documents(), temp.path(), true).unwrap_err();
        assert!(error.message.contains("is not the OpenIDEA package"), "{error}");
        assert_eq!(tree(&dir).len(), 1);
    }
    // Git leaves no empty folder, a file manager does.
    let temp = project(WITHOUT);
    std::fs::create_dir(temp.path().join(FOLDER)).unwrap();
    assert_eq!(add(&documents(), temp.path(), false).unwrap().0, UnityPackage::Missing);
    assert_current(temp.path());
}

#[test]
fn leaves_a_newer_copy() {
    let temp = project(WITHOUT);
    let dir = install_older(temp.path());
    for newer in ["99.0.0", "what"] {
        std::fs::write(dir.join("package.json"), format!("{{\"name\":\"{NAME}\",\"version\":\"{newer}\"}}")).unwrap();
        assert_eq!(add(&documents(), temp.path(), true).unwrap(), (UnityPackage::Installed, None));
    }
}

/// Unity must never see half of the package.
#[test]
fn a_failure_leaves_nothing_behind() {
    let (temp, docs) = (project(&manifest(&old(".git"))), documents());
    let root = temp.path();
    let before = tree(root);
    let (_, plan) = plan(root, &manifest(&old(".git")), false).unwrap();
    let mut plan = plan.unwrap();
    // The last step fails once every file is there.
    plan.files.push(FileEdit::Create { path: root.join(MANIFEST).into(), overwrite: false });
    let edit = WorkspaceEdit { files: plan.files, ..Default::default() };
    assert!(docs.apply_workspace_edit_with(&edit, &plan.contents).is_err());
    assert!(tree(root) == before);
}

#[cfg(unix)]
#[test]
fn writes_through_no_link() {
    use std::os::unix::fs::symlink;
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("keep.txt"), "keep").unwrap();
    let untouched = || assert_eq!(tree(outside.path()).keys().collect::<Vec<_>>(), ["keep.txt"]);

    // The folder itself, to somewhere and to nowhere.
    for target in [outside.path().to_owned(), outside.path().join("gone")] {
        let temp = project(WITHOUT);
        symlink(&target, temp.path().join(FOLDER)).unwrap();
        assert!(add(&documents(), temp.path(), true).is_err());
        untouched();
    }
    // `Packages`, and the manifest.
    let temp = tempfile::tempdir().unwrap();
    symlink(outside.path(), temp.path().join("Packages")).unwrap();
    assert!(manifest_path(temp.path()).is_err());
    let temp = project(WITHOUT);
    std::fs::rename(temp.path().join(MANIFEST), temp.path().join("other.json")).unwrap();
    symlink(temp.path().join("other.json"), temp.path().join(MANIFEST)).unwrap();
    assert!(manifest_path(temp.path()).is_err());
    assert_eq!(status(temp.path()), UnityPackage::Unreadable);
    // A folder inside an older copy.
    let temp = project(WITHOUT);
    let dir = install_older(temp.path());
    std::fs::remove_dir_all(dir.join("Editor/Old")).unwrap();
    symlink(outside.path(), dir.join("Editor/Old")).unwrap();
    for overwrite in [false, true] {
        assert!(add(&documents(), temp.path(), overwrite).is_err());
        untouched();
    }
}
