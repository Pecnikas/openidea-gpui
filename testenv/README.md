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
| `services` | sshd, Podman, a keyring, the Docker CLI; PostgreSQL with PgBouncer, MySQL, SQL Server, Oracle, ClickHouse and MongoDB from `compose.yml` |

```bash
testenv/build-tests.sh python   # build the suite's test binaries on this machine; without a name, those of all suites
testenv/run.sh python           # build the image if needed and run the suite
testenv/run.sh jvm -E 'test(gradle)'   # only these tests of the suite
```

The scripts need bash 4.4 or later (macOS has 3.2: `brew install bash`), Docker, cargo-nextest and jq.

- `suites/<suite>.tests` lists the tests, `suites/<suite>.env` their variables, `suites/<suite>.setup.sh` what starts
  once in the container. A new ignored test belongs in one of the lists, where the name `*` stands for all tests of a
  target, or in `suites/not-run.txt` with the reason why nothing runs it; `crates/ide-core/tests/ignored_tests.rs` checks that.
- A test that is not ignored and skips itself where a program is missing may stand in a list too, when the suite has that
  program and the runners of `ci.yml` do not.
- Results: `target/testenv/results/<suite>/*.xml` (JUnit), and `skips.jsonl` with the tests that passed without testing
  because something is missing in the image; `run.sh` prints them at the end.
- `.github/workflows/nightly-suites.yml` runs the suites that its `SUITES` names every night, and any suite by hand.
- The tests at once follow the machine's CPUs and memory; `TESTENV_THREADS` sets another number.
- An image is built once. `jvm` takes up to an hour the first time, most of it waiting for Maven Central, which
  answers 429 (Too Many Requests) to an address that downloads a lot.
- After a change in `testenv/install` run `docker rmi testenv:<suite>`: the next run builds the image anew. `run.sh`
  only looks whether there is one.
