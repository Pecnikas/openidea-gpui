//! What a Kotlin file sees of the other files of its project, for its colours before a language server answers: the
//! functions and properties of its package and its imports, the properties of classes and the constants of enums.

use super::kotlin_files::files_of;
use crate::Host;
use ide_command::command;
use ide_core::{IdeResult, IpcPath};
use ide_language::{KotlinNames, is_test_source};

/// The names that the Kotlin file `path`, whose text is `text`, has from other files.
#[command(trust = trusted)]
pub async fn kotlin_names(host: &Host, window: &str, path: IpcPath, text: String) -> IdeResult<KotlinNames> {
    files_of(host, window, move |_, files, project| {
        let test = is_test_source(path.0.strip_prefix(&project.root).unwrap_or(&path.0));
        let others = files.iter().filter(|f| f.path != path.0 && (test || !f.test));
        KotlinNames::of(&text, others.map(|f| &f.declared))
    })
    .await
}

ide_command::domain!(kotlin_names: kotlin_names);

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_sees_its_package_as_it_is_in_the_editor() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap().join("shop");
        let file = |name: &str, text: &str| {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        };
        let own = file("src/main/kotlin/App.kt", "package shop\nval own = 1\n");
        let other = file("src/main/kotlin/Other.kt", "package shop\nfun first() {}\nenum class Kind { A }\n");
        let test = file("src/test/kotlin/AppTest.kt", "package shop\nfun fake() {}\n");
        let host = Host::new(crate::HostConfig::for_test(tmp.path()));
        host.trust.decide(&root, true, false).unwrap();
        host.open_project("main", &root).unwrap();
        let names = async |path: &std::path::Path| {
            let found = kotlin_names(&host, "main", path.into(), "package shop\n".into()).await.unwrap();
            let mut names: Vec<String> = found.functions.into_keys().chain(found.types.into_keys()).collect();
            names.extend(found.properties.into_keys());
            names.sort();
            names
        };
        assert_eq!(names(&own).await, ["Kind", "first"]);
        assert_eq!(names(&test).await, ["Kind", "first", "own"]);

        let doc = crate::ops::doc::doc_open(&host, "main", other.clone()).await.unwrap().id;
        let changes = vec![ide_core::TextChange { from: 0, to: 0, insert: "// one\n".into() }];
        crate::ops::doc::doc_edit(&host, "main", doc, 0, ide_core::ChangeSet { changes }).await.unwrap();
        assert_eq!(names(&own).await, ["Kind", "first"]);
        let later = file("src/main/kotlin/Later.kt", "package shop\nfun later() {}\n");
        super::super::kotlin_files::files_changed(&root, [&later]);
        assert_eq!(names(&own).await, ["Kind", "first", "later"]);
    }
}
