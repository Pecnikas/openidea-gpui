//! Settings imported from a JetBrains IDE.

use ide_core::{IdeError, IdeResult};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A JetBrains IDE's settings folder or exported archive: every
/// entry name, and the text of the entries OpenIDEA maps (the frontend does the mapping).
#[derive(serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct JetBrainsSettings {
    pub entries: Vec<String>,
    /// Entry name → text, for the files OpenIDEA reads: `colors/*.icls`, `keymaps/*.xml`,
    /// `codestyles/*.xml`, `templates/*.xml`, `inspection/*.xml`, some of `options/`, and the plugin lists
    /// `installed.txt` and `disabled_plugins.txt` (plugin ids, one per line).
    pub files: BTreeMap<String, String>,
}

pub(super) const JETBRAINS_MARKER: &str = "IntelliJ IDEA Global Settings";

const JETBRAINS_OPTIONS: [&str; 15] = [
    "options/editor-font.xml",
    "options/terminal-font.xml",
    "options/colors.scheme.xml",
    "options/code.style.schemes.xml",
    "options/editor.xml",
    "options/ide.general.xml",
    // The active keymap is stored per operating system.
    "options/mac/keymap.xml",
    "options/windows/keymap.xml",
    "options/linux/keymap.xml",
    // JDKs, and the build tool settings for new projects.
    "options/jdk.table.xml",
    "options/project.default.xml",
    "options/gradle.default.xml",
    "options/gradle.settings.xml",
    // DataGrip (and every IDE with the Database tool): the data sources the
    // import maps onto OpenIDEA's own.
    "options/dataSources.xml",
    "options/dataSources.local.xml",
];

/// Options files whose paths use `$USER_HOME$`, replaced by this machine's home folder when read.
const JETBRAINS_HOME_PATHS: [&str; 4] = [
    "options/jdk.table.xml",
    "options/project.default.xml",
    "options/gradle.default.xml",
    "options/gradle.settings.xml",
];

/// Folders whose files are all read: (folder, extension).
const JETBRAINS_READ_DIRS: [(&str, &str); 5] = [
    ("colors/", ".icls"),
    ("keymaps/", ".xml"),
    ("codestyles/", ".xml"),
    ("templates/", ".xml"),
    ("inspection/", ".xml"),
];

pub(super) const JETBRAINS_MAX_TEXT: u64 = 4 << 20;

/// The settings of a JetBrains IDE: an exported `settings.zip`, or the IDE's own settings folder
/// (`options/`, `colors/`, … as an installed IDE keeps them).
pub fn read_jetbrains_settings(path: &Path) -> IdeResult<JetBrainsSettings> {
    let mut settings = if path.is_dir() { read_jetbrains_folder(path) } else { read_jetbrains_archive(path) }?;
    if let Some(home) = std::env::home_dir() {
        expand_user_home(&mut settings.files, &home.to_string_lossy());
    }
    Ok(settings)
}

pub(super) fn expand_user_home(files: &mut BTreeMap<String, String>, home: &str) {
    let home = home.trim_end_matches(['/', '\\']);
    for name in JETBRAINS_HOME_PATHS {
        if let Some(text) = files.get_mut(name) {
            *text = text.replace("$USER_HOME$", home);
        }
    }
}

/// Plugin ids, one per line: installed from the marketplace (an export writes it), and disabled.
const JETBRAINS_PLUGIN_LISTS: [&str; 2] = ["installed.txt", "disabled_plugins.txt"];

/// Plugin folders scanned for ids in a settings folder.
const JETBRAINS_MAX_PLUGINS: usize = 500;

fn is_mapped_jetbrains_file(name: &str) -> bool {
    JETBRAINS_OPTIONS.contains(&name)
        || JETBRAINS_PLUGIN_LISTS.contains(&name)
        || JETBRAINS_READ_DIRS
            .iter()
            .any(|(dir, ext)| name.strip_prefix(dir).is_some_and(|n| !n.contains('/') && n.ends_with(ext)))
}

/// Folders of the settings folder whose files are listed (their names say what the user customised).
const JETBRAINS_LISTED_DIRS: [&str; 9] = [
    "options",
    "options/mac",
    "options/windows",
    "options/linux",
    "colors",
    "keymaps",
    "codestyles",
    "templates",
    "inspection",
];

pub(super) fn read_jetbrains_folder(dir: &Path) -> IdeResult<JetBrainsSettings> {
    use std::io::Read;
    let real_dir = |path: &Path| path.symlink_metadata().is_ok_and(|m| m.is_dir());
    // The folder itself can be a link: IDE settings moved to another drive.
    if !dir.is_dir() || !real_dir(&dir.join("options")) {
        return Err(IdeError::invalid("not a JetBrains settings folder"));
    }
    let mut entries = Vec::new();
    let mut files = BTreeMap::new();
    for sub in JETBRAINS_LISTED_DIRS {
        if !real_dir(&dir.join(sub)) {
            continue;
        }
        let mut names: Vec<String> = std::fs::read_dir(dir.join(sub))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for file in names {
            let name = format!("{sub}/{file}");
            if is_mapped_jetbrains_file(&name) {
                let mut text = String::new();
                std::fs::File::open(dir.join(sub).join(&file))?
                    .take(JETBRAINS_MAX_TEXT)
                    .read_to_string(&mut text)
                    .map_err(|e| IdeError::invalid(format!("{name}: {e}")))?;
                files.insert(name.clone(), text);
            }
            entries.push(name);
        }
    }
    let disabled = dir.join("disabled_plugins.txt");
    if disabled.symlink_metadata().is_ok_and(|m| m.is_file()) {
        let mut text = String::new();
        std::fs::File::open(&disabled)?.take(JETBRAINS_MAX_TEXT).read_to_string(&mut text).ok();
        files.insert("disabled_plugins.txt".into(), text);
        entries.push("disabled_plugins.txt".into());
    }
    // An exported archive lists the plugins in `installed.txt`; here they sit in a folder.
    let plugins = jetbrains_plugins_dir(dir, cfg!(not(any(target_os = "macos", windows))), |key| std::env::var_os(key));
    if real_dir(&plugins) {
        let ids = installed_plugin_ids(&plugins);
        if !ids.is_empty() {
            files.insert("installed.txt".into(), ids.join("\n"));
            entries.push("installed.txt".into());
        }
    }
    Ok(JetBrainsSettings { entries, files })
}

/// Where the IDE of settings folder `config` keeps its plugins: its `plugins/`, except under the XDG
/// layout (Linux), where `$XDG_CONFIG_HOME/<vendor>/<IDE>` keeps them in `$XDG_DATA_HOME/<vendor>/<IDE>`.
pub(super) fn jetbrains_plugins_dir(
    config: &Path,
    xdg: bool,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> PathBuf {
    let own = config.join("plugins");
    if !xdg || own.is_dir() {
        return own;
    }
    let var = |key: &str| env(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = var("HOME");
    let config_root = var("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config")));
    let data_root = var("XDG_DATA_HOME").or_else(|| home.as_ref().map(|h| h.join(".local").join("share")));
    let (Some(vendor), Some(name), Some(config_root), Some(data_root)) =
        (config.parent(), config.file_name(), config_root, data_root)
    else {
        return own;
    };
    match vendor.file_name() {
        Some(vendor_name) if vendor.parent() == Some(config_root.as_path()) => data_root.join(vendor_name).join(name),
        _ => own,
    }
}

/// Ids of the plugins in a plugins folder: each is a jar there, or a folder whose `lib/*.jar`
/// holds `META-INF/plugin.xml`. Links are not followed.
fn installed_plugin_ids(plugins: &Path) -> Vec<String> {
    let files = |dir: &Path| -> Vec<std::path::PathBuf> {
        let mut jars: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jar"))
            .collect();
        jars.sort();
        jars
    };
    let mut ids: Vec<String> = std::fs::read_dir(plugins)
        .into_iter()
        .flatten()
        .flatten()
        .take(JETBRAINS_MAX_PLUGINS)
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            let lib = entry.path().join("lib");
            let jars = if kind.is_dir() && lib.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                files(&lib)
            } else if kind.is_file() && entry.path().extension().is_some_and(|x| x == "jar") {
                vec![entry.path()]
            } else {
                return None;
            };
            jars.iter().find_map(|jar| plugin_id(jar))
        })
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// `<id>` of the jar's `META-INF/plugin.xml` (`<name>` when it has none, as IDEA does).
fn plugin_id(jar: &Path) -> Option<String> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::fs::File::open(jar).ok()?).ok()?;
    let mut text = String::new();
    archive.by_name("META-INF/plugin.xml").ok()?.take(JETBRAINS_MAX_TEXT).read_to_string(&mut text).ok()?;
    while let Some(start) = text.find("<!--") {
        let end = text[start..].find("-->").map_or(text.len(), |e| start + e + 3);
        text.replace_range(start..end, "");
    }
    let tag = |name: &str| {
        let start = text.find(&format!("<{name}>"))? + name.len() + 2;
        let end = text[start..].find(&format!("</{name}>"))? + start;
        Some(text[start..end].trim().to_owned()).filter(|s| !s.is_empty() && !s.contains('\n'))
    };
    tag("id").or_else(|| tag("name"))
}

fn read_jetbrains_archive(path: &Path) -> IdeResult<JetBrainsSettings> {
    use std::io::Read;
    let not_jetbrains = || IdeError::invalid("not a JetBrains settings archive");
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path)?).map_err(|_| not_jetbrains())?;
    let mut entries = Vec::with_capacity(archive.len());
    let mut files = BTreeMap::new();
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|_| not_jetbrains())?;
        let name = entry.name().map_err(|_| not_jetbrains())?.into_owned();
        if is_mapped_jetbrains_file(&name) {
            let mut text = String::new();
            entry
                .take(JETBRAINS_MAX_TEXT)
                .read_to_string(&mut text)
                .map_err(|e| IdeError::invalid(format!("{name}: {e}")))?;
            files.insert(name.clone(), text);
        }
        entries.push(name);
    }
    if !entries.iter().any(|e| e == JETBRAINS_MARKER) {
        return Err(not_jetbrains());
    }
    Ok(JetBrainsSettings { entries, files })
}
