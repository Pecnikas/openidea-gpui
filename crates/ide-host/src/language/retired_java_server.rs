//! java-analyzer, the second Java server that earlier versions offered. Who used it gets Eclipse JDT LS and is told why.

use ide_core::event::NotifyLevel;
use ide_core::settings::Settings;
use ide_core::{IdeEvent, SharedSink, tool_path};
use std::path::{Path, PathBuf};
use std::sync::{Once, OnceLock};

const NAME: &str = "java-analyzer";
/// Left in the IDE's data folder once the change was announced.
const ANNOUNCED: &str = "java-analyzer-retired";

pub(crate) struct RetiredJavaServer {
    data_dir: PathBuf,
    sink: SharedSink,
    check: Once,
    /// Asked for every file, where nothing in the settings names java-analyzer.
    found: OnceLock<bool>,
}

impl RetiredJavaServer {
    pub(crate) fn new(data_dir: PathBuf, sink: SharedSink) -> Self {
        Self { data_dir, sink, check: Once::new(), found: OnceLock::new() }
    }

    /// Turns JDT LS on in `s`, the settings for the servers of a Java file, where they left Java to java-analyzer.
    pub(crate) fn replace(&self, s: &mut Settings) {
        let chosen = ide_sdk::apply::chose_java_analyzer(s, || *self.found.get_or_init(|| self.installed(NAME)));
        if chosen && let Some(jdtls) = s.language_servers.get_mut("jdtls") {
            jdtls.enabled = true;
        }
        self.check.call_once(|| {
            if chosen {
                self.announce("It was the Java server of your settings, which turn JDT LS off.");
            } else if self.stood_in(s) {
                self.announce("It served Java because JDT LS is not installed.");
            }
        });
    }

    /// Whether it served Java in place of a JDT LS that is missing.
    fn stood_in(&self, s: &Settings) -> bool {
        let configured = |name: &str| {
            s.tool_path(name).is_some()
                || s.language_servers.get(name).is_some_and(|ls| !ls.enabled || !ls.command.trim().is_empty())
        };
        let own_server = s.language_servers.values().any(|ls| ls.enabled && ls.languages.iter().any(|l| l == "java"));
        !own_server && !configured("jdtls") && !configured(NAME) && !self.installed("jdtls") && self.installed(NAME)
    }

    fn installed(&self, name: &str) -> bool {
        ide_tools::tools_dir(&self.data_dir).join(name).is_dir()
            || tool_path::find_command(name, &tool_path::search_path(), Path::new("")).is_some()
    }

    fn announce(&self, why: &str) {
        let announced = self.data_dir.join(ANNOUNCED);
        if announced.exists() {
            return;
        }
        if let Err(e) = std::fs::create_dir_all(&self.data_dir).and_then(|()| std::fs::write(&announced, "")) {
            tracing::warn!("{}: {e}", announced.display());
        }
        self.sink.emit(IdeEvent::Notify {
            level: NotifyLevel::Info,
            title: "Java now uses Eclipse JDT LS".into(),
            body: Some(format!("OpenIDEA no longer offers java-analyzer. {why}")),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::settings::LanguageServerSettings;
    use std::sync::{Arc, Mutex};

    fn settings(entries: &[(&str, bool)]) -> Settings {
        let mut s = Settings::default();
        for (name, enabled) in entries {
            let entry = LanguageServerSettings { enabled: *enabled, ..Default::default() };
            s.language_servers.insert((*name).into(), entry);
        }
        s
    }

    /// Whether JDT LS is on after the replacement, and what was announced, in projects opened one after another.
    fn replaced(data: &Path, s: &Settings) -> (bool, Vec<String>) {
        let told = Arc::new(Mutex::new(Vec::new()));
        let sink: SharedSink = {
            let told = told.clone();
            Arc::new(move |event| {
                if let IdeEvent::Notify { title, body, .. } = event {
                    told.lock().unwrap().push(format!("{title}: {}", body.unwrap_or_default()));
                }
            })
        };
        let mut on = false;
        for _project in 0..2 {
            let retired = RetiredJavaServer::new(data.to_owned(), sink.clone());
            for _file in 0..2 {
                let mut s = s.clone();
                retired.replace(&mut s);
                on = s.language_servers.get("jdtls").is_none_or(|ls| ls.enabled);
            }
        }
        let told = told.lock().unwrap().clone();
        (on, told)
    }

    #[test]
    fn who_chose_java_analyzer_gets_jdt_ls_and_is_told_once() {
        let data = tempfile::tempdir().unwrap();
        let (on, told) = replaced(data.path(), &settings(&[("jdtls", false), ("java-analyzer", true)]));
        assert!(on);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("Eclipse JDT LS") && told[0].contains("no longer offers java-analyzer"), "{told:?}");

        // Installed by the IDE, without a word about it in the settings.
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(data.path().join("tools/java-analyzer")).unwrap();
        let (on, told) = replaced(data.path(), &settings(&[("jdtls", false)]));
        assert!(on && told.len() == 1, "{told:?}");
        // Where JDT LS is missing, the offer to install it comes besides.
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(data.path().join("tools/java-analyzer")).unwrap();
        let (on, told) = replaced(data.path(), &settings(&[]));
        let missing = !RetiredJavaServer::new(data.path().into(), Arc::new(ide_core::NullSink)).installed("jdtls");
        assert!(on && told.len() == usize::from(missing), "{told:?}");
    }

    #[test]
    fn nothing_changes_for_everybody_else() {
        let data = tempfile::tempdir().unwrap();
        // JDT LS, kmp-lsp and no Java server at all.
        for (entries, expected) in [
            (&[][..], true),
            (&[("jdtls", true)], true),
            (&[("jdtls", true), ("java-analyzer", true)], true),
            (&[("jdtls", false)], false),
            (&[("jdtls", false), ("java-analyzer", false)], false),
            (&[("jdtls", false), ("java-analyzer", false), ("kmp-lsp", false)], false),
        ] {
            assert_eq!(replaced(data.path(), &settings(entries)), (expected, Vec::new()), "{entries:?}");
        }
        // A server of one's own, the same program among them.
        let mut s = settings(&[("jdtls", false), ("java-analyzer", true)]);
        let own = s.language_servers.get_mut("java-analyzer").unwrap();
        (own.command, own.languages) = ("java-analyzer".into(), vec!["java".into()]);
        assert_eq!(replaced(data.path(), &s), (false, Vec::new()));
    }
}
