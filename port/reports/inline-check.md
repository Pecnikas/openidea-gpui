# Issue 107: the cells that were still empty (1 January)

Done by a separate session on screen with the release build of main `77230da8e1` on Linux.

| Item | Result |
|---|---|
| Go, Inline on a local variable | **fault**: the use is replaced, `sum := a + b` stays, `go build` says "declared and not used: sum" |
| Rust, Inline on a function or method | **fault**: `next(y) * 3` becomes `y + 1 * 3`; it compiles but gives another value |
| Kotlin, Push Members Down | not supported by kotlin-lsp, the app says so |
| Java, Inline on a method called from another class | works, except for a method that reads a private field: jdtls returns no edit and no reason, the app says "nothing to change" |
| Compiling one result of each kind | everything compiles except the Go inline |

gopls 0.24.0, rust-analyzer 1.100.1 and jdtls 1.63 give the same answers without the app.

| Language | Variable | Constant | Method or function | Inline variable | Inline method or function |
|---|---|---|---|---|---|
| Java (Maven) | compiles | compiles | compiles | compiles | compiles |
| Kotlin (Gradle) | compiles | not offered | not offered | compiles | not offered |
| Rust (cargo) | compiles | compiles | compiles | compiles | compiles, wrong brackets |
| Go (go build) | compiles | compiles | compiles | does not compile | compiles |

The faults are being fixed on branch `fix/inline-results`.
