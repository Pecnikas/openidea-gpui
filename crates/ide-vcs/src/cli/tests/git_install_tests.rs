#[cfg(any(windows, test))]
use crate::cli::git_binary::{git_install_dirs, git_msystem, prefer_real_git};
use std::path::{Path, PathBuf};

fn normalized(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[test]
fn prefers_the_real_binary_next_to_the_git_for_windows_launcher() {
    let launcher = PathBuf::from("/Git/cmd/git.exe");
    let real = PathBuf::from("/Git/mingw64/bin/git.exe");
    assert_eq!(normalized(&prefer_real_git(launcher.clone(), |p| p == real)), normalized(&real));
    // Without the real binary the launcher stays.
    assert_eq!(prefer_real_git(launcher.clone(), |_| false), launcher);
    // Any other git path is left alone.
    let other = PathBuf::from("/usr/bin/git");
    assert_eq!(prefer_real_git(other.clone(), |_| true), other);
    // ARM64 Git for Windows installs its real binary under clangarm64.
    let arm = PathBuf::from("/Git/clangarm64/bin/git.exe");
    assert_eq!(normalized(&prefer_real_git(launcher, |p| p == arm)), normalized(&arm));
}

#[test]
fn git_for_windows_binary_gets_its_own_directories_on_path() {
    let dirs = git_install_dirs(Path::new("/Git/mingw64/bin/git.exe")).unwrap();
    assert_eq!(
        dirs.iter().map(|d| normalized(d)).collect::<Vec<_>>(),
        ["/Git/mingw64/bin", "/Git/usr/bin", "/Git/bin", "/Git/cmd"]
    );
    assert!(git_install_dirs(Path::new("/usr/bin/git")).is_none());
    assert!(git_install_dirs(Path::new("/opt/git/git")).is_none());
    assert_eq!(git_msystem(Path::new("/Git/mingw64/bin/git.exe")).as_deref(), Some("MINGW64"));
    assert_eq!(git_msystem(Path::new("/Git/clangarm64/bin/git.exe")).as_deref(), Some("CLANGARM64"));
    assert_eq!(git_msystem(Path::new("/usr/bin/git")), None);
}
