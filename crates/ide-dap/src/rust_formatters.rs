//! lldb-dap shows a Rust `Vec` as its `RawVec` fields. The toolchain ships the formatters `rust-lldb` loads
//! (`lib/rustlib/etc/lldb_lookup.py`, and `lldb_commands` before Rust 1.98): with them a `Vec<String>` reads
//! `size=2` with `[0] = "a"` rows, a `HashMap` lists its entries, and `Option`/`Result` show their variant.
//! CodeLLDB loads them itself (`sourceLanguages: ["rust"]`).
//!
//! A toolchain's formatters can call LLDB API newer than the lldb-dap at hand (Rust 1.97 needs LLDB 19's
//! `SBValue.GetSyntheticValue`): they are loaded only when every `Get…` method they call exists in that LLDB, and
//! otherwise values stay raw instead of printing Python errors.

use crate::adapter::find_binary;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The lldb category the formatters register in; `type category disable Rust` shows raw values.
pub const CATEGORY: &str = "Rust";

/// The lldb-dap `initCommands` that load the formatters of the toolchain cargo builds with (`+toolchain` as cargo's
/// first argument, else the one `rustc` in `cwd` resolves to), or nothing when it ships none.
pub async fn init_commands(cwd: &Path, toolchain: Option<&str>) -> Option<Vec<String>> {
    let rustc = find_binary("cargo", cwd)
        .and_then(|cargo| Some(cargo.parent()?.join(if cfg!(windows) { "rustc.exe" } else { "rustc" })))
        .filter(|p| p.is_file())
        .or_else(|| find_binary("rustc", cwd))?;
    let mut command = tokio::process::Command::new(rustc);
    // A stalled rustc wrapper goes when the timeout drops the probe.
    command
        .args(toolchain)
        .args(["--print", "sysroot"])
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(10), command.output()).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    let etc = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()).join("lib/rustlib/etc");
    commands(&etc)
}

/// The commands for the formatter files in `etc`, as one guarded `script` line.
fn commands(etc: &Path) -> Option<Vec<String>> {
    let lookup = etc.join("lldb_lookup.py");
    let lookup_text = std::fs::read_to_string(&lookup).ok()?;
    let providers = std::fs::read_to_string(etc.join("lldb_providers.py")).unwrap_or_default();
    let mut lldb = vec![format!("command script import \"{}\"", lookup.display())];
    let source = etc.join("lldb_commands");
    if source.is_file() {
        lldb.push(format!("command source -s 1 \"{}\"", source.display()));
    }
    let calls = api_calls(&format!("{lookup_text}\n{providers}"));
    let run: Vec<String> = lldb.iter().map(|c| format!("lldb.debugger.HandleCommand({})", py_string(c))).collect();
    let line = format!(
        "script if all(any(hasattr(getattr(lldb, c), n) for c in dir(lldb) if c.startswith('SB')) for n in [{}]): {}",
        calls.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(", "),
        run.join("; ")
    );
    Some(vec![line])
}

/// The `Get…` methods the formatter scripts call (`.GetSyntheticValue(`).
fn api_calls(text: &str) -> Vec<String> {
    let mut out: Vec<String> = text
        .match_indices(".Get")
        .filter_map(|(i, _)| {
            let name: String = text[i + 1..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            text[i + 1 + name.len()..].starts_with('(').then_some(name)
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

fn py_string(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scripts_calls_are_listed_once() {
        let text = "x = v.GetSyntheticValue()\ny = v.GetSyntheticValue().GetValueAsAddress()\nself.GetFoo\n";
        assert_eq!(api_calls(text), ["GetSyntheticValue", "GetValueAsAddress"]);
    }

    #[test]
    fn one_guarded_line_imports_the_lookup_and_sources_the_old_commands() {
        let etc = std::env::temp_dir().join(format!("rust-formatters-{}", std::process::id()));
        std::fs::create_dir_all(&etc).unwrap();
        assert!(commands(&etc).is_none(), "no formatters, no commands");
        std::fs::write(etc.join("lldb_lookup.py"), "def f(v):\n    return v.GetSyntheticValue()\n").unwrap();
        let line = commands(&etc).unwrap().remove(0);
        assert!(line.starts_with("script if all("), "{line}");
        assert!(line.contains("for n in ['GetSyntheticValue']"), "{line}");
        let import = format!(
            "lldb.debugger.HandleCommand('command script import \"{}\"')",
            etc.join("lldb_lookup.py").display()
        );
        assert!(line.ends_with(&import), "{line}");
        std::fs::write(etc.join("lldb_commands"), "type synthetic add -l lldb_lookup.synthetic_lookup -x \".*\"\n")
            .unwrap();
        let line = commands(&etc).unwrap().remove(0);
        assert!(line.contains(&format!(
            "; lldb.debugger.HandleCommand('command source -s 1 \"{}\"')",
            etc.join("lldb_commands").display()
        )));
        std::fs::remove_dir_all(&etc).ok();
    }
}
