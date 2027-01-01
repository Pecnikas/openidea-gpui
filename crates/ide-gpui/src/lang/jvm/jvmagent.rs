//! Debug of Maven and Gradle configurations: the build tool starts the JVM with a JDWP agent that waits, and when
//! it reports its port the Java debugger attaches (web: `features/run/javaDebug.ts`).

use ide_run::RunConfig;
use regex::Regex;
use std::sync::LazyLock;

/// The init script of a debug launch.
pub fn gradle_script() -> String {
    format!("{}{}", ide_run::gradle_jvm::PROJECTS, include_str!("jvmagent.gradle"))
}

pub const GRADLE_SCRIPT_NAME: &str = "openidea-gradle-debug";
const GRADLE_FLAG: &str = "-Dopenidea.run.debug=true";
const AGENT: &str = "-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=127.0.0.1:0";

static LISTENING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"Listening for transport dt_socket at address:\s*(?:[\w.\[\]:-]*:)?(\d+)\s*$").expect("a valid pattern")
});
static BANNER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\[INFO\])?\s*T E S T S$").expect("a valid pattern"));
static ESCAPE: LazyLock<Regex> = LazyLock::new(|| Regex::new("\x1b\\[[0-9;]*m").expect("a valid pattern"));

fn names(config: &RunConfig, kind: &str, programs: [&str; 2]) -> bool {
    let name = config.command.rsplit(['/', '\\']).next().unwrap_or("");
    let name = name.strip_suffix(".cmd").or_else(|| name.strip_suffix(".bat")).unwrap_or(name);
    config.kind == kind || programs.contains(&name)
}

pub fn is_gradle(config: &RunConfig) -> bool {
    names(config, "gradle", ["gradlew", "gradle"])
}

pub fn is_maven(config: &RunConfig) -> bool {
    names(config, "maven", ["mvnw", "mvn"])
}

fn is_maven_test_goal(a: &str) -> bool {
    matches!(a, "test" | "verify" | "integration-test" | "surefire:test" | "failsafe:integration-test")
}

pub fn is_gradle_jvm_task(a: &str) -> bool {
    let task = a.rsplit(':').next().unwrap_or(a);
    matches!(task, "test" | "bootRun" | "run" | "integrationTest" | "check")
        || crate::lang::mobile::android::unittests::is_task(task)
}

/// A Maven goal that runs the application in Maven's own JVM (`tomcat7:run`, `exec:java`).
fn is_maven_in_process_goal(a: &str) -> bool {
    static GOAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\w.-]+(:[\w.-]+)*:(run|run-war|run-exploded|java)$").expect("a valid pattern"));
    GOAL.is_match(a)
}

/// Whether `launch` can make `config` start a JVM that waits for a debugger.
pub fn debuggable(config: &RunConfig) -> bool {
    launch(config, None, Some("")).is_some()
}

/// Whether the debug launch of `config` needs a port chosen beforehand: a Surefire / Failsafe fork prints its
/// "Listening" line only when the tests run, which `suspend=y` prevents.
pub fn needs_pinned_port(config: &RunConfig) -> bool {
    is_maven(config) && (config.is_test || config.args.iter().any(|a| is_maven_test_goal(a)))
}

pub fn needs_script(config: &RunConfig) -> bool {
    is_gradle(config)
}

fn with_property(args: &[String], key: &str, value: &str) -> Vec<String> {
    let prefix = format!("-D{key}=");
    let mut out = args.to_vec();
    match out.iter().position(|a| a.starts_with(&prefix)) {
        Some(i) => {
            let current = out[i][prefix.len()..].trim().to_owned();
            out[i] = if current.is_empty() { format!("{prefix}{value}") } else { format!("{prefix}{current} {value}") };
        }
        None => out.push(format!("{prefix}{value}")),
    }
    out
}

fn with_option(config: &mut RunConfig, key: &str, value: &str) {
    let current = config.env.get(key).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    config.env.insert(key.into(), current.map_or_else(|| value.to_owned(), |c| format!("{c} {value}")));
}

/// `config` with a waiting JDWP agent, or `None` when it starts no JVM a debugger could attach to. `pinned`: the
/// port of a Surefire fork; `script`: the written Gradle init script.
pub fn launch(config: &RunConfig, pinned: Option<u16>, script: Option<&str>) -> Option<RunConfig> {
    let mut out = config.clone();
    out.allow_parallel = true;
    let args = &config.args;
    if config.kind == "android" {
        // The app starts waiting for a debugger; the run forwards its JDWP port and announces it as an agent does.
        let mut params = config.extras.params.clone();
        if params.get("launch").map(String::as_str) == Some("none") {
            return None;
        }
        params.insert("debug".into(), "true".into());
        out.allow_parallel = false;
        return Some(crate::exec::runtypes::type_for("android")?.apply(out, params));
    }
    if is_maven(config) {
        if args
            .iter()
            .any(|a| a == "spring-boot:run" || (a.contains(":spring-boot-maven-plugin:") && a.ends_with(":run")))
        {
            out.args = with_property(args, "spring-boot.run.jvmArguments", AGENT);
        } else if needs_pinned_port(config) {
            let agent =
                pinned.map_or_else(|| AGENT.to_owned(), |p| AGENT.replace("127.0.0.1:0", &format!("127.0.0.1:{p}")));
            out.args = with_property(args, "maven.surefire.debug", &agent);
            if args.iter().any(|a| a.contains("integration-test") || a.contains("verify") || a.contains("failsafe")) {
                out.args = with_property(&out.args, "maven.failsafe.debug", &agent);
            }
        } else if args.iter().any(|a| is_maven_in_process_goal(a)) {
            with_option(&mut out, "MAVEN_OPTS", AGENT);
        } else {
            return None;
        }
        return Some(out);
    }
    if is_gradle(config) {
        if !config.is_test && !args.iter().any(|a| is_gradle_jvm_task(a)) {
            return None;
        }
        let script = script?;
        let mut flags = vec![GRADLE_FLAG.to_owned()];
        if !script.is_empty() {
            flags.splice(0..0, ["--init-script".to_owned(), script.to_owned()]);
        }
        out.args = flags.into_iter().chain(args.iter().cloned()).collect();
        return Some(out);
    }
    None
}

/// Read back by `ide-run` (`ide_jvm_attach::RUN_TOKEN_PROPERTY`).
const RUN_TOKEN: &str = "-Dopenidea.run.token=";
const TOKEN_SCRIPT: &str = "afterProjects { p ->
    each(p.tasks.withType(JavaExec).matching { it.name == 'run' || it.name == 'bootRun' }) { task ->
        def token = System.getProperty('openidea.run.token')
        if (token) task.jvmArgs('-Dopenidea.run.token=' + token)
    }
}
";

/// Whether `config` starts an application through Gradle: its JVM belongs to the Gradle daemon, not to the run.
fn starts_gradle_app(config: &RunConfig) -> bool {
    let app = |a: &String| matches!(a.rsplit(':').next(), Some("run" | "bootRun"));
    is_gradle(config) && !config.is_test && config.args.iter().any(app)
}

/// The same for every run of a configuration, or Gradle would configure the build again for each: the
/// configuration's id, and the project's hash, which keeps two worktrees apart.
fn run_token(id: &str, root: &std::path::Path) -> String {
    let id: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    let hash =
        root.to_string_lossy().bytes().fold(0x811c_9dc5_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    format!("{id}-{hash:x}")
}

fn with_token(config: &RunConfig, script: &str, token: &str) -> RunConfig {
    let mut out = config.clone();
    let flags = ["--init-script".to_owned(), script.to_owned(), format!("{}{token}", RUN_TOKEN)];
    out.args = flags.into_iter().chain(config.args.iter().cloned()).collect();
    out
}

/// Marks the application a Gradle run starts, so that a stopped run ends with it and not with the Gradle client,
/// which is gone while the application still holds its port. Without the mark the run starts all the same.
pub async fn with_run_token(host: &ide_host::Host, window: &str, config: RunConfig) -> RunConfig {
    if cfg!(windows) || !starts_gradle_app(&config) {
        return config;
    }
    let Ok(root) = host.project_root(window) else { return config };
    let text = format!("{}{TOKEN_SCRIPT}", ide_run::gradle_jvm::PROJECTS);
    match ide_host::ops::run::run_gradle_init_script("openidea-gradle-run".into(), text).await {
        Ok(script) => with_token(&config, &script, &run_token(&config.id, &root)),
        Err(e) => {
            tracing::warn!("the application of a Gradle run is not marked: {}", e.message);
            config
        }
    }
}

pub fn listening_port(line: &str) -> Option<u16> {
    LISTENING.captures(line.trim()).and_then(|c| c[1].parse().ok())
}

/// Finds the debug ports in the output of a run, which arrives in pieces of any size.
pub struct PortWatch {
    pending: String,
    pinned: Option<u16>,
    /// A test JVM was announced: its own "Listening" line comes late, or after the debugger left.
    forked: bool,
}

impl PortWatch {
    pub fn new(pinned: Option<u16>) -> Self {
        Self { pending: String::new(), pinned, forked: false }
    }

    /// The ports the complete lines of `text` announce; the pinned one each time Surefire's banner is seen, as every
    /// module starts a JVM of its own on it.
    pub fn push(&mut self, text: &str) -> Vec<u16> {
        self.pending.push_str(text);
        let Some(end) = self.pending.rfind('\n') else { return vec![] };
        let lines: String = self.pending.drain(..=end).collect();
        lines
            .lines()
            .filter_map(|line| {
                let line = ESCAPE.replace_all(line, "");
                match listening_port(&line) {
                    Some(port) => (Some(port) != self.pinned || !self.forked).then_some(port),
                    None => self.pinned.filter(|_| BANNER.is_match(line.trim())).inspect(|_| self.forked = true),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(kind: &str, command: &str, args: &[&str], test: bool) -> RunConfig {
        let mut c: RunConfig = serde_json::from_value(serde_json::json!({
            "id": "a", "name": "A", "kind": kind, "command": command, "args": [], "env": {},
            "detected": false, "isTest": test, "debugAdapter": null
        }))
        .unwrap();
        c.args = args.iter().map(|s| s.to_string()).collect();
        c
    }

    #[test]
    fn a_gradle_test_gets_the_init_script_and_the_debug_flag() {
        let c = cfg("gradle", "./gradlew", &["test", "--tests", "MoneyTest"], true);
        let l = launch(&c, None, Some("/tmp/s.gradle")).unwrap();
        assert_eq!(l.args, ["--init-script", "/tmp/s.gradle", GRADLE_FLAG, "test", "--tests", "MoneyTest"]);
        assert!(launch(&cfg("gradle", "./gradlew", &["build"], false), None, Some("/s")).is_none());
        assert!(launch(&cfg("gradle", "./gradlew", &[":app:run"], false), None, Some("/s")).is_some());
        assert!(debuggable(&c) && !debuggable(&cfg("shell", "sh", &["-c", "true"], false)));
    }

    #[test]
    fn maven_gets_its_agent_where_the_goal_forks() {
        let c = cfg("maven", "./mvnw", &["test", "-Dtest=MoneyTest#adds"], true);
        let l = launch(&c, Some(5555), None).unwrap();
        let agent = AGENT.replace("127.0.0.1:0", "127.0.0.1:5555");
        assert_eq!(l.args, ["test", "-Dtest=MoneyTest#adds", &format!("-Dmaven.surefire.debug={agent}")]);
        let c = cfg("maven", "mvn", &["spring-boot:run", "-Dspring-boot.run.jvmArguments=-Xmx1g"], false);
        assert_eq!(launch(&c, None, None).unwrap().args[1], format!("-Dspring-boot.run.jvmArguments=-Xmx1g {AGENT}"));
        let c = cfg("maven", "mvn", &["tomcat7:run"], false);
        assert_eq!(launch(&c, None, None).unwrap().env["MAVEN_OPTS"], AGENT);
        assert!(launch(&cfg("maven", "mvn", &["package"], false), None, None).is_none());
    }

    #[test]
    fn only_a_gradle_application_run_is_marked_and_with_the_same_token_each_time() {
        let run = cfg("gradle", "./gradlew", &["--console=plain", ":app:bootRun"], false);
        assert!(starts_gradle_app(&run));
        for other in [
            cfg("gradle", "./gradlew", &["build"], false),
            cfg("gradle", "./gradlew", &["test"], true),
            cfg("maven", "mvn", &["run"], false),
        ] {
            assert!(!starts_gradle_app(&other), "{:?}", other.args);
        }
        let token = run_token("gradle::app:boot Run", std::path::Path::new("/p"));
        assert!(token.starts_with("gradle__app_boot_Run-") && !token.contains(' '), "{token}");
        assert_ne!(token, run_token("gradle::app:boot Run", std::path::Path::new("/q")));
        let marked = with_token(&run, "/tmp/s.gradle", &token);
        let property = format!("-Dopenidea.run.token={token}");
        assert_eq!(marked.args, ["--init-script", "/tmp/s.gradle", &property, "--console=plain", ":app:bootRun"]);
    }

    #[test]
    fn the_port_is_read_from_output_that_arrives_in_pieces() {
        assert_eq!(listening_port("Listening for transport dt_socket at address: 5005"), Some(5005));
        assert_eq!(listening_port("Listening for transport dt_socket at address: 127.0.0.1:41233\r"), Some(41233));
        assert_eq!(listening_port("Listening for transport dt_socket at address: x"), None);
        let mut w = PortWatch::new(None);
        assert!(w.push("> Task :test\nListening for tran").is_empty());
        assert_eq!(w.push("sport dt_socket at address: 6006\n"), [6006]);
        let mut w = PortWatch::new(Some(7007));
        assert_eq!(w.push("\x1b[1m[INFO] T E S T S\x1b[0m\n"), [7007]);
        assert!(w.push("Listening for transport dt_socket at address: 7007\n").is_empty(), "the same JVM");
        assert_eq!(w.push("[INFO]  T E S T S\n"), [7007], "that of the next module");
    }
}
