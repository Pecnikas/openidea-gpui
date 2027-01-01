//! Run › Android Build: Build APK and Build App Bundle for the selected variant of each application module, and Clean
//! Project. Gradle runs in the Run tool window; a finished build says which files it made.

use super::{app_modules, gradle_root};
use crate::exec::run::Exit;
use crate::shell::workspace::Workspace;
use crate::ui::prompt::Level;
use gpui_kit::{App, Context, Window, actions};
use ide_build::android::{AndroidModule, AndroidVariant};
use ide_host::ops;
use ide_run::RunConfig;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

actions!(android, [BuildApk, BuildAppBundle, CleanAndroidProject]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    Apk,
    Bundle,
    Clean,
}

impl Goal {
    fn title(self) -> &'static str {
        match self {
            Self::Apk => "Build APK",
            Self::Bundle => "Build App Bundle",
            Self::Clean => "Clean Project",
        }
    }
}

/// What one Gradle build is asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Work {
    tasks: Vec<String>,
    /// Where the Android Gradle plugin puts the files.
    outputs: Vec<PathBuf>,
}

fn capital(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn output_dir(module: &Path, variant: &AndroidVariant, goal: Goal) -> PathBuf {
    let outputs = module.join("build/outputs");
    if goal == Goal::Bundle {
        return outputs.join("bundle").join(&variant.name);
    }
    let flavors: String =
        variant.flavors.iter().enumerate().map(|(i, f)| if i == 0 { f.clone() } else { capital(f) }).collect();
    outputs.join("apk").join(flavors).join(&variant.build_type)
}

/// The work of each Gradle build under `root`, by its folder. A module no Gradle sync has reported builds `debug`.
fn plan(root: &Path, synced: &[AndroidModule], goal: Goal) -> BTreeMap<PathBuf, Work> {
    let mut works: BTreeMap<PathBuf, Work> = BTreeMap::new();
    let mut add = |dir: &Path, assemble: &str, variant: &AndroidVariant| {
        let work = works.entry(gradle_root(dir, root)).or_default();
        if goal == Goal::Clean {
            work.tasks = vec!["clean".into()];
            return;
        }
        work.tasks.push(match assemble.rsplit_once(":assemble") {
            Some((project, name)) if goal == Goal::Bundle => format!("{project}:bundle{name}"),
            _ => assemble.to_owned(),
        });
        work.outputs.push(output_dir(dir, variant, goal));
    };
    for module in synced.iter().filter(|m| goal == Goal::Clean || m.kind == "application") {
        let variant = module.variants.iter().find(|v| v.name == module.selected);
        if let (Some(assemble), Some(variant)) = (&module.assemble_task, variant) {
            add(Path::new(&module.dir), assemble, variant);
        }
    }
    let debug = AndroidVariant { name: "debug".into(), build_type: "debug".into(), flavors: Vec::new() };
    for module in app_modules(root).iter().filter(|m| !synced.iter().any(|s| Path::new(&s.dir) == m.dir)) {
        add(&module.dir, &format!("{}:assembleDebug", module.path.trim_end_matches(':')), &debug);
    }
    works
}

/// The files with `extension` right in `dirs`.
fn built(dirs: &[PathBuf], extension: &str) -> Vec<PathBuf> {
    let entries = dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path());
    let mut files: Vec<PathBuf> = entries.filter(|p| p.extension().is_some_and(|e| e == extension)).collect();
    files.sort();
    files
}

pub fn start(ws: &mut Workspace, goal: Goal, cx: &mut Context<Workspace>) {
    let task = ws.backend().call(cx, move |host, w| async move {
        let root = host.project_root(&w)?;
        let modules = ops::build::android_modules(&host, &w).await?;
        host.blocking(move || Ok(plan(&root, &modules, goal).into_iter().collect::<Vec<_>>())).await
    });
    cx.spawn(async move |this, cx| {
        let works = task.await.unwrap_or_default();
        this.update(cx, |ws, cx| {
            if works.is_empty() {
                let text = "The project has no Android application module with a build variant.";
                return ws.notify(Level::Warning, crate::app::locale::text(text).to_string(), cx);
            }
            next(ws, goal, works, cx);
        })
        .ok();
    })
    .detach();
}

/// Runs the first of `works`; the others follow while the builds succeed.
fn next(ws: &mut Workspace, goal: Goal, mut works: Vec<(PathBuf, Work)>, cx: &mut Context<Workspace>) {
    if works.is_empty() {
        return;
    }
    let (dir, work) = works.remove(0);
    let config = config(ws, goal, &dir, &work, cx);
    let weak = cx.weak_entity();
    let then = move |exit: Option<Exit>, cx: &mut App| {
        if !exit.is_some_and(|e| e.code == Some(0) && !e.stopped) {
            return;
        }
        weak.update(cx, |ws, cx| {
            match goal {
                Goal::Apk => tell(ws, "APK built", built(&work.outputs, "apk"), cx),
                Goal::Bundle => tell(ws, "App Bundle built", built(&work.outputs, "aab"), cx),
                Goal::Clean => {}
            }
            next(ws, goal, works, cx);
        })
        .ok();
    };
    ws.run_config_then(config, move |_, exit, cx| cx.defer(move |cx| then(exit, cx)), cx);
}

fn config(ws: &Workspace, goal: Goal, dir: &Path, work: &Work, cx: &App) -> RunConfig {
    let panel = ws.gradle().read(cx);
    let root = ws.project().map(|p| p.root.clone()).unwrap_or_default();
    let model = panel.models().iter().find(|m| root.join(&m.dir) == dir);
    let command = model.map(|m| m.command.clone()).filter(|c| !c.is_empty()).unwrap_or_else(|| "gradle".into());
    let mut args = work.tasks.clone();
    if panel.options().offline {
        args.push("--offline".into());
    }
    RunConfig {
        id: format!("android:build:{}:{}", dir.display(), work.tasks.join(" ")),
        name: crate::app::locale::text(goal.title()).to_string(),
        kind: "gradle".into(),
        command,
        args,
        cwd: Some(dir.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

fn tell(ws: &mut Workspace, what: &'static str, files: Vec<PathBuf>, cx: &mut Context<Workspace>) {
    let lines = files.iter().map(|f| format!("\n{}", f.display()));
    let text = format!("{}{}", crate::app::locale::text(what), lines.collect::<String>());
    let reveal = files.into_iter().next().filter(|_| !ws.backend().is_remote());
    let Some(file) = reveal else { return ws.notify(Level::Info, text, cx) };
    let show = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| cx.reveal_path(&ide_vfs::file_manager_path(&file)));
    ws.overlay().clone().update(cx, |o, cx| o.notify_with(Level::Info, text, vec![("Reveal in Finder", show)], cx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn module(path: &str, dir: PathBuf, kind: &str) -> AndroidModule {
        serde_json::from_value(serde_json::json!({
            "path": path, "dir": dir, "kind": kind, "selected": "freeDemoRelease",
            "variants": [{ "name": "freeDemoRelease", "buildType": "release", "flavors": ["free", "demo"] }],
            "assembleTask": format!("{path}:assembleFreeDemoRelease"),
        }))
        .unwrap()
    }

    #[test]
    fn each_build_makes_the_selected_variants_of_its_applications() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for (file, text) in [
            ("settings.gradle", ""),
            ("two/settings.gradle", ""),
            ("two/app/build.gradle", "apply plugin: 'com.android.application'"),
        ] {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), text).unwrap();
        }
        let synced = [module(":app", root.join("app"), "application"), module(":lib", root.join("lib"), "library")];
        let of =
            |goal| plan(root, &synced, goal).into_iter().map(|(dir, w)| (dir, w.tasks, w.outputs)).collect::<Vec<_>>();
        let (one, two) = (root.to_path_buf(), root.join("two"));
        let tasks = |name: &str| vec![name.to_owned()];
        assert_eq!(
            of(Goal::Apk),
            [
                (
                    one.clone(),
                    tasks(":app:assembleFreeDemoRelease"),
                    vec![root.join("app/build/outputs/apk/freeDemo/release")]
                ),
                (two.clone(), tasks(":app:assembleDebug"), vec![two.join("app/build/outputs/apk/debug")]),
            ]
        );
        let bundle = of(Goal::Bundle).remove(0);
        assert_eq!(bundle.1, tasks(":app:bundleFreeDemoRelease"));
        assert_eq!(bundle.2, [root.join("app/build/outputs/bundle/freeDemoRelease")]);
        assert_eq!(of(Goal::Clean), [(one, tasks("clean"), vec![]), (two, tasks("clean"), vec![])]);
    }
}
