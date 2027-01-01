//! The template files of this app, synced as the same JSON entries that the web client keeps in its own storage.
//! Never use remote storage keys as paths.
use super::{Files, Host, IdeError, IdeResult, Json, Storage};
use ide_core::error::ErrorKind;

/// The template files in the configuration folder.
pub const LIVE_TEMPLATES: &str = "live-templates.json";
pub const LIVE_TEMPLATE_OPTIONS: &str = "live-template-options.json";
pub const POSTFIX_TEMPLATES: &str = "postfix-templates.json";
pub const EMMET: &str = "emmet.json";

const FILES: [(&str, &str); 4] = [
    ("openidea.liveTemplates.v1", LIVE_TEMPLATES),
    ("openidea.liveTemplates.options.v1", LIVE_TEMPLATE_OPTIONS),
    ("openidea.postfix.v1", POSTFIX_TEMPLATES),
    ("openidea.emmet.settings", EMMET),
];

fn known(key: &str) -> bool {
    FILES.iter().any(|(name, _)| *name == key)
}

pub(super) fn retain_known(value: &mut Json) {
    if let Some(map) = value.as_object_mut() {
        map.retain(|key, _| known(key));
    }
}

pub(super) fn keep_unknown(local: &mut Json, remote: Option<&Json>) {
    if let Some(remote) = remote.and_then(Json::as_object) {
        for (key, value) in remote {
            if !known(key) {
                local[key] = value.clone();
            }
        }
    }
}

pub(super) fn read(host: &Host) -> IdeResult<Files> {
    let mut entries = Files::new();
    for (key, file) in FILES {
        match std::fs::read_to_string(host.config_dir.join(file)) {
            Ok(text) => {
                entries.insert(key.to_owned(), text);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    validate(&entries)?;
    Ok(entries)
}

pub(super) fn validate(entries: &Files) -> IdeResult<()> {
    for (key, file) in FILES {
        if let Some(text) = entries.get(key)
            && !serde_json::from_str::<Json>(text).is_ok_and(|v| v.is_object())
        {
            return Err(IdeError::invalid(format!("Invalid template settings in {file}.")));
        }
    }
    Ok(())
}

pub(super) fn check_current(host: &Host, storage: &Storage) -> IdeResult<()> {
    if Some(&read(host)?) != storage.get("templates") {
        return Err(IdeError::new(ErrorKind::OutOfSync, "Local templates changed. Sync again."));
    }
    Ok(())
}

pub(super) fn apply(host: &Host, entries: &Files) -> IdeResult<()> {
    std::fs::create_dir_all(&host.config_dir)?;
    for (key, file) in FILES {
        let path = host.config_dir.join(file);
        if let Some(text) = entries.get(key) {
            ide_vfs::write_atomic_private(&path, text.as_bytes())?;
        } else if let Err(e) = std::fs::remove_file(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
    }
    Ok(())
}
