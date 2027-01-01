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
testenv/build-tests.sh      # build the test binaries on this machine
testenv/run.sh python       # build the image if needed and run the suite
testenv/run.sh jvm -E 'test(gradle)'
```

- `suites/<suite>.tests` lists the tests, `suites/<suite>.env` their variables, `suites/<suite>.setup.sh` what starts
  once in the container. A new ignored test belongs in one of the lists, or in
  `suites/not-run.txt` with the reason why nothing runs it; `crates/ide-core/tests/ignored_tests.rs` checks that.
- Results: `target/testenv/results/<suite>/*.xml` (JUnit), and `skips.jsonl` with the tests that passed without testing
  because something is missing in the image; `run.sh` prints them at the end.
- The tests at once follow the machine's CPUs and memory; `TESTENV_THREADS` sets another number.
