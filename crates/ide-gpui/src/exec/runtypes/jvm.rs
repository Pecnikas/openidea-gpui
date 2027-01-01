//! Gradle, Maven, JUnit, application and JAR configurations.

use super::*;

fn build_line(q: &Params, wrapper: (&str, &str), vm: fn(&Params) -> Vec<String>) -> Line {
    let (unix, plain) = wrapper;
    let wanted = if p(q, "wrapper") == "true" { unix } else { plain };
    let command = if name_of(p(q, "executable")) == wanted && !p(q, "executable").is_empty() {
        p(q, "executable").to_owned()
    } else if p(q, "wrapper") == "true" {
        format!("./{unix}")
    } else {
        plain.to_owned()
    };
    let args = [words(q, "tasks"), words(q, "arguments"), vm(q)].concat();
    Line { command, args, cwd: cwd_of(q, "projectDir") }
}

fn build_from(c: &RunConfig, unix: &str, plain: &str) -> Option<Params> {
    let name = name_of(&c.command);
    if name != unix && name != plain {
        return None;
    }
    let mut q = params(&[
        ("executable", c.command.clone()),
        ("projectDir", dir(c)),
        ("tasks", join_args(&c.args)),
        ("arguments", String::new()),
    ]);
    if name == unix {
        q.insert("wrapper".into(), "true".into());
    }
    Some(q)
}

const MAVEN_TEST_GOALS: &[&str] = &["test", "verify", "integration-test", "surefire:test", "failsafe:integration-test"];
fn is_spring_run(goal: &str) -> bool {
    goal == "spring-boot:run" || (goal.contains(":spring-boot-maven-plugin:") && goal.ends_with(":run"))
}

fn maven_vm(q: &Params) -> Vec<String> {
    let goals = words(q, "tasks");
    let vm = words(q, "vmOptions");
    let joined = vm
        .iter()
        .map(|a| {
            if !a.is_empty() && !a.contains(char::is_whitespace) && !a.contains(['"', '\'']) {
                a.clone()
            } else if a.contains('"') {
                format!("'{a}'")
            } else {
                format!("\"{a}\"")
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = vec![];
    if goals.iter().any(|g| is_spring_run(g)) {
        if !vm.is_empty() {
            out.push(format!("-Dspring-boot.run.jvmArguments={joined}"));
        }
        if !p(q, "activeProfiles").trim().is_empty() {
            out.push(format!("-Dspring-boot.run.profiles={}", p(q, "activeProfiles").trim()));
        }
    } else if !vm.is_empty() && goals.iter().any(|g| MAVEN_TEST_GOALS.contains(&g.as_str())) {
        out.push(format!("-DargLine={joined}"));
    }
    out
}

pub(super) static GRADLE: Type = Type {
    id: "gradle",
    label: "Gradle",
    owns_cwd: true,
    defaults: &[("wrapper", "true")],
    fields: &[
        f("projectDir", "Gradle project"),
        req("tasks", "Tasks"),
        f("arguments", "Arguments"),
        check("wrapper", "Use the Gradle wrapper"),
    ],
    line: |q| build_line(q, ("gradlew", "gradle"), |_| vec![]),
    from: |c| build_from(c, "gradlew", "gradle"),
};

pub(super) static MAVEN: Type = Type {
    id: "maven",
    label: "Maven",
    owns_cwd: true,
    defaults: &[],
    fields: &[
        f("projectDir", "Maven project"),
        req("tasks", "Goals"),
        f("arguments", "Arguments"),
        f("vmOptions", "VM options"),
        f("activeProfiles", "Active profiles"),
        check("wrapper", "Use the Maven wrapper"),
    ],
    line: |q| build_line(q, ("mvnw", "mvn"), maven_vm),
    from: |c| build_from(c, "mvnw", "mvn"),
};

fn test_kind(q: &Params) -> &str {
    match p(q, "testKind") {
        "" => "class",
        kind => kind,
    }
}

/// JUnit (and Kotest) tests of a module through its Gradle or Maven build: all, a package, a class, a method or
/// class patterns (`junitType.ts`). The command line is the build's own, so the test tree and Rerun Failed work.
fn junit_line(q: &Params) -> Line {
    let maven = p(q, "runner") == "maven";
    let (class, method, package) = (p(q, "className").trim(), p(q, "methodName").trim(), p(q, "packageName").trim());
    let filters: Vec<String> = match test_kind(q) {
        "package" if !package.is_empty() => {
            // With slashes: Surefire 2.22 and later don't look into subpackages for `a.b.**.*`, nor 2.12 for `a.b.**`.
            vec![if maven { format!("{}/**/*", package.replace('.', "/")) } else { format!("{package}.*") }]
        }
        "class" if !class.is_empty() => vec![class.to_owned()],
        "method" if !class.is_empty() && !method.is_empty() => {
            vec![if maven { format!("{class}#{method}") } else { format!("{class}.{method}") }]
        }
        "method" if !class.is_empty() => vec![class.to_owned()],
        "pattern" => p(q, "pattern").split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    let module = p(q, "module").trim().trim_start_matches(':');
    let wrapper = p(q, "wrapper") == "true";
    let (command, mut args) = if maven {
        let mut args = vec!["test".to_owned()];
        if !module.is_empty() {
            args.extend(["-pl".to_owned(), module.to_owned()]);
        }
        if !filters.is_empty() {
            args.push(format!("-Dtest={}", filters.join(",")));
        }
        (if wrapper { "./mvnw" } else { "mvn" }, args)
    } else {
        let task = if module.is_empty() { "test".to_owned() } else { format!(":{module}:test") };
        let args = std::iter::once(task).chain(filters.into_iter().flat_map(|f| ["--tests".to_owned(), f])).collect();
        (if wrapper { "./gradlew" } else { "gradle" }, args)
    };
    args.extend(words(q, "arguments"));
    Line { command: command.to_owned(), args, cwd: cwd_of(q, "projectDir") }
}

pub(super) static JUNIT: Type = Type {
    id: "junit",
    label: "JUnit",
    owns_cwd: true,
    defaults: &[("runner", "gradle"), ("testKind", "class"), ("wrapper", "true")],
    fields: &[
        sel("runner", "Build tool", &[("gradle", "Gradle"), ("maven", "Maven")]),
        f("projectDir", "Build project"),
        f("module", "Module (Gradle path or Maven module, empty: all)"),
        sel(
            "testKind",
            "Test kind",
            &[
                ("all", "All in module"),
                ("package", "All in package"),
                ("class", "Class"),
                ("method", "Method"),
                ("pattern", "Pattern"),
            ],
        ),
        only(req("packageName", "Package"), |q| test_kind(q) == "package"),
        only(req("className", "Class"), |q| matches!(test_kind(q), "class" | "method")),
        only(req("methodName", "Method"), |q| test_kind(q) == "method"),
        only(req("pattern", "Pattern (class names or patterns, comma separated)"), |q| test_kind(q) == "pattern"),
        f("arguments", "Arguments"),
        check("wrapper", "Use the build's wrapper"),
    ],
    line: junit_line,
    from: |_| None,
};

pub(super) static APPLICATION: Type = Type {
    id: "application",
    label: "Application",
    owns_cwd: false,
    defaults: &[("classpath", CLASSPATH)],
    fields: &[
        req("mainClass", "Main class"),
        f("vmOptions", "VM options"),
        f("programArgs", "Program arguments"),
        f("jre", "JRE (JDK home, empty: the module's JDK)"),
        sel(
            "classpath",
            "Classpath",
            &[(CLASSPATH, "Runtime classpath of the module"), (TEST_CLASSPATH, "Test classpath of the module")],
        ),
        sel(
            "shortenCommandLine",
            "Shorten command line",
            &[
                ("", "Automatic"),
                ("none", "None (java -classpath)"),
                ("jarmanifest", "JAR manifest (java -cp classpath.jar)"),
                ("argfile", "@argfile (Java 9+)"),
            ],
        ),
    ],
    line: |q| {
        let main = p(q, "mainClass").trim();
        let cp = if p(q, "classpath").is_empty() { CLASSPATH } else { p(q, "classpath") };
        let args = [
            words(q, "vmOptions"),
            vec!["-cp".to_owned(), cp.to_owned()],
            if main.is_empty() { vec![] } else { vec![main.to_owned()] },
            words(q, "programArgs"),
        ]
        .concat();
        line(java(q), args)
    },
    from: |c| {
        if name_of(&c.command) != "java" {
            return None;
        }
        let cp = c.args.iter().position(|a| a == "-cp" || a == "-classpath" || a == "--class-path")?;
        let classpath = c.args.get(cp + 1)?;
        let main = c.args.get(cp + 2)?;
        if ![CLASSPATH, TEST_CLASSPATH].contains(&classpath.as_str()) || main.starts_with('-') {
            return None;
        }
        let mut q = params(&[
            ("mainClass", main.clone()),
            ("vmOptions", join_args(&c.args[..cp])),
            ("programArgs", join_args(&c.args[cp + 3..])),
            ("classpath", classpath.clone()),
        ]);
        if c.command != "java" {
            q.insert("executable".into(), c.command.clone());
        }
        if let Some(module) = &c.extras.module {
            q.insert("module".into(), if module.is_empty() { ".".into() } else { module.clone() });
        }
        Some(q)
    },
};

pub(super) static JAR: Type = Type {
    id: "jar-application",
    label: "JAR Application",
    owns_cwd: false,
    defaults: &[],
    fields: &[req("jarPath", "Path to JAR"), f("vmOptions", "VM options"), f("programArgs", "Program arguments")],
    line: |q| {
        let args = [
            words(q, "vmOptions"),
            vec!["-jar".to_owned(), p(q, "jarPath").trim().to_owned()],
            words(q, "programArgs"),
        ]
        .concat();
        line(java(q), args)
    },
    from: |c| {
        if name_of(&c.command) != "java" {
            return None;
        }
        let at = c.args.iter().position(|a| a == "-jar")?;
        let jar = c.args.get(at + 1)?;
        let mut q = params(&[
            ("jarPath", jar.clone()),
            ("vmOptions", join_args(&c.args[..at])),
            ("programArgs", join_args(&c.args[at + 2..])),
        ]);
        if c.command != "java" {
            q.insert("executable".into(), c.command.clone());
        }
        Some(q)
    },
};
