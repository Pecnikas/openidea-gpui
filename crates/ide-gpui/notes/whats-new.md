## 0.5.0

### Configuration files without language servers, and toolkits for Kotlin, Go and Rust

- JSON, YAML, TOML, XML, Protocol Buffers, Dockerfiles, Compose, Makefiles, HOCON, nginx, systemd, justfiles, GraphQL, `.gitignore` and `requirements.txt`: errors, completion and navigation come from the IDE itself. It loads them with the first such file.
- Markdown: links and headings are checked, complete and follow a rename.
- Kotlin: Ktor routes and `application.conf`, jOOQ classes and their migrations, Koin, coroutines, version catalogs.
- Go: SQL in strings, go-jet, templ, and Related Symbol between `.proto` files, services and mocks.
- Rust: Axum routes, Tokio, Diesel, sqlx and GPUI with hot reload.
- The language servers these files needed are off by default. Turn them back on in Settings > Languages & Frameworks > Language Servers.

## 0.4.0

### Quick fixes without a server, new debugging targets and steadier dialogs

- Inspections with quick fixes that work from the text for Python, Java, PHP, JavaScript, HTML, YAML and build files. More Alt+Enter actions.
- Emmet with Tab, and inline suggestions of plugins and language servers at the caret. Both can be turned off in Settings > Editor.
- Django and Jinja: templates, URLs and settings complete and lead to their declaration.
- Android: previews, a build variant chooser, Build APK and App Bundle. Xcode: Debug on My Mac.
- HTTP client: gRPC and responses shown while they arrive. Database: MongoDB and SQL formatting.
- Review an agent's edits in the editor, change by change (off by default).
- Every question has Cancel first and its main button at the right. Enter does not confirm one that deletes something or gives trust.
- Compiled and minified files nest under their source in the Project view, and saving cleans trailing spaces of the lines you changed.

## 0.3.0

### More languages, remote windows and a new Agent window

- PHP, .NET and Unity projects, with runs, tests and debugging. New: Odin, WGSL, Assembly, ArkTS, Gleam and CFML.
- Open a folder over SSH or a project in its dev container in a full IDE window.
- Agent conversations show edits, plans and what each turn changed. Agent Setup installs the agents' command-line tools.
- A staging area in the Commit window, branch colours in the Git Log, GitHub Issues.
- Maven tool window, Unit Tests window for .NET, HTTP Endpoints window, npm Scripts window.
- Plugins can add tool windows, settings pages, run configurations and editor decorations.
- The interface is available in Russian (Settings > Language and Region).

## 0.2.0

### More languages and tools

- Python, TypeScript, YAML, Ruby, Swift packages and C/C++ (CMake, Make and Meson), with runs, tests and debugging.
- Deeper Rust, Go, Kotlin and Gradle support: test gutters, build tool windows and more debugger features.
- Git and GitHub: remotes, tags, annotate, worktrees, patches, rebase plans, pull requests. GitLab merge requests, pipelines and snippets.
- A Settings window with search and Global and This project scopes.
- New themes, Vim mode, rainbow brackets, scratch files, the HTTP client, database, Docker and MCP tools.
- Mobile: Logcat, Android emulators and the iOS Simulator log.
- A Linux x86_64 build alongside the macOS one.

## 0.1.1

### OpenIDEA GPUI has its own name

- The Welcome screen, the window titles and the macOS app menu say OpenIDEA GPUI.
- Settings and data move to their own folder (`io.github.pecnikas.openidea-gpui`). On the first start the folder of 0.1.0 is renamed; the folder of the upstream desktop app is never touched.
- Python tool environments that pointed at the old folder are set up again when needed.

## 0.1.0

### The first standalone build

- A native front end drawn with GPUI for the OpenIDEA backend: editor, project tree, Git, run and debug, terminal and search.
- Rust, Go, Kotlin and Java, including Gradle multi-module projects.
- Several project windows in one process, and recovery of unsaved files after a crash.
