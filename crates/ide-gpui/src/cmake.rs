//! CMake projects in the run list (web: `features/run/cmake.ts`): the configure configurations of the active
//! profile, their build directories, and the build configuration of a selected target.

use ide_run::RunConfig;

/// Param of a configure configuration whose build directory has no CMake File API reply yet.
pub use ide_run::CMAKE_NEEDS_CONFIGURE as NEEDS_CONFIGURE;

/// A configure (`-S …`, or `--preset` without a build) or a build (`--build …`) through `cmake`.
pub fn is_build(config: &RunConfig) -> bool {
    config.kind == "cmake" && matches!(config.args.first().map(String::as_str), Some("-S" | "--build"))
}

/// The CMake build behind `config` (web: `cmakeBuildId`): itself for a build, the build of the same project for its
/// configure, or the build its before launch steps run (a CMake Application, CTest, a saved configuration).
pub fn build_id(config: Option<&RunConfig>, configs: &[RunConfig]) -> Option<String> {
    let config = config?;
    if is_build(config) {
        if config.args.first().is_some_and(|a| a == "--build") {
            return Some(config.id.clone());
        }
        let id = config.id.strip_suffix(":configure").map(|p| format!("{p}:build"))?;
        return configs.iter().find(|c| c.id != config.id && c.id == id && is_build(c)).map(|c| c.id.clone());
    }
    config
        .extras
        .before_launch
        .iter()
        .filter(|t| t.kind == "run" || t.kind == "build")
        .filter_map(|t| configs.iter().find(|c| c.id == t.target))
        .find(|c| is_build(c))
        .map(|c| c.id.clone())
}

/// What identifies one automatic configure: a failed one runs again only once its command changes.
pub fn configure_key(root: &str, config: &RunConfig) -> String {
    serde_json::json!([root, config.id, config.command, config.args, config.env]).to_string()
}

/// The configure configurations of the active profile (one per CMake project of the window).
pub fn configure_configs(configs: &[RunConfig]) -> Vec<&RunConfig> {
    configs
        .iter()
        .filter(|c| c.kind == "cmake" && matches!(c.args.first().map(String::as_str), Some("-S" | "--preset")))
        .filter(|c| c.extras.params.get("buildDir").is_some_and(|d| !d.is_empty()))
        .collect()
}

/// The build directory of a configure configuration, absolute (`buildDir` may be relative to its `cwd`).
pub fn build_directory(config: &RunConfig, root: &str) -> String {
    let dir = config.extras.params.get("buildDir").map(String::as_str).unwrap_or_default().replace('\\', "/");
    let absolute = dir.starts_with('/') || (dir.len() > 2 && dir.as_bytes()[1] == b':' && dir.as_bytes()[2] == b'/');
    if absolute {
        return dir.trim_end_matches('/').to_owned();
    }
    let cwd = config.cwd.as_ref().map(|c| c.to_string_lossy().into_owned()).filter(|c| !c.is_empty());
    let base = cwd.as_deref().map_or_else(|| root.to_owned(), |c| crate::launch::join(root, c));
    let base = base.replace('\\', "/");
    format!("{}/{}", base.trim_end_matches('/'), dir.strip_prefix("./").unwrap_or(&dir))
        .trim_end_matches('/')
        .to_owned()
}

/// A configure after Reset Cache: a directory detected from its cache carries no build type in its arguments, so it
/// gets back the one the cache held (Debug when there was none, as on a first configure).
pub fn with_build_type(mut config: RunConfig, build_type: &str) -> RunConfig {
    let args = &config.args;
    let sets = args.iter().enumerate().any(|(i, a)| {
        a.starts_with("-DCMAKE_BUILD_TYPE")
            || (a == "-D" && args.get(i + 1).is_some_and(|n| n.starts_with("CMAKE_BUILD_TYPE")))
    });
    if args.first().is_some_and(|a| a == "-S") && !sets {
        let build_type = if build_type.is_empty() { "Debug" } else { build_type };
        config.args.push(format!("-DCMAKE_BUILD_TYPE={build_type}"));
    }
    config
}

/// Whether a change of `path` changes a CMake project: a `CMakeLists.txt`, a presets file, or a `.cmake` script
/// outside the build directories (`build_dirs`, absolute) and CMake's own `CMakeFiles`.
pub fn is_project_file(path: &std::path::Path, build_dirs: &[String]) -> bool {
    let p = path.to_string_lossy().replace('\\', "/");
    let name = p.rsplit('/').next().unwrap_or(&p);
    if matches!(name, "CMakeLists.txt" | "CMakePresets.json" | "CMakeUserPresets.json") {
        return !build_dirs.iter().any(|d| p.starts_with(&format!("{d}/")));
    }
    name.ends_with(".cmake")
        && !p.contains("/CMakeFiles/")
        && !p.contains("/.cmake/")
        && !build_dirs.iter().any(|d| p.starts_with(&format!("{d}/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmake(id: &str, args: &[&str], dir: Option<&str>) -> RunConfig {
        let mut c = RunConfig {
            id: id.into(),
            name: id.into(),
            kind: "cmake".into(),
            command: "cmake".into(),
            args: args.iter().map(|a| (*a).into()).collect(),
            cwd: None,
            env: Default::default(),
            detected: true,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        if let Some(dir) = dir {
            c.extras.params.insert("buildDir".into(), dir.into());
        }
        c
    }

    #[test]
    fn only_configures_with_a_build_directory_reload() {
        let configs = [
            cmake("configure", &["-S", ".", "-B", "build"], Some("build")),
            cmake("build", &["--build", "build"], None),
            cmake("preset", &["--preset", "dev"], Some("out/dev")),
            cmake("other", &["-S", "."], None),
        ];
        let ids: Vec<&str> = configure_configs(&configs).iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["configure", "preset"]);
        assert!(is_build(&configs[0]) && is_build(&configs[1]) && !is_build(&configs[2]));
    }

    #[test]
    fn build_directories_are_absolute() {
        let mut c = cmake("c", &["-S", "."], Some("./cmake-build-debug/"));
        assert_eq!(build_directory(&c, "/p/"), "/p/cmake-build-debug");
        c.cwd = Some(std::path::PathBuf::from("native").into());
        assert_eq!(build_directory(&c, "/p"), "/p/native/cmake-build-debug");
        c.extras.params.insert("buildDir".into(), "/tmp/b/".into());
        assert_eq!(build_directory(&c, "/p"), "/tmp/b");
    }

    #[test]
    fn a_reset_keeps_the_build_type_of_the_cache() {
        let c = cmake("c", &["-S", ".", "-B", "build"], Some("build"));
        assert_eq!(with_build_type(c.clone(), "Release").args.last().unwrap(), "-DCMAKE_BUILD_TYPE=Release");
        assert_eq!(with_build_type(c, "").args.last().unwrap(), "-DCMAKE_BUILD_TYPE=Debug");
        let typed = cmake("t", &["-S", ".", "-D", "CMAKE_BUILD_TYPE=MinSizeRel"], Some("b"));
        assert_eq!(with_build_type(typed.clone(), "Release").args, typed.args);
        let preset = cmake("p", &["--preset", "dev"], Some("b"));
        assert_eq!(with_build_type(preset.clone(), "Release").args, preset.args);
    }

    #[test]
    fn edits_of_the_project_reconfigure_and_build_outputs_do_not() {
        let dirs = ["/p/build".to_owned()];
        let yes = ["/p/CMakeLists.txt", "/p/lib/CMakeLists.txt", "/p/cmake/Deps.cmake", "/p/CMakePresets.json"];
        for path in yes {
            assert!(is_project_file(std::path::Path::new(path), &dirs), "{path}");
        }
        let no = [
            "/p/build/CMakeFiles/3.28.3/CMakeCXXCompiler.cmake",
            "/p/build/cmake_install.cmake",
            "/p/other/CMakeFiles/x.cmake",
            "/p/main.cpp",
            "/p/CMakeLists.txt.orig",
        ];
        for path in no {
            assert!(!is_project_file(std::path::Path::new(path), &dirs), "{path}");
        }
    }

    #[test]
    fn the_build_of_a_selection_is_its_target_build() {
        let configure = cmake("cmake:build:configure", &["-S", ".", "-B", "build"], Some("build"));
        let build = cmake("cmake:build:build", &["--build", "build"], None);
        let target = cmake("cmake:build:target:app:build", &["--build", "build", "--target", "app"], None);
        let mut app = cmake("cmake:build:target:app", &[], None);
        app.kind = "cmake-application".into();
        app.extras.before_launch.push(ide_run::BeforeLaunchTask {
            kind: "build".into(),
            target: target.id.clone(),
            ..Default::default()
        });
        let mut shell = app.clone();
        shell.kind = "shell".into();
        shell.extras.before_launch.clear();
        let configs = [configure.clone(), build.clone(), target.clone(), app.clone(), shell.clone()];
        assert_eq!(build_id(Some(&app), &configs).as_deref(), Some("cmake:build:target:app:build"));
        assert_eq!(build_id(Some(&target), &configs).as_deref(), Some("cmake:build:target:app:build"));
        assert_eq!(build_id(Some(&configure), &configs).as_deref(), Some("cmake:build:build"));
        assert_eq!(build_id(Some(&shell), &configs), None);
        assert_eq!(build_id(None, &configs), None);
    }

    #[test]
    fn a_changed_command_configures_again() {
        let a = cmake("c", &["-S", "."], Some("b"));
        let mut b = a.clone();
        b.args.push("-G".into());
        assert_ne!(configure_key("/p", &a), configure_key("/p", &b));
        assert_eq!(configure_key("/p", &a), configure_key("/p", &a.clone()));
    }
}
