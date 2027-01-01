//! .NET configurations.

use super::*;

/// The command line of a .NET project's params (`dotnetCommand` in `dotnetTypes.ts`).
fn dotnet_line(q: &Params) -> Line {
    let executable = p(q, "executable");
    let mut args: Vec<String> = Vec::new();
    if p(q, "watch") == "true" {
        // Without it, an edit hot reload can't apply stops to ask before restarting.
        args.extend(["watch".into(), "--non-interactive".into()]);
    }
    args.extend(["run".into(), "--project".into(), p(q, "project").trim().to_owned()]);
    for (flag, key) in [("--framework", "framework"), ("--configuration", "configuration")] {
        if !p(q, key).trim().is_empty() {
            args.extend([flag.into(), p(q, key).trim().to_owned()]);
        }
    }
    match p(q, "launchProfile").trim() {
        "" => args.push("--no-launch-profile".into()),
        profile => args.extend(["--launch-profile".into(), profile.to_owned()]),
    }
    let program = words(q, "programArgs");
    if !program.is_empty() {
        args.push("--".into());
        args.extend(program);
    }
    line(if executable.is_empty() { "dotnet" } else { executable }, args)
}

/// The fields of a `dotnet run` command line, `None` when it uses anything the form can't show.
pub(super) fn dotnet_params(c: &RunConfig) -> Option<Params> {
    if name_of(&c.command) != "dotnet" {
        return None;
    }
    let mut args = c.args.iter().map(String::as_str).peekable();
    let mut q = params(&[("project", String::new())]);
    if args.next_if_eq(&"watch").is_some() {
        q.insert("watch".into(), "true".into());
        args.next_if_eq(&"--non-interactive");
    }
    args.next_if_eq(&"run")?;
    while let Some(arg) = args.next() {
        let key = match arg {
            "--" => {
                let rest: Vec<String> = args.map(str::to_owned).collect();
                q.insert("programArgs".into(), join_args(&rest));
                break;
            }
            "--no-launch-profile" => continue,
            "--project" => "project",
            "--framework" => "framework",
            "--configuration" => "configuration",
            "--launch-profile" => "launchProfile",
            _ => return None,
        };
        q.insert(key.into(), args.next()?.to_owned());
    }
    if c.command != "dotnet" {
        q.insert("executable".into(), c.command.clone());
    }
    Some(q)
}

/// The program arguments of a resolved .NET configuration: its own, else its launch profile's.
pub fn dotnet_program_args(params: &Params) -> Vec<String> {
    let key = if p(params, "programArgs").trim().is_empty() { "profileArgs" } else { "programArgs" };
    words(params, key)
}

/// The command line that starts a resolved .NET configuration (`run_dotnet_resolve`). The profile is applied already, so
/// environment and working directory edits also count on older SDKs.
pub fn dotnet_resolved(mut config: RunConfig) -> RunConfig {
    let mut q = config.extras.params.clone();
    q.remove("launchProfile");
    q.remove("programArgs");
    let mut args = dotnet_line(&q).args;
    let program = dotnet_program_args(&config.extras.params);
    if !program.is_empty() {
        args.push("--".into());
        args.extend(program);
    }
    config.args = args;
    // With a piped stdin, dotnet watch outlives Stop's interrupt once an ASP.NET Core app has shut down.
    if p(&q, "watch") == "true" && config.extras.stdin_file.is_none() {
        config.extras.emulate_terminal = true;
    }
    config
}

pub(super) static DOTNET: Type = Type {
    id: "dotnet",
    label: ".NET Project",
    owns_cwd: false,
    defaults: &[],
    fields: &[
        req("project", ".NET project"),
        f("framework", "Target framework"),
        f("launchProfile", "Launch profile"),
        f("programArgs", "Program arguments"),
        check("watch", "Run with dotnet watch"),
    ],
    line: dotnet_line,
    from: dotnet_params,
};
