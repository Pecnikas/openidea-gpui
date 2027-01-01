//! A locale that the environment names but the machine lacks, as SSH forwards it from another computer.
#![cfg(target_os = "linux")]

mod common;

use common::*;
use ide_vcs::Backend;

#[test]
fn a_named_locale_that_is_not_installed() {
    // SAFETY: the only test of this binary; the svn processes that it starts read the variables.
    unsafe {
        std::env::remove_var("LC_ALL");
        std::env::set_var("LC_CTYPE", "UTF-8");
        std::env::set_var("LANG", "xx_XX.UTF-8");
    }
    let Some(repo) = repo() else { return };
    let wc = repo.checkout("wc");
    let name = "Отчёт за год.txt";
    write(&wc, name, "x\n");
    wc.files_added(&[wc.root().join(name)]).unwrap();
    assert_eq!(rows(&wc), [format!("{name}:Added")]);
    commit(&wc, &[], "Новый отчёт");
    let log = wc.log(&ide_vcs::LogQuery { limit: 1, ..Default::default() }, &ide_core::CancellationToken::new());
    assert_eq!(log.unwrap()[0].summary, "Новый отчёт");
    assert_eq!(wc.commit_files("2").unwrap()[0].path, name);
}
