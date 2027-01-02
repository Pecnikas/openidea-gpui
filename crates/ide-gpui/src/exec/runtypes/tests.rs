use super::dotnet::dotnet_params;
#[cfg(unix)]
use super::native::RUN_DIR;
use super::native::{
    cc_line, cc_step_for, cc_words, cmd_word, compile_line, crate_name, kotlin_jar, kotlin_line, rustc_compiles_for,
    rustc_step_for, rustc_words, sh_arg,
};
use super::*;
use core::prelude::v1::test;

#[test]
fn a_gpui_hot_reload_line_is_made_and_read_back() {
    let q = params(&[
        ("package", "app".into()),
        ("bin", "app".into()),
        ("features", "gpui/hot-reload, demo".into()),
        ("arguments", "--verbose".into()),
        ("programArgs", "--light a.txt".into()),
    ]);
    let made = GPUI.apply(config("gpui", "dx", &[]), q);
    let line = made.args.join(" ");
    assert!(line.starts_with("serve --hot-patch "), "{line}");
    assert!(
        line.ends_with("-p app --bin app --features gpui/hot-reload,demo --verbose --args --light a.txt"),
        "{line}"
    );
    assert_eq!(made.env.get("DX_TELEMETRY_ENABLED").map(String::as_str), Some("false"));
    let back = GPUI.form_params(&RunConfig { extras: Default::default(), ..made.clone() }).unwrap();
    assert_eq!(GPUI.apply(made.clone(), back).args, made.args);

    let dir = tempfile::tempdir().unwrap();
    let why = gpui_unavailable(&made, dir.path(), || false).unwrap();
    assert!(why.contains("cargo install dioxus-cli --version 0."), "{why}");
    assert_eq!(gpui_unavailable(&made, dir.path(), || true), None);
    assert_eq!(gpui_notice(&made, dir.path()), None);
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), "").unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"app\"\n").unwrap();
    assert!(gpui_notice(&made, dir.path()).is_some());
}

fn config(kind: &str, command: &str, args: &[&str]) -> RunConfig {
    RunConfig {
        id: "x".into(),
        name: "x".into(),
        kind: kind.into(),
        command: command.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

#[test]
fn a_dotnet_project_runs_watched_and_with_its_profile_applied() {
    let ty = type_for("dotnet").unwrap();
    let mut c = config("dotnet", "dotnet", &["run", "--project", "App/App.csproj", "--no-launch-profile"]);
    let mut q = ty.form_params(&c).expect("the form shows it");
    assert_eq!(q["project"], "App/App.csproj");
    q.insert("watch".into(), "true".into());
    q.insert("launchProfile".into(), "https".into());
    c = ty.apply(c, q);
    let shown = ["watch", "--non-interactive", "run", "--project", "App/App.csproj", "--launch-profile", "https"];
    assert_eq!(c.args, shown);
    assert_eq!(dotnet_params(&c).unwrap()["watch"], "true");
    assert_eq!(c.debug_adapter.as_deref(), Some("netcoredbg"));
    // As `run_dotnet_resolve` answers.
    c.extras.params.insert("profileArgs".into(), "--port 1".into());
    let started = dotnet_resolved(c);
    let args = ["watch", "--non-interactive", "run", "--project", "App/App.csproj", "--no-launch-profile"];
    assert_eq!(started.args, [&args[..], &["--", "--port", "1"]].concat());
    assert!(started.extras.emulate_terminal, "Stop ends the watcher");
    // Not a command line the form can show.
    assert!(ty.form_params(&config("dotnet", "dotnet", &["run", "--verbosity", "q"])).is_none());
}

#[test]
fn xcode_app_forms_preserve_launch_arguments_for_the_host() {
    let mut p = XCODE.new_params();
    p.insert("container".into(), "App.xcworkspace".into());
    p.insert("scheme".into(), "App".into());
    p.insert("configuration".into(), "Debug".into());
    p.insert("arguments".into(), "--name 'A B'".into());
    p.insert("simulator".into(), "U1".into());
    let c = XCODE.apply(config("xcode", "", &[]), p.clone());
    assert_eq!(c.command, "xcodebuild");
    assert_eq!(c.args, ["-workspace", "App.xcworkspace", "-scheme", "App", "-configuration", "Debug"]);
    assert_eq!(c.debug_adapter.as_deref(), Some("lldb-dap"));
    assert_eq!(XCODE.form_params(&c), Some(p));
    assert_eq!(ide_run::xcode::build_args(&c.extras.params, Some("id=U1")).unwrap()[6..], ["-destination", "id=U1"]);
}

#[test]
fn junit_runs_a_package_class_method_or_patterns_through_the_build() {
    let line = |pairs: &[(&str, &str)]| {
        let mut q = JUNIT.new_params();
        q.extend(pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        let l = (JUNIT.line)(&q);
        (l.command, l.args.join(" "))
    };
    assert_eq!(line(&[("className", "shop.CartSpec")]), ("./gradlew".into(), "test --tests shop.CartSpec".into()));
    assert_eq!(
        line(&[("testKind", "method"), ("className", "a.B"), ("methodName", "m"), ("module", "app")]),
        ("./gradlew".into(), ":app:test --tests a.B.m".into())
    );
    assert_eq!(line(&[("testKind", "package"), ("packageName", "a"), ("wrapper", "")]).1, "test --tests a.*");
    assert_eq!(line(&[("testKind", "pattern"), ("pattern", "*IT, a.**.B")]).1, "test --tests *IT --tests a.**.B");
    assert_eq!(line(&[("testKind", "all"), ("className", "x")]).1, "test");
    assert_eq!(
        line(&[("runner", "maven"), ("testKind", "method"), ("className", "a.B"), ("methodName", "m")]),
        ("./mvnw".into(), "test -Dtest=a.B#m".into())
    );
    let q = JUNIT.new_params();
    assert_eq!(JUNIT.missing(&q).iter().map(|f| f.key).collect::<Vec<_>>(), ["className"]);
    assert!(JUNIT.apply(config("junit", "", &[]), q).is_test);
}

#[test]
fn the_cpp_forms_read_a_detected_configuration_and_write_its_command_line_back() {
    // CMake Application: the detection's params and before launch build stay.
    let mut app = config("cmake-application", "/p/build/app", &["--fast", "a b"]);
    app.extras.params.insert("cmakeSources".into(), "/p/main.cpp".into());
    app.extras.before_launch.push(ide_run::BeforeLaunchTask {
        kind: "build".into(),
        target: "cmake:target:app:build".into(),
        project_dir: None,
    });
    let q = CMAKE_APPLICATION.form_params(&app).unwrap();
    assert_eq!(
        (p(&q, "executable"), p(&q, "programArgs"), p(&q, "cmakeSources")),
        ("/p/build/app", "--fast \"a b\"", "/p/main.cpp")
    );
    let same = CMAKE_APPLICATION.apply(app.clone(), q.clone());
    assert_eq!((&same.command, &same.args), (&app.command, &app.args));
    assert_eq!(same.extras.before_launch, app.extras.before_launch);
    assert_eq!(same.extras.params.get("cmakeSources"), app.extras.params.get("cmakeSources"));
    let mut edited = q;
    edited.insert("programArgs".into(), "--slow".into());
    let edited = CMAKE_APPLICATION.apply(app.clone(), edited);
    assert_eq!((edited.args.clone(), edited.extras.before_launch.len()), (vec!["--slow".to_owned()], 1));

    // Make: target, directory and arguments.
    let mut make = config("make", "make", &["-j4", "test"]);
    make.cwd = Some(std::path::PathBuf::from("/p/sub").into());
    let q = MAKE.form_params(&make).unwrap();
    assert_eq!((p(&q, "target"), p(&q, "makefileDir"), p(&q, "arguments")), ("test", "/p/sub", "-j4"));
    let again = MAKE.apply(make.clone(), q);
    assert_eq!((&again.command, &again.args, &again.cwd), (&make.command, &make.args, &make.cwd));

    // Just: recipe, its arguments and directory.
    let just = config("just", "just", &["build", "release", "a b"]);
    let q = JUST.form_params(&just).unwrap();
    assert_eq!((p(&q, "recipe"), p(&q, "arguments")), ("build", "release \"a b\""));
    assert_eq!(JUST.apply(just.clone(), q).args, just.args);
    assert!(JUST.form_params(&config("just", "just", &["--justfile", "a.just", "build"])).is_none());

    // C/C++ Single File: the binary runs, a before launch step compiles it, and follows the flags.
    let file = "/p/hello.c";
    let q: Params = [("file", file), ("compiler", "gcc"), ("flags", "-O1")]
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect();
    let cc = CC.apply(config("cc", "", &[]), q.clone());
    assert_eq!(cc.command, cc_output(file));
    assert!(cc.command.ends_with(&format!("hello-{}", cc.command.rsplit('-').next().unwrap())));
    let step = &cc.extras.before_launch[0];
    assert_eq!(step.kind, "command");
    let mkdir = if cfg!(windows) { "(if not exist " } else { "mkdir -p " };
    assert!(
        step.target.starts_with(mkdir) && step.target.ends_with(&format!("gcc -g -O1 -o {} /p/hello.c", cc.command)),
        "{}",
        step.target
    );
    assert_eq!(CC.form_params(&cc).unwrap(), q);
    let mut faster = q;
    faster.insert("flags".into(), "-O2".into());
    let mut saved = cc.clone();
    saved.extras.before_launch[0].target = cc_line(&saved.extras.params, false);
    let cc = CC.apply(cc, faster.clone());
    assert_eq!(cc.extras.before_launch.len(), 1, "the compile step was replaced");
    assert!(cc.extras.before_launch[0].target.contains("-O2"));
    assert_eq!(CC.apply(saved, faster).extras.before_launch, cc.extras.before_launch, "a step saved as sh's");
}

#[test]
fn a_kotlin_file_compiles_a_kt_and_runs_a_kts_with_its_arguments() {
    let q = |file: &str, args: &str| -> Params {
        [("file", file), ("mainClass", "app.HelloKt"), ("compiler", "kc"), ("programArgs", args)]
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    };
    let kt = KOTLIN_FILE.apply(config("kotlin-file", "", &[]), q("/p q/Hello.kt", "a 'b c'"));
    let jar = kotlin_jar("/p q/Hello.kt");
    assert_eq!(
        (kt.command.as_str(), kt.args.clone()),
        ("java", vec!["-cp".into(), jar.clone(), "app.HelloKt".into(), "a".into(), "b c".into()])
    );
    assert!(jar.ends_with(".jar") && jar.contains("Hello-"));
    let step = &kt.extras.before_launch[0].target;
    assert!(step.ends_with(&format!("kc '/p q/Hello.kt' -include-runtime -d {jar}")) || cfg!(windows), "{step}");

    let kts = KOTLIN_FILE.apply(kt, q("/p q/run.kts", "a 'b c'"));
    assert_eq!(
        (kts.command.as_str(), kts.args.as_slice()),
        ("kc", &["-script", "/p q/run.kts", "--", "a", "b c"].map(String::from)[..])
    );
    assert!(kts.extras.before_launch.is_empty(), "the compile step of the .kt file is gone");
    let bare = KOTLIN_FILE.apply(kts, q("/p/run.kts", ""));
    assert_eq!(bare.args, ["-script", "/p/run.kts"]);
}

#[test]
fn a_missing_kotlin_compiler_is_reported_with_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = config("kotlin-file", "", &[]);
    c.env.insert("PATH".into(), dir.path().to_string_lossy().into_owned());
    c.extras.params = [("file".to_owned(), "/p/a.kts".to_owned())].into();
    let why = kotlin_unavailable(&c, dir.path()).unwrap();
    assert!(
        why.contains("'kotlinc' was not found") && why.contains("Kotlin compiler in the run configuration"),
        "{why}"
    );
    let tool = dir.path().join(if cfg!(windows) { "kotlinc.exe" } else { "kotlinc" });
    std::fs::write(&tool, "").unwrap();
    assert_eq!(kotlin_unavailable(&c, dir.path()), None);
    std::fs::remove_file(&tool).unwrap();
    c.extras.params.insert("compiler".into(), tool.to_string_lossy().into_owned());
    assert!(kotlin_unavailable(&c, dir.path()).is_some());
    std::fs::write(&tool, "").unwrap();
    assert_eq!(kotlin_unavailable(&c, dir.path()), None);
}

#[test]
fn kotlin_files_that_cannot_run_say_why() {
    let mut c = config("kotlin-file", "", &[]);
    c.extras.params = [("file".to_owned(), "/p/build.gradle.kts".to_owned())].into();
    let why = kotlin_unavailable(&c, "/p".as_ref()).unwrap();
    assert!(why.contains("Gradle build script"), "{why}");
    c.extras.params = [("file".to_owned(), "/p/a.kts".to_owned())].into();
    c.args = vec!["-script".into(), "/p/settings.gradle.kts".into()];
    assert!(kotlin_unavailable(&c, "/p".as_ref()).is_some());
    c.args.clear();

    c.extras.target = Some("ssh".into());
    assert_eq!(kotlin_unavailable(&c, "/p".as_ref()), None, "a script runs on another target");
    c.extras.params.insert("file".into(), "/p/a.kt".into());
    assert!(kotlin_unavailable(&c, "/p".as_ref()).unwrap().contains("another run target"));
    c.extras.target = Some(String::new());
    c.env.insert("PATH".into(), String::new());
    assert!(kotlin_unavailable(&c, "/p".as_ref()).unwrap().contains("'kotlinc' was not found"), "Some(\"\") is local");
    assert!(KOTLIN_FILE.fields.iter().any(|f| f.key == "mainClass" && f.required));
}

#[test]
fn compile_steps_quote_what_the_shell_and_cmd_read_as_their_own() {
    for file in ["/p/R&D/Hello.kt", "/p/Foo(1)/a;b.kt", "/p/it's #1/a b.kt"] {
        let q: Params = [("file", file), ("mainClass", "A"), ("compiler", "kc")]
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        let line = kotlin_line(&q, false).unwrap();
        assert!(line.contains(&format!(" kc {} -include-runtime", sh_quote(file))), "{line}");
        let win = kotlin_line(&q, true).unwrap();
        assert!(win.contains("^\"") && !win.contains(&format!(" {file} ")), "{win}");
    }
    assert_eq!(sh_arg("-O2", true), "-O2");
    assert_eq!(sh_arg("~/bin/kotlinc", true), "~/bin/kotlinc");
    assert!(cmd_word("R&D", true).starts_with("^\""));
}

#[test]
fn c_compiler_and_flags_keep_their_shell_expansion() {
    let q: Params = [("file", "/p/R&D/a.c"), ("compiler", "~/bin/gcc"), ("flags", "-I ~/include src/*.c")]
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect();
    let line = cc_line(&q, false);
    assert!(line.contains(" && ~/bin/gcc -g -I ~/include src/*.c -o "), "{line}");
    assert!(line.ends_with(" '/p/R&D/a.c'"), "{line}");
}

#[test]
fn an_older_compile_step_is_replaced_and_a_users_own_step_stays() {
    for file in ["/p q/hello.c", r"C:\my src\hello.c"] {
        let q: Params = [("file", file), ("compiler", "gcc")].iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        let old = compile_line(&cc_words(&q), false, true);
        assert!(old.starts_with("mkdir -p "));
        assert_eq!(cc_step_for(&q, &old, true), cc_line(&q, true), "{old}");
        let mut cc = CC.apply(config("cc", "", &[]), q.clone());
        let own =
            ide_run::BeforeLaunchTask { kind: "command".into(), target: format!("echo {old}"), project_dir: None };
        cc.extras.before_launch = vec![
            own.clone(),
            ide_run::BeforeLaunchTask { kind: "command".into(), target: old.clone(), project_dir: None },
        ];
        let cc = CC.apply(cc, q);
        assert_eq!(cc.extras.before_launch.len(), 2, "{:?}", cc.extras.before_launch);
        assert_eq!(cc.extras.before_launch[1].target, own.target);
        assert_ne!(cc.extras.before_launch[0].target, old);
    }
}

#[test]
fn the_cc_compile_step_is_a_cmd_line_on_windows() {
    let file = r"C:\my src\hello.c";
    let q: Params = [("file", file), ("compiler", "gcc"), ("flags", "-O1")]
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect();
    let line = cc_line(&q, true);
    assert!(line.starts_with("(if not exist ") && !line.contains("mkdir -p"), "{line}");
    assert!(line.contains(") && gcc -g -O1 -o ") && line.ends_with(&format!(" ^\"{file}^\"")), "{line}");
    // A configuration saved with the sh line runs the cmd one, on Windows only; another command stays as it is.
    assert_eq!(cc_step_for(&q, &cc_line(&q, false), true), line);
    assert_eq!(cc_step_for(&q, &cc_line(&q, false), false), cc_line(&q, false));
    assert_eq!(cc_step_for(&q, "make hello", true), "make hello");
}

fn rustc_test_line(q: &Params, windows: bool) -> String {
    compile_line(&rustc_words(q, None, None), windows, false)
}

#[test]
fn a_path_is_quoted_the_same_in_the_rust_c_and_kotlin_steps() {
    let file = "/p/R&D/a b/x.c";
    let rs: Params = [("file", "/p/R&D/a b/x.rs")].iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
    let c: Params = [("file", file)].iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
    let kt: Params = [("file", "/p/R&D/a b/x.kt")].iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
    for (id, q, quoted) in
        [("rustc", &rs, "'/p/R&D/a b/x.rs'"), ("cc", &c, "'/p/R&D/a b/x.c'"), ("kotlin-file", &kt, "'/p/R&D/a b/x.kt'")]
    {
        let line = build_step(id, q, false).unwrap();
        assert!(line.contains(quoted), "{id}: {line}");
        assert!(step_lines(id, q).contains(&line), "{id}");
    }
}

fn rustc_params(file: &str, test: bool) -> Params {
    [("file", file), ("flags", "--edition 2024"), ("test", if test { "true" } else { "" })]
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect()
}

#[test]
fn a_rust_single_file_runs_its_binary_after_a_compile_step() {
    let file = "/p/my dir/hello.rs";
    let q = rustc_params(file, false);
    let rc = RUSTC.apply(config("rustc", "", &[]), q.clone());
    let output = rustc_output(file, false);
    assert_eq!((rc.command.as_str(), rc.is_test), (output.as_str(), false), "the preview path");
    assert_ne!(output, rustc_output(file, true));
    assert_ne!(output, rustc_output("/p/other.rs", false));
    let step = &rc.extras.before_launch[0];
    assert_eq!(step.kind, "command");
    let (out, src) = (sh_arg(&output, true), sh_arg(file, true));
    let sh = rustc_test_line(&q, false);
    assert!(sh.starts_with("mkdir -p "), "{sh}");
    assert!(sh.ends_with(&format!(" && rustc -g --crate-name hello --edition 2024 -o {out} {src}")), "{sh}");
    assert_eq!(RUSTC.form_params(&rc).unwrap(), q);

    let test = RUSTC.apply(config("rustc", "", &[]), rustc_params(file, true));
    assert!(test.is_test && test.command == rustc_output(file, true));
    assert!(test.extras.before_launch[0].target.contains(" -g --test --crate-name hello --edition 2024 -o "));

    let mut changed = q;
    changed.insert("flags".into(), "-O --crate-name mine".into());
    changed.insert("programArgs".into(), "a 'b c'".into());
    let again = RUSTC.apply(rc, changed);
    assert_eq!(again.extras.before_launch.len(), 1, "the compile step was replaced");
    assert!(again.extras.before_launch[0].target.contains(" -g -O --crate-name mine -o "));
    assert_eq!(again.args, ["a", "b c"]);
}

#[test]
fn the_crate_name_of_a_source_file_is_always_valid() {
    for (file, name) in [
        ("/p/hello.rs", "hello"),
        ("/p/my file.rs", "my_file"),
        ("/p/a.b.rs", "a_b"),
        ("/p/2fast.rs", "_2fast"),
        ("/p/my-tool.rs", "my_tool"),
    ] {
        assert_eq!(crate_name(file), name);
    }
    let q = rustc_params("/p/my file.rs", false);
    assert!(rustc_test_line(&q, false).contains(" --crate-name my_file "));
}

#[test]
fn the_rust_compile_step_is_a_cmd_line_on_windows_and_uses_the_project_rustc() {
    let file = r"C:\my src\hello.rs";
    let q = rustc_params(file, false);
    let line = rustc_test_line(&q, true);
    assert!(line.starts_with("(if not exist ") && !line.contains("mkdir -p"), "{line}");
    let name = crate_name(file);
    assert!(line.contains(&format!(") && rustc -g --crate-name {name} --edition 2024 -o ")), "{line}");
    assert!(line.ends_with(&format!(" ^\"{file}^\"")), "{line}");
    let saved = rustc_test_line(&q, false);
    let plain = rustc_step_for(&q, &saved, None, r"C:\run\hello.exe", true);
    assert!(plain.contains(r" -o C:\run\hello.exe "), "{plain}");
    let own = rustc_step_for(&q, &line, Some(r"C:\tool chain\bin\rustc.exe"), r"C:\run\hello.exe", true);
    assert!(own.contains(") && \"C:\\tool chain\\bin\\rustc.exe\" -g "), "{own}");
    assert!(own.contains(r" -o C:\run\hello.exe "), "{own}");
    let sh = rustc_step_for(&q, &saved, Some("/tc/bin/rustc"), "/run/hello", false);
    assert!(sh.contains(" && /tc/bin/rustc -g ") && sh.contains(" -o /run/hello "), "{sh}");
    assert_eq!(rustc_step_for(&q, "make hello", Some("/tc/bin/rustc"), "/run/hello", false), "make hello");
    let mut own_compiler = q;
    own_compiler.insert("compiler".into(), "/mine/rustc".into());
    let saved = rustc_test_line(&own_compiler, false);
    let line = rustc_step_for(&own_compiler, &saved, Some("/tc/bin/rustc"), "/run/hello", false);
    assert!(line.contains(" && /mine/rustc -g ") && !line.contains("/tc/"), "{line}");
}

#[test]
fn only_the_saved_compile_step_is_ours() {
    let q = rustc_params("/p/hello.rs", false);
    assert!(rustc_compiles_for(&q, &rustc_test_line(&q, false)));
    assert!(!rustc_compiles_for(&q, "make hello"));
    assert!(!rustc_compiles_for(&q, &rustc_test_line(&rustc_params("/p/other.rs", false), false)));
}

#[cfg(unix)]
#[test]
fn the_sweep_keeps_the_folder_of_a_live_owner() {
    let base = run_dir();
    let mine = base.join(format!("{RUN_DIR}{}-900000", std::process::id()));
    let gone = base.join(format!("{RUN_DIR}4000000000-1"));
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60);
    for dir in [&mine, &gone] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::File::open(dir).unwrap().set_modified(old).unwrap();
    }
    drop(RunDir::create().unwrap());
    let (kept, removed) = (mine.exists(), !gone.exists());
    let _ = std::fs::remove_dir_all(&mine);
    let _ = std::fs::remove_dir_all(&gone);
    assert!(kept && removed);
}

#[test]
fn each_launch_of_a_rust_single_file_has_a_folder_that_goes_with_its_guard() {
    let (a, b) = (RunDir::create().unwrap(), RunDir::create().unwrap());
    assert_ne!(a.path(), b.path());
    assert!(a.path().starts_with(run_dir()));
    let binary = a.binary("/p/my file.rs");
    assert!(binary.ends_with(if cfg!(windows) { "my_file.exe" } else { "my_file" }), "{binary}");
    std::fs::write(&binary, "").unwrap();
    std::fs::create_dir(a.path().join("x.dSYM")).unwrap();
    let (path, kept) = (a.path().to_path_buf(), b.path().to_path_buf());
    drop(a);
    assert!(!path.exists() && kept.exists());
    drop(b);
    assert!(!kept.exists());
}

/// What cmd and then the program's C runtime make of the arguments of a line: the words cmd_word quoted come
/// back as they were, and nothing in them ends the command.
#[test]
fn cmd_arguments_reach_the_program_as_they_were() {
    fn after_cmd(line: &str) -> String {
        let mut out = String::new();
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match c {
                '^' => out.extend(chars.next()),
                '&' | '|' | '<' | '>' | '"' => panic!("cmd reads {c:?} as its own in {line}"),
                c => out.push(c),
            }
        }
        out
    }
    fn crt_words(line: &str) -> Vec<String> {
        let (mut words, mut word, mut quoted, mut started, mut slashes) = (Vec::new(), String::new(), false, false, 0);
        for c in line.chars() {
            match c {
                '\\' => {
                    slashes += 1;
                    started = true;
                    continue;
                }
                '"' => {
                    word.extend(std::iter::repeat_n('\\', slashes / 2));
                    if slashes % 2 == 1 {
                        word.push('"');
                    } else {
                        quoted = !quoted;
                    }
                    started = true;
                }
                c if c.is_whitespace() && !quoted => {
                    word.extend(std::iter::repeat_n('\\', slashes));
                    if started {
                        words.push(std::mem::take(&mut word));
                    }
                    started = false;
                }
                c => {
                    word.extend(std::iter::repeat_n('\\', slashes));
                    word.push(c);
                    started = true;
                }
            }
            slashes = 0;
        }
        word.extend(std::iter::repeat_n('\\', slashes));
        if started {
            words.push(word);
        }
        words
    }
    let words = [
        r"-IC:\my inc\",
        r"-IC:\inc\",
        r#"-DNAME="a&b""#,
        r#"-DQ=\"x\" & echo hacked"#,
        "a|b>c<d",
        "50%",
        "(x)^",
        "",
        "plain",
    ];
    let line = words.iter().map(|w| cmd_word(w, true)).collect::<Vec<_>>().join(" ");
    assert_eq!(crt_words(&after_cmd(&line)), words, "{line}");
    assert_eq!(cmd_word(r"-IC:\my inc\", true), r#"^"-IC:\my inc\\^""#);
}

#[test]
fn the_types_make_the_command_lines_of_the_web() {
    let line = |t: &Type, pairs: &[(&str, &str)]| {
        let l = (t.line)(&pairs.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect());
        (l.command, l.args, l.cwd)
    };
    assert_eq!(
        line(&NPM, &[("command", "run"), ("script", "dev"), ("arguments", "--host"), ("packageDir", "web")]),
        ("npm".into(), vec!["run".into(), "dev".into(), "--host".into()], Some("web".into()))
    );
    assert_eq!(
        line(
            &GO,
            &[
                ("goKind", "test"),
                ("scope", "package"),
                ("target", "./..."),
                ("pattern", "TestX"),
                ("programArgs", "-v")
            ]
        )
        .1,
        ["test", "-run", "TestX", "./...", "-args", "-v"]
    );
    assert_eq!(
        line(
            &GO,
            &[
                ("goKind", "run"),
                ("scope", "file"),
                ("target", "main.go"),
                ("buildTags", "debug, extra"),
                ("programArgs", "-port 1")
            ]
        )
        .1,
        ["run", "-tags=debug,extra", "main.go", "-port", "1"]
    );
    assert_eq!(line(&GO, &[("goKind", "build"), ("target", "./cmd"), ("buildTags", "  ")]).1, ["build", "./cmd"]);
    assert_eq!(
        line(&PYTHON, &[("mode", "module"), ("module", "http.server"), ("command", "python3"), ("args", "8000")]).1,
        ["-m", "http.server", "8000"]
    );
    assert_eq!(
        line(
            &PYTHON,
            &[("script", "app.py"), ("command", "uv"), ("runnerArgs", "run python"), ("interpreterOptions", "-X dev")]
        ),
        ("uv".into(), ["run", "python", "-X", "dev", "app.py"].map(String::from).to_vec(), None)
    );
    assert_eq!(
        line(&MAVEN, &[("tasks", "spring-boot:run"), ("vmOptions", "-Xmx1g"), ("activeProfiles", "dev")]).1,
        ["spring-boot:run", "-Dspring-boot.run.jvmArguments=-Xmx1g", "-Dspring-boot.run.profiles=dev"]
    );
    assert_eq!(
        line(&APPLICATION, &[("mainClass", "a.B"), ("vmOptions", "-Xmx1g")]).1,
        ["-Xmx1g", "-cp", CLASSPATH, "a.B"]
    );
    assert_eq!(line(&JAR, &[("jarPath", "app.jar")]).1, ["-jar", "app.jar"]);
    assert_eq!(line(&GRADLE, &[("tasks", "build"), ("wrapper", "true")]).0, "./gradlew");
}

#[test]
fn cargo_backtrace_as_in_the_environment_drops_the_variable() {
    let params = |b: &str| -> Params {
        [("command", "run"), ("backtrace", b)].into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
    };
    let mut before = config("cargo", "cargo", &[]);
    before.env.insert("RUST_BACKTRACE".into(), "short".into());
    let kept = CARGO.apply(before.clone(), params(""));
    assert_eq!(kept.env.get("RUST_BACKTRACE").map(String::as_str), Some("short"));
    before.extras.params = params("1");
    assert!(!CARGO.apply(before, params("")).env.contains_key("RUST_BACKTRACE"));
    let mut derived = config("cargo", "cargo", &["run"]);
    derived.env.insert("RUST_BACKTRACE".into(), "1".into());
    assert!(!CARGO.apply(derived, params("")).env.contains_key("RUST_BACKTRACE"));
}

#[test]
fn the_cargo_form_makes_its_command_line_and_reads_it_back() {
    let q: Params = [
        ("command", "run"),
        ("package", "app"),
        ("targetKind", "bin"),
        ("target", "srv"),
        ("features", "x, y"),
        ("noDefaultFeatures", "true"),
        ("profile", "release"),
        ("toolchain", "+nightly"),
        ("arguments", "--locked"),
        ("programArgs", "--port 1"),
        ("backtrace", "1"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let made = CARGO.apply(config("cargo", "cargo", &[]), q);
    assert_eq!(
        made.args,
        [
            "+nightly",
            "run",
            "-p",
            "app",
            "--bin",
            "srv",
            "--features",
            "x,y",
            "--no-default-features",
            "--release",
            "--locked",
            "--",
            "--port",
            "1"
        ]
    );
    assert_eq!(made.env.get("RUST_BACKTRACE").map(String::as_str), Some("1"));
    assert!(!made.is_test);
    let back = CARGO.form_params(&RunConfig { extras: Default::default(), ..made.clone() }).unwrap();
    assert_eq!((p(&back, "target"), p(&back, "features"), p(&back, "backtrace")), ("srv", "x,y", "1"));
    assert_eq!(CARGO.apply(made.clone(), back).args, made.args);
}

#[test]
fn detected_cargo_lines_and_nextest_fit_the_form() {
    for args in [&["run", "--bin", "app"][..], &["test"], &["test", "--", "tests::adds", "--exact"], &["build"]] {
        let c = config("cargo", "cargo", args);
        let q = CARGO.form_params(&c).unwrap_or_else(|| panic!("{args:?}"));
        assert_eq!(CARGO.apply(c.clone(), q).args, c.args);
    }
    let q: Params =
        [("command", "nextest"), ("features", "fast")].into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let nextest = CARGO.apply(config("cargo", "cargo", &[]), q);
    assert_eq!(nextest.args, ["nextest", "run", "--features", "fast"]);
    assert!(nextest.is_test);
    assert_eq!(p(&CARGO.form_params(&nextest).unwrap(), "command"), "nextest");
    assert!(CARGO.form_params(&config("cargo", "cargo", &["install", "x"])).is_none());
}

#[test]
fn the_cargo_form_has_nextests_own_profile_retries_and_filter() {
    let q =
        |pairs: &[(&str, &str)]| -> Params { pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect() };
    let filter = "test(parse) & !package(slow)";
    let chosen = [("nextestProfile", "ci"), ("retries", "2"), ("filterset", filter), ("arguments", "--no-capture")];
    let mut fields = q(&chosen);
    fields.extend(q(&[("command", "nextest"), ("profile", "release")]));
    let made = CARGO.apply(config("cargo", "cargo", &[]), fields.clone());
    let line = ["nextest", "run", "--release", "--profile", "ci", "--retries", "2", "-E", filter, "--no-capture"];
    assert_eq!(made.args, line);
    let back = CARGO.form_params(&RunConfig { extras: Default::default(), ..made.clone() }).unwrap();
    assert!(chosen.iter().all(|(k, v)| p(&back, k) == *v), "{back:?}");
    // Only nextest has them.
    fields.insert("command".into(), "test".into());
    assert_eq!(CARGO.apply(made, fields.clone()).args, ["test", "--release", "--no-capture"]);
    assert!(cargo_errors(&q(&[("command", "nextest"), ("retries", "two")])).len() == 1);
    assert!(cargo_errors(&q(&[("command", "test"), ("retries", "two")])).is_empty());
    // A line in another order, or with an option twice, stays what it is.
    for args in [
        &["nextest", "run", "--locked", "--retries", "2", "--profile", "ci"][..],
        &["nextest", "run", "-E", "test(a)", "-E", "test(b)"],
        &["nextest", "run", "--retries", "2", "--profile", "ci"],
        &["test", "--profile", "ci"],
    ] {
        let c = config("cargo", "cargo", args);
        let params = CARGO.form_params(&c).unwrap_or_else(|| panic!("{args:?}"));
        assert_eq!(CARGO.apply(c.clone(), params).args, c.args);
    }
}

#[test]
fn the_profiles_of_nextest_come_from_its_configuration() {
    let dir = tempfile::tempdir().unwrap();
    assert!(nextest_profiles(dir.path()).is_empty());
    std::fs::create_dir(dir.path().join(".config")).unwrap();
    let text = "nextest-version = \"0.9\"\n[profile.default]\nretries = 1\n[profile.ci]\nretries = 3\n\
                    [profile.ci.junit]\npath = \"junit.xml\"\n[profile.\"slow tests\"]\n";
    std::fs::write(dir.path().join(".config/nextest.toml"), text).unwrap();
    assert_eq!(nextest_profiles(dir.path()), ["ci", "slow tests"]);
    std::fs::write(dir.path().join(".config/nextest.toml"), "[profile").unwrap();
    assert!(nextest_profiles(dir.path()).is_empty());
}

#[test]
fn ruby_rake_and_rspec_forms_make_the_command_lines_of_the_web_and_read_them_back() {
    let line = |t: &Type, pairs: &[(&str, &str)]| {
        let l = (t.line)(&pairs.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect());
        (l.command, l.args)
    };
    assert_eq!(
        line(&RUBY, &[("script", "bin/shelf"), ("scriptArgs", "--all 'two words'"), ("rubyArgs", "-Ilib -w")]),
        ("ruby".into(), vec!["-Ilib".into(), "-w".into(), "bin/shelf".into(), "--all".into(), "two words".into()])
    );
    assert_eq!(
        line(&RUBY, &[("script", "bin/shelf"), ("bundler", "true"), ("command", "/v/bin/ruby")]),
        ("/v/bin/bundle".into(), vec!["exec".into(), "ruby".into(), "bin/shelf".into()])
    );
    assert_eq!(
        line(&RAKE, &[("bundler", "true"), ("task", "db:migrate VERSION=2"), ("options", "--trace")]).1,
        ["exec", "rake", "--trace", "db:migrate", "VERSION=2"]
    );
    assert_eq!(line(&RSPEC, &[("target", "spec/a_spec.rb:12"), ("options", "--format d")]).0, "rspec");
    assert_eq!(line(&RSPEC, &[("command", "bin/rspec")]).0, "bin/rspec", "a binstub stays");

    let detected = [
        config("rspec", "bundle", &["exec", "rspec", "spec/a_spec.rb:12", "--format", "d"]),
        config("rspec", "bundle", &["exec", "rspec", "--format", "documentation", "spec"]),
        config("rake", "bundle", &["exec", "rake", "db:migrate"]),
        config("rake", "rake", &[]),
        config("ruby", "bundle", &["exec", "ruby", "-I", "lib", "bin/shelf", "x"]),
        config("ruby", "/opt/ruby/bin/ruby", &["bin/shelf"]),
    ];
    for c in &detected {
        let t = type_for(&c.kind).unwrap();
        let q = t.form_params(c).unwrap_or_else(|| panic!("{} {:?} opens in the form", c.command, c.args));
        let back = t.apply(c.clone(), q.clone());
        assert_eq!((&back.command, &back.args), (&c.command, &c.args), "{q:?}");
    }
    let q = RSPEC.form_params(&detected[1]).unwrap();
    assert_eq!(
        (q["bundler"].as_str(), q["options"].as_str(), q["target"].as_str()),
        ("true", "--format documentation", "spec")
    );
    let q = RUBY.form_params(&detected[4]).unwrap();
    assert_eq!((q["rubyArgs"].as_str(), q["script"].as_str(), q["scriptArgs"].as_str()), ("-I lib", "bin/shelf", "x"));
    assert_eq!(RUBY.form_params(&detected[5]).unwrap()["command"], "/opt/ruby/bin/ruby");
    assert!(RUBY.form_params(&config("ruby", "ruby", &["-e", "puts 1"])).is_none(), "no script: a command");
    assert!(RUBY.form_params(&config("ruby", "ruby", &[])).is_some(), "a new configuration");
}

#[test]
fn an_android_variant_names_its_task_and_its_apk_folder() {
    assert_eq!(assemble_task(":app", "debug"), ":app:assembleDebug");
    assert_eq!(assemble_task(":feature:demo", "freeRelease"), ":feature:demo:assembleFreeRelease");
    assert_eq!(apk_dir("debug"), "debug");
    assert_eq!(apk_dir("freeRelease"), "free/release");
    assert_eq!(apk_dir("freeArmDebug"), "freeArm/debug");
}

#[test]
fn django_servers_and_sphinx_tasks_keep_their_command_line_through_the_form() {
    for (kind, args) in [
        ("django", &["manage.py", "runserver"][..]),
        ("django", &["manage.py", "runserver", "8001"]),
        ("django", &["-X", "dev", "site/manage.py", "runserver", "0.0.0.0:80", "--noreload"]),
        ("django", &["manage.py", "runserver", "[::1]:8000"]),
        ("sphinx", &["-m", "sphinx", "-b", "html", "docs", "out", "-W", "-j", "4"]),
    ] {
        let ty = type_for(kind).unwrap();
        let params = (ty.from)(&config(kind, "python3", args)).unwrap();
        assert_eq!((ty.line)(&params).args, args, "{params:?}");
    }
    assert!((DJANGO.from)(&config("django", "python3", &["manage.py", "runserver", "somewhere"])).is_none());
    assert!((SPHINX.from)(&config("sphinx", "python3", &["-m", "sphinx", "docs"])).is_none());
}

fn android_app() -> RunConfig {
    let mut params = Params::new();
    params.insert("module".into(), ":app".into());
    params.insert("package".into(), "com.example.app".into());
    type_for("android").unwrap().apply(config("android", "", &[]), params)
}

#[test]
fn android_debug_is_refused_on_windows_with_the_way_to_attach() {
    let run = android_app();
    let launched = crate::lang::jvm::jvmagent::launch(&run, None, None).expect("an Android debug launch");
    for (config, debug) in [(&run, true), (&launched, false)] {
        let why = unavailable(config, debug, true, || true).expect("refused on Windows");
        assert!(why.contains("Debug") && why.contains("Attach Debugger to Android Process"), "{why}");
        assert_eq!(unavailable(config, debug, false, || false), None);
    }
    assert_eq!(unavailable(&config("shell", "sh", &[]), true, true, || false), None);
}

#[test]
fn android_run_on_windows_is_refused_only_without_sh() {
    let run = android_app();
    assert_eq!(unavailable(&run, false, true, || true), None);
    let why = unavailable(&run, false, true, || false).expect("refused without sh");
    assert!(why.contains("needs sh") && why.contains("Git for Windows") && why.contains("PATH"), "{why}");
    assert_eq!(unavailable(&run, false, false, || false), None);
}

#[test]
fn sh_is_looked_up_on_the_path_the_run_gets() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config("android", "sh", &[]);
    config.env.insert("PATH".into(), dir.path().display().to_string());
    assert!(!finds_sh(&config, dir.path()));
    std::fs::write(dir.path().join(if cfg!(windows) { "sh.exe" } else { "sh" }), "").unwrap();
    assert!(finds_sh(&config, dir.path()));
}

#[test]
fn an_android_run_shows_its_console_without_a_test_tree() {
    let mut params = Params::new();
    params.insert("module".into(), ":app".into());
    params.insert("package".into(), "com.example.app".into());
    let app = ANDROID.apply(config("android", "", &[]), params);
    assert!(app.command.contains("gradle") || app.args.iter().any(|a| a.contains("gradle")));
    assert!(!crate::testing::testtree::recognised(&app));
}

#[test]
fn a_command_line_the_form_cannot_reproduce_stays_a_command() {
    let npm = config("npm", "npm", &["run", "dev", "--", "-x"]);
    assert_eq!(NPM.form_params(&npm).unwrap()["script"], "dev");
    assert!(NPM.form_params(&config("npm", "make", &["run"])).is_none());
    assert!(SHELL.form_params(&config("shell", "sh", &["-c", "echo hi"])).is_some());
    let (options, file, rest) = split_node_args(&["--require".into(), "./a.js".into(), "main.js".into(), "x".into()]);
    assert_eq!((options.len(), file.as_deref(), rest.len()), (2, Some("main.js"), 1));
}
