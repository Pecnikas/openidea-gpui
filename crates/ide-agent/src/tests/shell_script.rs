use crate::conversation::shell_script::shell_script;
use crate::task::requests::permission_title;
use serde_json::json;

#[test]
fn permission_uses_its_own_command_payload() {
    let command = "python3 -c 'import pathlib\npathlib.Path(\"a.txt\").touch()'";
    let mut request = json!({"toolCall": {"toolCallId": "write", "kind": "execute",
        "title": "Run List .", "rawInput": {"command": command}}});
    assert_eq!(permission_title(&request), format!("Run {command}"));
    request["toolCall"]["title"] = json!("Allow network access to example.com");
    assert_eq!(permission_title(&request), "Allow network access to example.com");
    request["toolCall"].as_object_mut().unwrap().remove("title");
    request["toolCall"].as_object_mut().unwrap().remove("rawInput");
    request["toolCall"]["content"] = json!([{ "type": "content", "content": {"type": "text", "text": command}}]);
    assert_eq!(permission_title(&request), format!("Run {command}"));
}

#[test]
fn permission_shows_the_script_inside_a_shell_wrapper() {
    let wrapped = r#"/bin/zsh -lc "python3 -c 'import pathlib\np = pathlib.Path(\"a.txt\")'""#;
    let request = json!({"toolCall": {"toolCallId": "write", "kind": "execute",
        "title": "Run python3", "rawInput": {"command": wrapped}}});
    assert_eq!(permission_title(&request), "Run python3 -c 'import pathlib\\np = pathlib.Path(\"a.txt\")'");
}

#[test]
fn permission_shows_the_script_inside_a_powershell_wrapper() {
    let wrapped = r#""C:\Program Files\PowerShell\7\pwsh.exe" -NoProfile -Command 'git status --short'"#;
    let request = json!({"toolCall": {"toolCallId": "write", "kind": "execute",
        "title": "Run git status", "rawInput": {"command": wrapped}}});
    assert_eq!(permission_title(&request), "Run git status --short");
}

/// The script of a PowerShell line, with the path and flags Codex puts before `-Command`.
#[test]
fn shell_script_unwraps_powershell_commands() {
    let script = shell_script;
    assert_eq!(
        script(r#""C:\Program Files\PowerShell\7\pwsh.exe" -Command 'git status --short'"#).as_deref(),
        Some("git status --short")
    );
    assert_eq!(
        script(
            r#""C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -c "rg --files -g AGENTS.md -g '*.md'""#
        )
        .as_deref(),
        Some("rg --files -g AGENTS.md -g '*.md'")
    );
    // An unquoted absolute path with spaces, up to `.exe`.
    assert_eq!(
        script(r#"C:\Program Files\PowerShell\7\pwsh.exe -NoProfile -Command 'Get-Content C:\repo\notes.txt'"#)
            .as_deref(),
        Some(r#"Get-Content C:\repo\notes.txt"#)
    );
    // One quote kind inside the other; `\"` and `""` are one quote in a double-quoted script.
    assert_eq!(script(r#"pwsh -Command 'Write-Output "hi there"'"#).as_deref(), Some(r#"Write-Output "hi there""#));
    assert_eq!(script(r#"pwsh -Command "Write-Output \"hi there\"""#).as_deref(), Some(r#"Write-Output "hi there""#));
    assert_eq!(script(r#"pwsh -Command "echo ""hi there""""#).as_deref(), Some(r#"echo "hi there""#));
    assert_eq!(script(r#"pwsh -Command 'echo ''hi'''"#).as_deref(), Some("echo 'hi'"));
    // A flag's value is not the script, and a quoted value stays whole.
    assert_eq!(
        script(r#"pwsh.exe -WorkingDirectory "C:\my repo" -Command 'git status'"#).as_deref(),
        Some("git status")
    );
    assert_eq!(script("pwsh -command 'git diff'").as_deref(), Some("git diff"));
}

#[test]
fn shell_script_leaves_other_commands_alone() {
    for command in [
        "python3 -c 'print(1)'",
        "git status --short",
        "pwsh -File script.ps1",
        "pwsh -EncodedCommand ZQBjAGgAbwA=",
        "pwsh -Command Get-ChildItem",
        "pwsh -Command 'git status' -NoProfile",
        "pwsh -Command 'git status' && git diff",
        "powershell.exe -NoProfile",
        r#"echo C:\Program Files\PowerShell\7\pwsh.exe -Command 'git status'"#,
        r#"echo "C:\Program Files\PowerShell\7\pwsh.exe" -Command 'git status'"#,
    ] {
        assert_eq!(shell_script(command), None, "{command}");
    }
    // POSIX wrappers keep unwrapping as before.
    assert_eq!(shell_script("sh -lc 'ls -la'").as_deref(), Some("ls -la"));
    assert_eq!(shell_script(r#"/bin/zsh -lc "echo \"hi\"""#).as_deref(), Some(r#"echo "hi""#));
    assert_eq!(shell_script("bash -lc 'echo '\\''hi'\\'''").as_deref(), Some("echo 'hi'"));
    assert_eq!(shell_script("/bin/zsh -lc ls"), None);
}
