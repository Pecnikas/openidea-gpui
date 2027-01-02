//! Debug of an Xcode scheme on the Mac: its build is over, the debugger launches the product.
use super::*;
use ide_core::IdeError;
use ide_core::error::ErrorKind;
use ide_run::RunConfig;
use ide_run::xcode_mac::{self, MacProgram};
use serde_json::json;
use std::collections::BTreeMap;

/// Starts a session of what the build of `config` (`kind = "xcode"`) left for the Mac. None: the scheme runs on a
/// simulator or a device. A launch macOS refused says why and what to do ([`xcode_mac::explain`]).
#[command(trust = trusted)]
pub async fn debug_start_xcode_mac(host: &Host, window: &str, config: RunConfig) -> IdeResult<Option<DebugSessionId>> {
    let project = host.project(window)?;
    let root = project.root.clone();
    let dir = root.join(config.cwd.as_deref().unwrap_or(Path::new("")));
    let at = dir.clone();
    let settings = project.settings.effective();
    let found = host
        .blocking(move || {
            let Some(program) = xcode_mac::program(&at, &config.extras.params)? else { return Ok(None) };
            if native_debugger_command(&root, &settings.debugger.cpp, "lldb-dap").is_none()
                && ide_sdk::apply::tool_command(&at, &settings, "lldb-dap").is_none()
                && ide_dap::adapter::resolve_binary("lldb-dap", &at).is_none()
            {
                return Err(IdeError::unavailable(xcode_mac::NO_LLDB_DAP));
            }
            let mut env = ide_run::env_file_vars(&root, &config)?;
            env.extend(config.env);
            let launch = launch(config.name, &at, env, &program);
            Ok(Some((program, launch)))
        })
        .await?;
    let Some((program, launch)) = found else { return Ok(None) };
    match debug_start(host, window, launch).await {
        Ok(id) => Ok(Some(id)),
        // An adapter that is missing or crashed says nothing about the program.
        Err(e) if e.kind == ErrorKind::Cancelled || e.message.starts_with("debug adapter `") => Err(e),
        Err(e) => {
            let explained = host
                .blocking(move || {
                    let ask = |tool: &str, args: &[&str]| xcode_mac::ask(&dir, tool, args);
                    Ok(xcode_mac::explain(&program, &e.message, &ask))
                })
                .await?;
            Err(IdeError::new(ErrorKind::Unavailable, explained))
        }
    }
}

fn launch(name: String, cwd: &Path, mut env: BTreeMap<String, String>, program: &MacProgram) -> LaunchConfig {
    // Foundation buffers the output of a program that writes to no terminal; Xcode sets this too.
    env.entry("NSUnbufferedIO".to_owned()).or_insert_with(|| "YES".to_owned());
    let variables: Vec<String> = env.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let extra = json!({
        // Older lldb-dap versions take the environment only as a list.
        "env": variables,
        "sourceMap": SOURCE_MAP.map(|(from, to)| [from, to]),
        // Stop sends SIGTERM. LLDB would hold the program on it until it is killed 10 s later.
        "initCommands": ["?process handle SIGTERM --pass true --stop false --notify false"],
    });
    LaunchConfig {
        name,
        adapter: "lldb-dap".into(),
        request: "launch".into(),
        program: Some(ide_core::ipc_path::to_ipc(&program.executable)),
        args: program.args.clone(),
        cwd: Some(cwd.to_path_buf().into()),
        env,
        extra_json: Some(extra.to_string()),
    }
}

/// Xcode names the sources of a project under these folders without `/private` in its debug information.
pub const SOURCE_MAP: [(&str, &str); 3] =
    [("/tmp", "/private/tmp"), ("/var", "/private/var"), ("/etc", "/private/etc")];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_is_launched_with_the_configurations_arguments_environment_and_folder() {
        let program = MacProgram {
            executable: "/dd/Debug/It.app/Contents/MacOS/runner".into(),
            signed: "/dd/Debug/It.app".into(),
            args: vec!["--name".into(), "two words".into()],
        };
        let env = BTreeMap::from([("GREETING".to_owned(), "a=b".to_owned())]);
        let config = launch("It".into(), Path::new("/private/tmp/It"), env, &program);
        assert_eq!((config.adapter.as_str(), config.request.as_str()), ("lldb-dap", "launch"));
        let args = launch_arguments(&config).unwrap();
        assert_eq!(args["program"], "/dd/Debug/It.app/Contents/MacOS/runner");
        assert_eq!(args["args"], json!(["--name", "two words"]));
        assert_eq!(args["cwd"], "/private/tmp/It");
        assert_eq!(args["env"], json!(["GREETING=a=b", "NSUnbufferedIO=YES"]));
        assert_eq!(
            args["sourceMap"],
            json!([["/tmp", "/private/tmp"], ["/var", "/private/var"], ["/etc", "/private/etc"]])
        );
        assert!(args["initCommands"].to_string().contains("SIGTERM"), "{args}");
    }
}
