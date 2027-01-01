//! The Node interpreter field of the npm and Node.js run forms (web `nodeInterpreter` of `features/run/types.ts`):
//! Project default, one of the detected installs, or a path typed in the field.

use ide_host::ops;
use ide_sdk::{Sdk, SdkKind};
use std::path::Path;

/// The detected installs as (path, label): `Node.js 22.11.0 (nvm)`, with the path added where labels repeat.
pub fn interpreter_choices(sdks: Vec<Sdk>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for sdk in sdks {
        let path = sdk.path.to_path_buf().display().to_string();
        if out.iter().any(|(p, _)| *p == path) {
            continue;
        }
        let name = if sdk.name.is_empty() { path.clone() } else { sdk.name.clone() };
        let label = if sdk.source.is_empty() { name } else { format!("{name} ({})", sdk.source) };
        out.push((path, label));
    }
    let labels: Vec<String> = out.iter().map(|(_, l)| l.clone()).collect();
    for (path, label) in &mut out {
        if labels.iter().filter(|l| *l == label).count() > 1 {
            *label = format!("{label}  {}", home_relative(Path::new(path)));
        }
    }
    out
}

fn home_relative(path: &Path) -> String {
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// The Node installs found on this machine (`PATH`, nvm, Volta, fnm, mise, asdf), newest first.
pub async fn interpreter_options(host: &std::sync::Arc<ide_host::Host>, window: &str) -> Vec<(String, String)> {
    interpreter_choices(ops::sdk::sdk_detect(host, window, SdkKind::Node).await.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sdk(path: &str, version: &str, source: &str) -> Sdk {
        Sdk {
            path: Path::new(path).to_path_buf().into(),
            name: format!("Node.js {version}"),
            version: Some(version.into()),
            source: source.into(),
            home: None,
            extra: None,
        }
    }

    #[test]
    fn choices_show_version_and_source_and_tell_repeated_labels_apart_by_path() {
        let choices = interpreter_choices(vec![
            sdk("/n/22/bin/node", "22.11.0", "nvm"),
            sdk("/usr/bin/node", "20.18.0", "path"),
            sdk("/a/bin/node", "18.20.4", "fnm"),
            sdk("/b/bin/node", "18.20.4", "fnm"),
            sdk("/usr/bin/node", "20.18.0", "path"),
        ]);
        assert_eq!(
            choices,
            [
                ("/n/22/bin/node".to_owned(), "Node.js 22.11.0 (nvm)".to_owned()),
                ("/usr/bin/node".to_owned(), "Node.js 20.18.0 (path)".to_owned()),
                ("/a/bin/node".to_owned(), "Node.js 18.20.4 (fnm)  /a/bin/node".to_owned()),
                ("/b/bin/node".to_owned(), "Node.js 18.20.4 (fnm)  /b/bin/node".to_owned()),
            ]
        );
    }
}
