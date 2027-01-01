//! Debug of an Xcode scheme on the Mac. The run only builds the scheme ([`crate::xcode::prepare`] with
//! [`crate::xcode::WAIT_FOR_DEBUGGER_PARAM`]); the debugger then launches the product itself, so that breakpoints
//! in the first lines of the program are set before it runs. [`program`] says what to launch and [`explain`] why
//! macOS refused it. Nothing here changes how the product is signed or a setting of the system.

use super::{WAIT_FOR_DEBUGGER_PARAM, run_target};
use crate::xcode::settings::{MAC_DESTINATION, mac_products};
use ide_core::{IdeError, IdeResult};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What a scheme built for the Mac.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacProgram {
    /// The program to launch: the one inside `Contents/MacOS` of an app, or the command-line tool.
    pub executable: PathBuf,
    /// What is signed: the `.app` bundle, or the command-line tool.
    pub signed: PathBuf,
    /// The configuration's launch arguments.
    pub args: Vec<String>,
}

impl MacProgram {
    fn name(&self) -> String {
        let path = &self.signed;
        path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
    }
}

pub(crate) fn waits_for_debugger(params: &BTreeMap<String, String>) -> bool {
    params.get(WAIT_FOR_DEBUGGER_PARAM).is_some_and(|v| !v.trim().is_empty())
}

/// What a build of `params` left for the Mac, from its build settings; none when the scheme runs on a simulator or a
/// device.
pub fn program(dir: &Path, params: &BTreeMap<String, String>) -> IdeResult<Option<MacProgram>> {
    let (destination, settings) = run_target(dir, params, &|_| {}, None)?;
    if destination != MAC_DESTINATION {
        return Ok(None);
    }
    let program = program_of(&settings, params).map_err(IdeError::invalid)?;
    if !program.executable.is_file() {
        return Err(IdeError::not_found(fill(NO_PROGRAM, &[("path", &program.executable.to_string_lossy())])));
    }
    Ok(Some(program))
}

fn program_of(settings: &str, params: &BTreeMap<String, String>) -> Result<MacProgram, String> {
    let executable = crate::xcode::settings::mac_executable(settings)?;
    let products = mac_products(settings)?;
    let product = products.first().ok_or(PRODUCT)?;
    let get = |key: &str| product[key].as_str().filter(|v| !v.is_empty());
    let signed = match (get("TARGET_BUILD_DIR"), get("WRAPPER_NAME")) {
        (Some(dir), Some(wrapper)) if executable.starts_with(Path::new(dir).join(wrapper)) => {
            Path::new(dir).join(wrapper)
        }
        _ => executable.clone(),
    };
    let args = crate::import::split_args(params.get("arguments").map_or("", String::as_str));
    Ok(MacProgram { executable, signed, args })
}

/// The messages of this module; `{…}` is filled in. The app translates them.
pub const TEXTS: [&str; 12] = [
    NOT_FOR_MAC,
    CATALYST,
    IPAD,
    NO_PROGRAM,
    NO_LLDB_DAP,
    DEVELOPER_MODE,
    REFUSED,
    UNSIGNED,
    HARDENED,
    BROKEN,
    PRODUCT,
    DEVICE,
];
const NOT_FOR_MAC: &str = "Scheme {scheme} does not build for macOS (supported platforms: {platforms}). Choose a simulator in the toolbar, or add Mac to the target's Supported Destinations in Xcode.";
const CATALYST: &str = "Scheme {scheme} runs on the Mac through Mac Catalyst, which cannot be debugged here yet. Choose a simulator in the toolbar, or debug it in Xcode.";
const IPAD: &str = "Scheme {scheme} does not build for macOS (supported platforms: {platforms}): the Mac can only run it as an iPad app, which cannot be debugged here yet. Choose a simulator in the toolbar, or debug it in Xcode.";
const NO_PROGRAM: &str = "The build left no program at {path}. Check Product Name and Per-configuration Build Products Path in the target's Build Settings in Xcode.";
pub const NO_LLDB_DAP: &str = "lldb-dap was not found. Xcode 16 and newer bring it: install Xcode, then choose it in Settings › Languages & Frameworks › Swift or with: sudo xcode-select -s /Applications/Xcode.app";
const DEVELOPER_MODE: &str = "Developer Mode is off on this Mac, so macOS lets no debugger control a program. Turn it on in Terminal with: sudo DevToolsSecurity -enable";
const REFUSED: &str = "macOS did not let the debugger control {name}. Debug again and allow it in the dialog macOS shows (Developer Tools Access). Without a dialog, your user may not debug on this Mac: an administrator can add it to the _developer group.";
const UNSIGNED: &str = "{name} is not signed, and macOS starts only signed programs. In Xcode, choose Sign to Run Locally under Signing & Capabilities and check that Code Signing Allowed is not No.";
const HARDENED: &str = "{name} has the hardened runtime and no com.apple.security.get-task-allow entitlement, so macOS lets no debugger attach to it. Debug the Debug build configuration, or set Code Signing Inject Base Entitlements to Yes for this one in the target's Build Settings in Xcode.";
const BROKEN: &str = "The signature of {name} is broken: {problem}. A script phase may change the product after it is signed. Clean the build folder (Build › Xcode › Clean Build Folder) and debug again.";
const PRODUCT: &str = "The scheme builds no macOS application or command-line tool";
const DEVICE: &str = "Debugging an app on a physical device is not supported yet";

fn fill(text: &str, values: &[(&str, &str)]) -> String {
    values.iter().fold(text.to_owned(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
}

/// Between the cause and the debugger's own words in what [`explain`] returns.
pub const DEBUGGER_SAID: &str = "\nThe debugger said: ";

/// Why a scheme that cannot be built for the Mac cannot be debugged on My Mac: `settings` are its build settings
/// without a destination.
pub(crate) fn not_for_mac(settings: &str, scheme: &str) -> String {
    let products = crate::xcode::settings::products(settings).unwrap_or_default();
    let app = products.first().unwrap_or(&Value::Null);
    let yes = |key: &str| app[key] == "YES";
    let text = if yes("SUPPORTS_MACCATALYST") {
        CATALYST
    } else if yes("SUPPORTS_MAC_DESIGNED_FOR_IPHONE_IPAD") {
        IPAD
    } else {
        NOT_FOR_MAC
    };
    let platforms = app["SUPPORTED_PLATFORMS"].as_str().unwrap_or_default().trim();
    fill(text, &[("scheme", scheme), ("platforms", platforms)])
}

/// What a tool printed (stdout and stderr) and whether it succeeded; none when it did not run.
pub type Answer = Option<(bool, String)>;

/// Runs `program` in `dir`.
pub fn ask(dir: &Path, program: &str, args: &[&str]) -> Answer {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).current_dir(dir);
    let out = ide_core::process::prepare(&mut cmd).output().ok()?;
    let text = [out.stdout, out.stderr].map(|b| String::from_utf8_lossy(&b).into_owned()).concat();
    Some((out.status.success(), text))
}

/// `error`, with which the debugger failed to launch `program`, with the cause the signature or the system names and
/// what to do about it. Asked only after a failure: the same signature is fine where System Integrity Protection is off.
pub fn explain(program: &MacProgram, error: &str, ask: &dyn Fn(&str, &[&str]) -> Answer) -> String {
    let name = program.name();
    let why = signature_problem(program, &name, ask).or_else(|| {
        let (_, status) = ask("DevToolsSecurity", &["-status"])?;
        status.contains("disabled").then(|| DEVELOPER_MODE.to_owned())
    });
    let refused = ["not allowed", "not permitted", "permission", "denied", "attach failed"];
    let why = why.or_else(|| {
        let error = error.to_lowercase();
        refused.iter().any(|w| error.contains(w)).then(|| fill(REFUSED, &[("name", &name)]))
    });
    match why {
        Some(why) => format!("{why}{DEBUGGER_SAID}{}", error.trim()),
        None => error.to_owned(),
    }
}

fn signature_problem(program: &MacProgram, name: &str, ask: &dyn Fn(&str, &[&str]) -> Answer) -> Option<String> {
    let path = program.signed.to_string_lossy();
    let (signed, details) = ask("codesign", &["-dv", &path])?;
    if !signed {
        return details.contains("not signed at all").then(|| fill(UNSIGNED, &[("name", name)]));
    }
    let flags = details.split_once("flags=").and_then(|(_, rest)| rest.lines().next()).unwrap_or_default();
    let flags = flags.split_once('(').and_then(|(_, rest)| rest.split_once(')')).map_or("", |(flags, _)| flags);
    let flag = |name: &str| flags.split(',').any(|f| f.trim() == name);
    if flag("runtime") {
        let (read, entitlements) = ask("codesign", &["-d", "--entitlements", "-", "--xml", &path])?;
        if read && !allows_debugging(&entitlements) {
            return Some(fill(HARDENED, &[("name", name)]));
        }
    }
    // What the linker signed alone has no resources to verify, and runs.
    if flag("linker-signed") {
        return None;
    }
    let (valid, problem) = ask("codesign", &["--verify", &path])?;
    let problem = problem.trim().lines().next().unwrap_or_default();
    (!valid).then(|| fill(BROKEN, &[("name", name), ("problem", problem)]))
}

/// Whether an entitlements property list has `com.apple.security.get-task-allow` set to true.
fn allows_debugging(entitlements: &str) -> bool {
    entitlements
        .split_once("<key>com.apple.security.get-task-allow</key>")
        .is_some_and(|(_, value)| value.trim_start().starts_with("<true"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(product: &str, more: &str) -> String {
        format!(
            r#"[{{"target": "Kit", "buildSettings": {{"PRODUCT_TYPE": "com.apple.product-type.framework", "PLATFORM_NAME": "macosx"}}}},
                {{"target": "It", "buildSettings": {{"PRODUCT_TYPE": "com.apple.product-type.{product}", "TARGET_BUILD_DIR": "/dd/Debug", {more}}}}}]"#
        )
    }

    #[test]
    fn the_program_and_what_is_signed_come_from_the_build_settings() {
        let params = BTreeMap::from([("arguments".to_owned(), "--name 'two words'".to_owned())]);
        // The executable is not named after the bundle or the scheme.
        let app = settings(
            "application",
            r#""SUPPORTED_PLATFORMS": "macosx", "PLATFORM_NAME": "macosx", "WRAPPER_NAME": "My App.app", "EXECUTABLE_PATH": "My App.app/Contents/MacOS/runner""#,
        );
        let program = program_of(&app, &params).unwrap();
        assert_eq!(program.executable, Path::new("/dd/Debug/My App.app/Contents/MacOS/runner"));
        assert_eq!(program.signed, Path::new("/dd/Debug/My App.app"));
        assert_eq!(program.args, ["--name", "two words"]);

        let tool = settings(
            "tool",
            r#""SUPPORTED_PLATFORMS": "macosx", "PLATFORM_NAME": "macosx", "EXECUTABLE_PATH": "greet""#,
        );
        let program = program_of(&tool, &BTreeMap::new()).unwrap();
        assert_eq!(program.executable, Path::new("/dd/Debug/greet"));
        assert_eq!(program.signed, program.executable);
        assert!(crate::xcode::settings::runs_on_mac(&tool, "SOME-UDID").unwrap());
        let framework = settings("framework", r#""PLATFORM_NAME": "macosx""#);
        assert!(program_of(&framework, &params).unwrap_err().contains("command-line tool"));
    }

    #[test]
    fn a_scheme_that_is_not_for_the_mac_says_what_it_is_and_what_to_do() {
        let ios = |more: &str| {
            not_for_mac(
                &settings("application", &format!(r#""SUPPORTED_PLATFORMS": "iphoneos iphonesimulator"{more}"#)),
                "Phone",
            )
        };
        let plain = ios("");
        assert!(
            plain.starts_with("Scheme Phone does not build for macOS (supported platforms: iphoneos iphonesimulator).")
        );
        assert!(plain.contains("Choose a simulator in the toolbar"), "{plain}");
        assert!(!plain.contains("Catalyst") && !plain.contains("iPad"), "{plain}");
        assert!(ios(r#", "SUPPORTS_MACCATALYST": "YES""#).contains("Mac Catalyst"));
        assert!(ios(r#", "SUPPORTS_MAC_DESIGNED_FOR_IPHONE_IPAD": "YES""#).contains("as an iPad app"));
    }

    const ATTACH: &str = "process exited with status -1 (attach failed (Not allowed to attach to process.))";

    /// `explain` for an app whose tools answer with `details`, `entitlements`, `verify` and `mode`.
    fn explained(details: (bool, &str), entitlements: &str, verify: (bool, &str), mode: &str, error: &str) -> String {
        let app = Path::new("/dd/App.app");
        let program = MacProgram { executable: app.join("Contents/MacOS/App"), signed: app.into(), args: vec![] };
        explain(&program, error, &|tool, args| {
            let (ok, text) = match (tool, args) {
                ("codesign", ["-dv", "/dd/App.app"]) => details,
                ("codesign", ["-d", "--entitlements", "-", "--xml", "/dd/App.app"]) => (true, entitlements),
                ("codesign", ["--verify", "/dd/App.app"]) => verify,
                ("DevToolsSecurity", ["-status"]) => (true, mode),
                other => panic!("{other:?}"),
            };
            Some((ok, text.to_owned()))
        })
    }

    #[test]
    fn a_refused_launch_names_the_cause_and_what_to_do() {
        const ON: &str = "Developer mode is currently enabled.\n";
        const ALLOWED: &str = "<dict><key>com.apple.security.get-task-allow</key>\n\t<true/></dict>";
        const DENIED: &str = "<dict><key>com.apple.security.get-task-allow</key><false/></dict>";
        let hardened = (true, "Identifier=dev.App\nCodeDirectory v=20500 size=7 flags=0x10000(runtime) hashes=1+7\n");
        let plain = (true, "CodeDirectory v=20400 size=7 flags=0x2(adhoc) hashes=1+7\n");
        let valid = (true, "");
        for entitlements in ["", DENIED] {
            let text = explained(hardened, entitlements, valid, ON, ATTACH);
            assert!(text.contains("hardened runtime") && text.contains("get-task-allow"), "{text}");
            assert!(text.contains("Inject Base Entitlements") && text.contains(ATTACH), "{text}");
        }
        let unsigned = (false, "/dd/App.app: code object is not signed at all\n");
        assert!(explained(unsigned, "", valid, ON, ATTACH).starts_with("App.app is not signed"));
        let broken = (false, "/dd/App.app: a sealed resource is missing or invalid\nfile added: x\n");
        let text = explained(plain, "", broken, ON, "process launch failed");
        assert!(text.contains("is broken: /dd/App.app: a sealed resource is missing or invalid."), "{text}");
        let off = explained(hardened, ALLOWED, valid, "Developer mode is currently disabled.\n", ATTACH);
        assert!(off.contains("sudo DevToolsSecurity -enable"), "{off}");
        let asked = explained(hardened, ALLOWED, valid, ON, ATTACH);
        assert!(asked.contains("Developer Tools Access") && asked.contains("_developer"), "{asked}");
        // Nothing is wrong with the signature or the system: the debugger's own words stay as they are.
        assert_eq!(explained(plain, "", valid, ON, "lldb-dap crashed"), "lldb-dap crashed");
        // A linker's signature covers no bundle, which is no reason a launch fails.
        let linked = (true, "CodeDirectory v=20400 size=7 flags=0x20002(adhoc,linker-signed) hashes=1+7\n");
        assert_eq!(explained(linked, "", broken, ON, "lldb-dap crashed"), "lldb-dap crashed");
    }

    /// `prepare` of a Debug and a Run, and `program`, with stand-in Xcode tools on the project's `PATH`.
    #[cfg(unix)]
    #[test]
    fn debug_on_the_mac_only_builds_and_then_names_the_built_program() {
        use crate::xcode::{MAC, SIMULATOR_PARAM};
        crate::xcode::allow_any_host();
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        // A project of its own: the tools are found on its `PATH`.
        std::fs::create_dir(root.join(".git")).unwrap();
        let bin = root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let built = root.join("dd/Debug/It.app/Contents/MacOS/runner");
        let platforms = root.join("platforms");
        std::fs::write(&platforms, "macosx").unwrap();
        let script = |name: &str, body: &str| {
            ide_core::script::write_executable_script(&bin.join(name), format!("#!/bin/sh\n{body}"));
        };
        script(
            "xcodebuild",
            &format!(
                "echo \"$*\" >> '{log}'\n\
                 case \"$*\" in\n\
                 *-showBuildSettings*) printf '[{{\"buildSettings\": {{\"PRODUCT_TYPE\": \"com.apple.product-type.application\", \
                 \"SUPPORTED_PLATFORMS\": \"%s\", \"PLATFORM_NAME\": \"macosx\", \"TARGET_BUILD_DIR\": \"{dir}\", \
                 \"WRAPPER_NAME\": \"It.app\", \"EXECUTABLE_PATH\": \"It.app/Contents/MacOS/runner\"}}}}]' \"$(cat '{platforms}')\" ;;\n\
                 *) mkdir -p '{exe_dir}' && printf '#!/bin/sh\\ntouch \"{root}/ran\"\\n' > '{exe}' && chmod +x '{exe}' ;;\n\
                 esac\n",
                log = root.join("log").display(),
                dir = root.join("dd/Debug").display(),
                platforms = platforms.display(),
                exe_dir = built.parent().unwrap().display(),
                exe = built.display(),
                root = root.display(),
            ),
        );
        script("xcrun", "echo '{}'\n");
        let path = std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
        ide_core::project_env::set(&root, vec![("PATH".into(), Some(path.clone()))]);

        let config = |scheme: &str, wait: bool| {
            let mut c = crate::RunConfig {
                id: "xcode:run:It".into(),
                name: "It".into(),
                kind: "xcode".into(),
                command: "xcodebuild".into(),
                args: vec![],
                cwd: None,
                env: BTreeMap::from([("MODE".into(), "test".into())]),
                detected: true,
                is_test: false,
                debug_adapter: Some("lldb-dap".into()),
                allow_parallel: false,
                extras: Default::default(),
            };
            let set =
                [("container", "It.xcodeproj"), ("scheme", scheme), (SIMULATOR_PARAM, MAC), ("arguments", "-v 'a b'")];
            c.extras.params.extend(set.map(|(k, v)| (k.to_owned(), v.to_owned())));
            if wait {
                c.extras.params.insert(WAIT_FOR_DEBUGGER_PARAM.into(), "true".into());
            }
            c
        };
        let start = |c: &crate::RunConfig| {
            let status =
                std::process::Command::new(&c.command).args(&c.args).current_dir(&root).env("PATH", &path).status();
            assert!(status.unwrap().success());
        };

        let mut debug = config("It", true);
        // Before the build there is nothing to launch.
        assert!(program(&root, &debug.extras.params).unwrap_err().message.contains("left no program at"));
        crate::xcode::prepare(&root, &mut debug, &|_| {}).unwrap();
        start(&debug);
        assert!(!root.join("ran").exists(), "the build of a Debug must not start the app");
        let log = std::fs::read_to_string(root.join("log")).unwrap();
        assert_eq!(log.lines().last().unwrap(), "-project It.xcodeproj -scheme It -destination platform=macOS build");
        assert!(debug.extras.display.as_deref().unwrap().ends_with("build → debug runner"));
        assert_eq!(debug.env["MODE"], "test", "Run and Debug build with the same environment");
        let found = program(&root, &debug.extras.params).unwrap().unwrap();
        assert_eq!(found.executable, built);
        assert_eq!(found.signed, root.join("dd/Debug/It.app"));
        assert_eq!(found.args, ["-v", "a b"]);

        let mut run = config("It", false);
        crate::xcode::prepare(&root, &mut run, &|_| {}).unwrap();
        start(&run);
        assert!(root.join("ran").exists(), "a Run starts the app");

        std::fs::write(&platforms, "iphoneos iphonesimulator").unwrap();
        let refused = crate::xcode::prepare(&root, &mut config("Phone", true), &|_| {}).unwrap_err();
        assert!(refused.message.starts_with("Scheme Phone does not build for macOS"), "{}", refused.message);
    }
}
