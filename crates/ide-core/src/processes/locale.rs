//! A UTF-8 character set for the programs the IDE starts.
//!
//! On Linux a JVM, `svn` and others take the encoding of file names from the locale: without a UTF-8 one,
//! `javac Отчёт.java` is an invalid file name. Over SSH, in a container or as a service the variables are often missing,
//! or name a locale of another computer (a Mac sends `LC_CTYPE=UTF-8`, a desktop `ru_RU.UTF-8`).
//!
//! macOS and Windows are left alone: there the JVM does not ask the locale for the encoding of file names.

use std::ffi::OsString;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// The variables that name a locale for `setlocale`, the strongest first. Others with such a prefix are not ours:
/// SSH setups carry values of their own in names like `LC_TERMINAL`.
const VARIABLES: [&str; 14] = [
    "LC_ALL",
    "LC_CTYPE",
    "LC_COLLATE",
    "LC_MESSAGES",
    "LC_MONETARY",
    "LC_NUMERIC",
    "LC_TIME",
    "LC_ADDRESS",
    "LC_IDENTIFICATION",
    "LC_MEASUREMENT",
    "LC_NAME",
    "LC_PAPER",
    "LC_TELEPHONE",
    "LANG",
];
/// Those that decide the character set.
const CHARSET_VARIABLES: [&str; 3] = ["LC_ALL", "LC_CTYPE", "LANG"];
const UTF_8: &str = "UTF-8";

/// What to change in an environment, and what stays although names outside ASCII will not work with it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Repair {
    /// `None` removes the variable.
    changes: Vec<(&'static str, Option<String>)>,
    /// A variable that somebody set to an installed locale with another character set.
    kept: Option<(&'static str, String)>,
}

/// Gives this process a UTF-8 character set for its children where it has none that works. Nothing else changes, so
/// dates, sorting and messages stay as they are. What somebody chose on purpose stays too, `LC_ALL=C` among it.
///
/// Changes the environment: call it at startup, after the login shell's is taken and before another thread starts.
pub fn repair_process_env() {
    if !cfg!(target_os = "linux") {
        return;
    }
    // `locale` fails to start where musl has none to ask, and needs none: its names are UTF-8.
    let Some(now) = charmap(None) else { return };
    if now.as_deref() == Some(UTF_8) {
        return;
    }
    let repair = repair(|name| std::env::var(name).ok(), installed_charset, installed_utf8_locale);
    for (name, value) in &repair.changes {
        match value {
            Some(value) => {
                tracing::info!("No usable UTF-8 locale in the environment: programs start with {name}={value}");
                // SAFETY: documented to run at startup, before another thread reads the environment.
                unsafe { std::env::set_var(name, value) };
            }
            None => {
                tracing::info!("{name} names a locale that this machine does not have: programs start without it");
                // SAFETY: as above.
                unsafe { std::env::remove_var(name) };
            }
        }
    }
    if let Some((name, value)) = repair.kept {
        tracing::warn!("{name}={value} is not UTF-8: Java, Subversion and others will refuse other file names");
    }
}

/// One variable naming a missing locale makes `setlocale(LC_ALL, "")` fail for all categories, as the JVM calls it. It
/// has no effect but that, so it goes.
fn repair(
    var: impl Fn(&str) -> Option<String>,
    charset: impl Fn(&str) -> Option<String>,
    utf8: impl FnOnce() -> Option<String>,
) -> Repair {
    let mut repair = Repair::default();
    let mut decides = None;
    for name in VARIABLES {
        let Some(value) = var(name).filter(|v| !v.is_empty()) else { continue };
        match charset(&value) {
            None => repair.changes.push((name, None)),
            Some(charset) if CHARSET_VARIABLES.contains(&name) => {
                decides.get_or_insert((name, value, charset));
            }
            Some(_) => {}
        }
    }
    match decides {
        Some((_, _, charset)) if charset == UTF_8 => {}
        // `LANG=C` is what a service or a container starts with, not a choice.
        Some((name, value, _)) if name != "LANG" || !matches!(value.as_str(), "C" | "POSIX") => {
            repair.kept = Some((name, value));
        }
        _ => repair.changes.extend(utf8().map(|locale| ("LC_CTYPE", Some(locale)))),
    }
    repair
}

/// `env` without the variables that name a locale this machine does not have (see [`repair_process_env`]), for what a
/// login shell exports.
pub fn without_missing(mut env: Vec<(OsString, OsString)>) -> Vec<(OsString, OsString)> {
    if cfg!(target_os = "linux") {
        env.retain(|(name, value)| {
            let names_locale = VARIABLES.iter().any(|v| name == v) && !value.is_empty();
            !names_locale || value.to_str().is_none_or(|value| charmap(Some(value)).is_none_or(|c| c.is_some()))
        });
    }
    env
}

/// Gives `cmd` the `C` locale, so that its messages can be parsed, and on Linux a UTF-8 character set with it: what the
/// tool starts in turn (a Git hook in Java) sees file names as they are.
pub fn c_with_utf8(cmd: &mut Command) -> &mut Command {
    if !cfg!(target_os = "linux") {
        return cmd.env("LC_ALL", "C").env("LANG", "C");
    }
    for name in VARIABLES {
        cmd.env_remove(name);
    }
    cmd.env("LANG", "C").env("LC_CTYPE", utf8_locale())
}

/// A UTF-8 locale this machine has, for a tool that must get one: the user's own, else an installed one.
pub fn utf8_locale() -> &'static str {
    static LOCALE: OnceLock<String> = OnceLock::new();
    LOCALE.get_or_init(|| {
        let own = || CHARSET_VARIABLES.iter().filter_map(|k| std::env::var(k).ok());
        let named_utf8 = |name: &String| normalized(name).contains("utf8");
        if cfg!(target_os = "macos") {
            return own().find(named_utf8).unwrap_or_else(|| "en_US.UTF-8".into());
        }
        if charmap(None).is_none() {
            return own().find(named_utf8).unwrap_or_else(|| "C.UTF-8".into());
        }
        own()
            .find(|name| installed_charset(name).as_deref() == Some(UTF_8))
            .or_else(installed_utf8_locale)
            .unwrap_or_else(|| "C.UTF-8".into())
    })
}

/// The character set of an installed locale; `None` when this machine does not have it.
fn installed_charset(name: &str) -> Option<String> {
    charmap(Some(name)).flatten()
}

/// Whether `locale` itself, by its name or its path, reports an error in what was written to its standard error.
fn complains(stderr: &str) -> bool {
    stderr.lines().filter_map(|line| line.split_once(": ")).any(|(who, _)| who.rsplit('/').next() == Some("locale"))
}

/// The character set that programs get with the locale `name`, or without one in this environment: `Some(None)` when
/// they cannot set it. `None` where there is no `locale` to ask.
fn charmap(name: Option<&str>) -> Option<Option<String>> {
    charmap_from(&mut probe(), name)
}

fn charmap_from(locale: &mut Command, name: Option<&str>) -> Option<Option<String>> {
    locale.arg("charmap");
    if let Some(name) = name {
        locale.env("LC_ALL", name);
    }
    let out = locale.output().ok()?;
    // It succeeds with a missing locale as well, and says so.
    let missing = complains(&String::from_utf8_lossy(&out.stderr));
    Some((!missing).then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()))
}

fn installed_utf8_locale() -> Option<String> {
    let out = probe().arg("-a").output().ok()?;
    pick_utf8(&String::from_utf8_lossy(&out.stdout))
}

/// `locale`, without a console window on Windows. Not by [`crate::process::prepare`]: that takes the login shell's
/// environment, which is read with the help of these answers.
fn probe() -> Command {
    let mut command = Command::new("locale");
    command.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(crate::process::CREATE_NO_WINDOW);
    }
    command
}

/// The preferred UTF-8 locale among the lines of `locale -a`. `C.UTF-8` changes nothing but the character set; older
/// systems lack it.
fn pick_utf8(installed: &str) -> Option<String> {
    let names: Vec<&str> = installed.lines().map(str::trim).filter(|l| normalized(l).ends_with("utf8")).collect();
    let find = |wanted: &str| names.iter().find(|n| normalized(n) == wanted);
    find("c.utf8").or_else(|| find("en_us.utf8")).or(names.first()).map(|n| (*n).to_owned())
}

/// `ru_RU.UTF-8` in a variable is `ru_RU.utf8` in the list of `locale -a`.
fn normalized(name: &str) -> String {
    name.to_ascii_lowercase().replace('-', "")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The repair of `env` on a machine that has `C`, `POSIX`, `C.UTF-8`, `de_DE.UTF-8` and `ru_RU.KOI8-R`.
    fn repaired(env: &[(&str, &str)]) -> Repair {
        let charset = |name: &str| match name {
            "C" | "POSIX" => Some("ANSI_X3.4-1968".to_owned()),
            "C.UTF-8" | "de_DE.UTF-8" => Some("UTF-8".to_owned()),
            "ru_RU.KOI8-R" => Some("KOI8-R".to_owned()),
            _ => None,
        };
        let var = |name: &str| env.iter().find(|(n, _)| *n == name).map(|(_, v)| (*v).to_owned());
        repair(var, charset, || Some("C.UTF-8".to_owned()))
    }

    fn set() -> (&'static str, Option<String>) {
        ("LC_CTYPE", Some("C.UTF-8".to_owned()))
    }

    #[test]
    fn an_environment_without_a_character_set_gets_one() {
        for env in [&[][..], &[("LANG", "")], &[("LANG", "C")], &[("LANG", "POSIX")], &[("LC_TIME", "de_DE.UTF-8")]] {
            assert_eq!(repaired(env).changes, [set()], "{env:?}");
        }
    }

    /// As SSH forwards them from a Mac and from another Linux.
    #[test]
    fn variables_that_name_a_missing_locale_go() {
        assert_eq!(repaired(&[("LC_CTYPE", "UTF-8")]).changes, [("LC_CTYPE", None), set()]);
        assert_eq!(repaired(&[("LANG", "ru_RU.UTF-8")]).changes, [("LANG", None), set()]);
        let both = repaired(&[("LC_ALL", "ru_RU.UTF-8"), ("LANG", "de_DE.UTF-8")]);
        assert_eq!(both.changes, [("LC_ALL", None)], "the other one is enough");
        // The JVM would fall back to ASCII for this one alone.
        let time = repaired(&[("LC_CTYPE", "C.UTF-8"), ("LC_TIME", "ru_RU.UTF-8")]);
        assert_eq!(time.changes, [("LC_TIME", None)]);
    }

    #[test]
    fn what_works_or_was_chosen_stays() {
        assert_eq!(repaired(&[("LANG", "de_DE.UTF-8")]), Repair::default());
        assert_eq!(repaired(&[("LC_ALL", "C.UTF-8"), ("LANG", "C")]), Repair::default());
        for (name, value) in [("LC_ALL", "C"), ("LC_CTYPE", "POSIX"), ("LANG", "ru_RU.KOI8-R")] {
            let repair = repaired(&[(name, value)]);
            assert_eq!((repair.changes, repair.kept), (Vec::new(), Some((name, value.to_owned()))));
        }
    }

    #[test]
    fn picks_an_installed_utf8_locale() {
        assert_eq!(pick_utf8("C\nC.utf8\nPOSIX\nen_US.utf8\n").as_deref(), Some("C.utf8"));
        assert_eq!(pick_utf8("C\nPOSIX\nde_DE.UTF-8\nen_US.utf8\n").as_deref(), Some("en_US.utf8"));
        assert_eq!(pick_utf8("C\nPOSIX\nja_JP.UTF-8\n").as_deref(), Some("ja_JP.UTF-8"));
        assert_eq!(pick_utf8("C\nPOSIX\n"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_login_shell_hands_on_only_installed_locales() {
        if charmap(None).is_none() {
            crate::needs::skipped("locale", "no `locale` to ask");
            return;
        }
        let env = [("LANG", "xx_XX.UTF-8"), ("LC_ALL", "C"), ("LC_TERMINAL", "iTerm2"), ("EDITOR", "vi")];
        let env = env.map(|(k, v)| (k.into(), v.into())).to_vec();
        assert_eq!(without_missing(env.clone()), env[1..]);
    }

    /// The loader writes to the standard error of every program when a preload library is gone.
    #[cfg(target_os = "linux")]
    #[test]
    fn what_others_print_does_not_make_a_locale_missing() {
        if charmap(None).is_none() {
            crate::needs::skipped("locale", "no `locale` to ask");
            return;
        }
        let ask = |name| charmap_from(probe().env("LD_PRELOAD", "/gone/libgone.so"), Some(name)).unwrap();
        assert!(ask("C").is_some(), "installed");
        assert_eq!(ask("xx_XX.UTF-8"), None, "missing");
    }

    #[test]
    fn knows_the_complaint_of_locale() {
        assert!(complains("locale: Cannot set LC_ALL to default locale: No such file or directory\n"));
        let wrapped =
            "wrapper: hello\n/usr/bin/locale: Cannot set LC_CTYPE to default locale: No such file or directory";
        assert!(complains(wrapped), "started by its path");
        assert!(!complains("ERROR: ld.so: object 'libgone.so' from LD_PRELOAD cannot be preloaded: ignored.\n"));
        assert!(!complains(""));
    }
}
