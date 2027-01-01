# Containers for the tests that need real tools

The `#[ignore]`d tests need language servers, debuggers, SDKs or databases. Each suite has one image with all of its
tools, and its tests share one container.

| Suite | What it has |
| --- | --- |
| `python` | rope, pylsp, pytest, debugpy, Jupyter, basedpyright, ruff, black, uv |
| `web` | Node, vtsls, typescript, ESLint, Svelte, Vue, Angular, js-debug, prettier, fish |
| `jvm` | JDK 21 and 25, Gradle, Maven, jdtls, kotlin-lsp, async-profiler |
| `native` | clangd, lldb-dap, gdb, CMake, Go with gopls, Rust with rust-analyzer, Swift |
| `misc` | .NET, Ruby, PHP, R, Godot, Zig, Elixir, Dart |
| `services` | sshd, Podman, a keyring, the Docker CLI; databases from `compose.yml` |

```bash
testenv/build-tests.sh python   # build the test binaries of the suite on this machine (no name: of every suite)
testenv/run.sh python           # build the image if needed and run the suite
testenv/run.sh jvm -E 'test(gradle)'
```

- `suites/<suite>.tests` lists the tests, `suites/<suite>.env` their variables, `suites/<suite>.setup.sh` what starts
  once in the container. A new ignored test belongs in one of the lists.
- Results: `target/testenv/results/<suite>/*.xml` (JUnit).
- The tests at once follow the machine's CPUs and memory; `TESTENV_THREADS` sets another number.
