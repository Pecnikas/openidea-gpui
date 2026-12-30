//! A child's own proxy variable against the manual proxy of the settings. In a binary of its own: it sets the
//! process-wide proxy and environment.
#![cfg(unix)]

use ide_core::process::{host_env_with, prepare, set_shell_env};
use ide_core::proxy_settings::{PROXY_ENV, ProxyMode, ProxySettings, set_proxy};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

fn proxies(cmd: &mut Command) -> BTreeMap<String, String> {
    let out = cmd.output().unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| PROXY_ENV.iter().chain(&["NO_PROXY", "no_proxy"]).any(|n| n == k))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

fn child(dir: &Path, env: &[(&str, &str)]) -> BTreeMap<String, String> {
    let mut cmd = Command::new("/usr/bin/env");
    proxies(prepare(cmd.current_dir(dir).envs(env.iter().copied())))
}

#[test]
fn a_childs_own_proxy_variable_replaces_the_manual_one_in_both_cases() {
    let names = || PROXY_ENV.into_iter().chain(["NO_PROXY", "no_proxy"]);
    // SAFETY: the only test of this binary, before any thread starts.
    names().for_each(|name| unsafe { std::env::remove_var(name) });
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    set_proxy(ProxySettings { mode: ProxyMode::Manual, host: "manual".into(), port: 3128, ..Default::default() });
    let manual = child(root, &[]);
    assert_eq!(manual.len(), 8, "{manual:?}");
    for name in names() {
        let mut mine = manual.clone();
        mine.retain(|k, _| !k.eq_ignore_ascii_case(name));
        let later = proxies(host_env_with(Command::new("/usr/bin/env").current_dir(root), [name]));
        assert_eq!(later, mine, "set after the call");
        mine.insert(name.into(), "mine".into());
        assert_eq!(child(root, &[(name, "mine")]), mine, "on the command");
        // Nor does the inherited proxy that the manual one hid come back.
        let other = if name.starts_with(char::is_lowercase) { name.to_uppercase() } else { name.to_lowercase() };
        unsafe { std::env::set_var(&other, "hidden") };
        assert_eq!(child(root, &[(name, "mine")]), mine, "inherited in the other case");
        unsafe { std::env::remove_var(&other) };
        ide_core::project_env::set(root, vec![(name.into(), Some("mine".into()))]);
        assert_eq!(child(root, &[]), mine, "from the project's environment");
        ide_core::project_env::remove(root);
    }
    let twins = ide_core::process::manual_proxy_twins([("PORT", "1"), ("HTTPS_PROXY", "mine")]);
    assert_eq!(twins, [("https_proxy".to_owned(), "mine".to_owned())]);
    // What the login shell exports is no choice made for this child.
    set_shell_env(vec![("HTTPS_PROXY".into(), "http://from-rc:1".into())]);
    assert_eq!(child(root, &[("HTTPS_PROXY", "http://from-rc:1")])["https_proxy"], manual["https_proxy"]);
}
