//! The app's settings and data folders, for every program that reads or writes them.

pub use ide_core::platform::APP_DATA_DIR_ENV as DATA_ENV;
use std::path::PathBuf;

/// The app's id, which names its settings and data folders.
pub const APP_ID: &str = "io.github.pecnikas.openidea-gpui";

/// Moves the settings folder.
pub const CONFIG_ENV: &str = "OPENIDEA_GPUI_CONFIG_DIR";

/// The folder of the settings: `$OPENIDEA_GPUI_CONFIG_DIR` when that is an absolute path, else the app's in the
/// system's configuration folder.
pub fn config_dir() -> PathBuf {
    folder(CONFIG_ENV, env_path, dirs::config_dir())
}

/// The folder of the app's data (plugins, tools, Local History, caches): `$OPENIDEA_GPUI_DATA_DIR` when that is an
/// absolute path, else the app's in the system's data folder.
pub fn data_dir() -> PathBuf {
    folder(DATA_ENV, env_path, dirs::data_dir())
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

/// The working directory depends on how the app was launched, so a relative path counts as not set.
fn folder(env: &str, var: impl Fn(&str) -> Option<PathBuf>, system: Option<PathBuf>) -> PathBuf {
    var(env).filter(|p| p.is_absolute()).unwrap_or_else(|| system.unwrap_or_else(std::env::temp_dir).join(APP_ID))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_absolute_path_in_the_app_s_variable_moves_the_folder() {
        let (os, moved) = (std::env::temp_dir().join("os"), std::env::temp_dir().join("moved"));
        let dir = |name: &str, value: PathBuf| {
            folder(DATA_ENV, |asked| (asked == name).then(|| value.clone()), Some(os.clone()))
        };
        assert_eq!(dir(DATA_ENV, moved.clone()), moved);
        assert_eq!(dir(DATA_ENV, "relative".into()), os.join(APP_ID));
        assert_eq!(dir(DATA_ENV, PathBuf::new()), os.join(APP_ID));
        assert_eq!(dir("OPENIDEA_DATA_DIR", moved), os.join(APP_ID));
    }
}
