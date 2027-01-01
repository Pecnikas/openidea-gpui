//! CMake, Make and Meson steps.

use crate::compile::output::parse::Format;
use crate::compile::{BuildKind, BuildStep};
use ide_core::build_jobs::append_default_jobs;
use ide_core::settings::{CMakeProfile, split_build_args};
use std::path::Path;

/// CLion's Build Project for a CMake project: configures the build directory when it has no
/// `CMakeCache.txt` or no File API reply yet, then `cmake --build` (`--clean-first` to rebuild), one job per
/// logical CPU unless the profile's build arguments choose a count. The directory and
/// options come from the CMake profile; without one, a configured directory of the project
/// (the first by name), else `build`, as the generated run configurations use.
pub(super) fn cmake_steps(dir: &Path, kind: BuildKind, profile: Option<&CMakeProfile>) -> Vec<BuildStep> {
    let build_dir = match profile {
        Some(p) if !p.build_dir.trim().is_empty() => p.build_dir.trim().to_owned(),
        Some(p) if p.build_type.is_empty() => "cmake-build-default".into(),
        Some(p) => format!("cmake-build-{}", p.build_type.to_lowercase()),
        None => {
            let mut configured: Vec<String> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().join("CMakeCache.txt").is_file())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            configured.sort();
            configured.into_iter().next().unwrap_or_else(|| "build".into())
        }
    };
    let build_type = profile.map_or("Debug", |p| p.build_type.as_str());
    let env = profile.map(|p| p.env.clone()).unwrap_or_default();
    // CLion's build options accept cache variables, which only a configure takes.
    let (build_defines, build_options) = profile.map(|p| split_build_args(&p.build_args)).unwrap_or_default();
    let mut steps = Vec::new();
    let preset = profile.and_then(|p| p.preset.as_ref());
    // The profile's toolchain may bring its own cmake.
    let cmake = profile.and_then(|p| p.cmake_program.as_ref()).map_or("cmake".into(), |c| c.to_string_lossy());
    let cmake = cmake.as_ref();
    let build_path = dir.join(&build_dir);
    let cache = std::fs::read_to_string(build_path.join("CMakeCache.txt")).unwrap_or_default();
    let fresh = !build_path.join("CMakeCache.txt").is_file();
    // Configured without the File API queries (by another tool, or before they were written):
    // configure again so the targets, and their run configurations, become known. A cache that
    // does not hold the profile's cache variables keeps the values it wrote, so configure for
    // those too: skipping it would build with the old ones and say nothing.
    if fresh
        || !ide_core::settings::cache_holds(&cache, &build_defines)
        || !build_path.join(ide_core::cmake_file_api::REPLY).is_dir()
    {
        // Best effort: without the queries the build still runs. Ninja targets can already be
        // listed; the reply is what fills sources, cache variables and the other generators.
        let _ = ide_core::cmake_file_api::write_queries(&build_path);
        let mut configure = match preset {
            // The preset sets the generator and cache variables.
            Some(preset) => BuildStep::new(cmake, &["--preset", &preset.configure], dir, Format::Gcc),
            None => {
                let mut configure = BuildStep::new(cmake, &["-S", ".", "-B", &build_dir], dir, Format::Gcc);
                // A configured directory keeps its generator (CMake refuses another one) and,
                // without a profile, its build type.
                if let Some(p) = profile.filter(|p| fresh && !p.generator.trim().is_empty()) {
                    configure.args.extend(["-G".into(), p.generator.clone()]);
                }
                if fresh || profile.is_some() {
                    configure.args.push(format!("-DCMAKE_BUILD_TYPE={build_type}"));
                }
                configure
            }
        };
        configure.args.push("-DCMAKE_EXPORT_COMPILE_COMMANDS=ON".into());
        configure.args.extend(profile.map(|p| p.cmake_args.clone()).unwrap_or_default());
        configure.args.extend(build_defines);
        configure.env = env.clone();
        steps.push(configure);
    }
    let mut build = match preset.and_then(|p| p.build.as_deref()) {
        Some(build) => BuildStep::new(cmake, &["--build", "--preset", build], dir, Format::Gcc),
        None => {
            let mut build = BuildStep::new(cmake, &["--build", &build_dir], dir, Format::Gcc);
            // CLion's "Default" build type: no configuration at all.
            if !build_type.is_empty() {
                build.args.extend(["--config".into(), build_type.into()]);
            }
            build
        }
    };
    if kind == BuildKind::Rebuild {
        build.args.push("--clean-first".into());
    }
    build.args.extend(build_options);
    append_default_jobs(&mut build.args);
    build.env = env;
    steps.push(build);
    steps
}

/// The names GNU make looks for, in its order.
pub const MAKEFILES: &[&str] = &["GNUmakefile", "makefile", "Makefile"];

/// CLion's Build Project for a Makefile project: `make` builds the default target, `make -B`
/// rebuilds everything. `-w` prints the directories of recursive makes, so their messages
/// resolve against the right folder.
pub(super) fn make_steps(dir: &Path, kind: BuildKind) -> Vec<BuildStep> {
    let mut make = BuildStep::new("make", &["-w"], dir, Format::Gcc);
    if kind == BuildKind::Rebuild {
        make.args.push("-B".into());
    }
    append_default_jobs(&mut make.args);
    vec![make]
}

/// The build directory of a Meson project, as CLion's Meson support sets it up.
pub const MESON_BUILD_DIR: &str = "build";

/// Whether `meson setup` has described the build directory of the Meson project in `dir`.
pub fn meson_configured(dir: &Path) -> bool {
    dir.join(MESON_BUILD_DIR).join("meson-info").join("intro-targets.json").is_file()
}

/// A Meson project: `meson setup build` the first time, then `meson compile -C build`
/// (`--clean` first to rebuild). Ninja prints the build directory it enters, and the
/// compilers' paths are relative to it.
pub(super) fn meson_steps(dir: &Path, kind: BuildKind) -> Vec<BuildStep> {
    let mut steps = Vec::new();
    if !meson_configured(dir) {
        steps.push(BuildStep::new("meson", &["setup", MESON_BUILD_DIR], dir, Format::Gcc));
    }
    if kind == BuildKind::Rebuild {
        steps.push(BuildStep::new("meson", &["compile", "-C", MESON_BUILD_DIR, "--clean"], dir, Format::Gcc));
    }
    steps.push(BuildStep::new("meson", &["compile", "-C", MESON_BUILD_DIR], dir, Format::Gcc));
    steps
}
