use crate::cli::restrict::{no_hooks, restrict};
use std::path::Path;
use std::process::Command;

#[test]
fn hooks_are_looked_up_where_nothing_can_be() {
    let setting = no_hooks();
    let folder = Path::new(setting.strip_prefix("core.hooksPath=").unwrap());
    assert!(folder.is_absolute() && !folder.exists());
    assert!(!folder.parent().unwrap().is_dir(), "{} could be created", folder.display());
}

#[test]
fn restrict_names_a_verifier_git_opens_directly_and_cannot_find() {
    let mut cmd = Command::new("git");
    restrict(&mut cmd);
    assert_eq!(cmd.get_envs().find(|(key, _)| *key == "GIT_ALLOW_PROTOCOL").unwrap().1, Some("".as_ref()));
    let args: Vec<_> = cmd.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
    let programs: Vec<_> = args.iter().filter_map(|arg| arg.split_once(".program=")).collect();
    assert_eq!(programs.len(), 4, "{args:?}");
    for (key, program) in programs {
        let program = Path::new(program);
        assert!(program.is_absolute(), "{key}.program is {program:?}: git would look that name up on PATH");
        assert!(!program.exists(), "{key}.program is {program:?}, which exists");
    }
}
