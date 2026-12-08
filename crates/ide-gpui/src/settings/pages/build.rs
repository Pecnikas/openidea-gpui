//! Build, Execution, Deployment (web: `pages/execution.tsx`, `pages/toolchains.tsx`): SDKs,
//! Build, Console, Debugger (Data Views, Stepping, HotSwap) and Run.

use super::sdk_picker;
use crate::settings::{Opt, PageSpec, Section, groups};
use ide_sdk::SdkKind;

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("build.sdks", groups::BUILD, "SDKs")
            .order(0)
            .keywords(&["jdk", "toolchain", "go sdk", "rust toolchain", "add jdk", "platform settings"])
            .section(Section::new(
                "JDKs",
                vec![
                    Opt::list("languages.java.addedJdks", "JDKs added from disk")
                        .hint("Comma-separated JDK homes listed with the detected ones in every JDK picker."),
                    sdk_picker("Detected JDKs", SdkKind::Jdk, "languages.java.jdk", "Auto (per module)"),
                ],
            ))
            .section(Section::new(
                "Toolchains",
                vec![
                    sdk_picker("Go SDK", SdkKind::Go, "languages.go.goroot", "Default (go on PATH)"),
                    sdk_picker("Rust toolchain", SdkKind::Rust, "languages.rust.toolchain", "Default (rustup / PATH)"),
                ],
            )),
        PageSpec::new("build.console", groups::BUILD, "Console").order(30).keywords(&["output", "encoding"]).section(
            Section::plain(vec![
                Opt::text("console.encoding", "Default encoding").hint("Of the output of run processes; empty: UTF-8."),
            ]),
        ),
        PageSpec::new("build.debugger", groups::BUILD, "Debugger")
            .order(40)
            .keywords(&["gdb", "lldb", "native debugger"])
            .section(Section::new(
                "C/C++",
                vec![
                    Opt::text("debugger.cpp.gdbExecutable", "GDB executable").hint("Empty: gdb on PATH."),
                    Opt::text("debugger.cpp.lldbDapExecutable", "lldb-dap executable").hint("Empty: lldb-dap on PATH."),
                ],
            )),
        PageSpec::new("build.run", groups::BUILD, "Run/Debug")
            .order(50)
            .keywords(&["terminate", "stop", "run configurations"])
            .section(Section::plain(vec![
                Opt::int("run.terminationTimeoutMs", "Termination timeout (ms)", 0, 600_000)
                    .hint("Stop waits this long after asking the process to quit before killing it."),
            ])),
    ]
}
