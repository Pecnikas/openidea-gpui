# Changelog

Each release's section here becomes its notes on the GitHub Releases page (`.github/workflows/release.yml` takes the section whose heading names the tag's version). Versions are those of the workspace in `Cargo.toml`.

## [Unreleased]

Dart and Flutter, iOS tools, browser and device UI tests, and SQL in strings of more languages.

### Dart and Flutter

- Run icons on `main`, `group` and tests: `dart test`, `flutter test`, integration tests on a device and Patrol, chosen by the file and its `pubspec.yaml`. Results show as a test tree with Rerun Failed Tests, and Debug works on tests.
- Live templates for widgets and tests.

### Web

- Playwright: every test shows in the tree as it ends, with its line, its failure and the paths of its screenshots, video and trace. Your reporters are kept. A test or suite runs from its icon by its name.
- Cypress: run icons, results as a test tree, and Rerun Failed Tests for the specs that failed. Component tests run with `--component`.
- `bun test` runs from the icons of a project with a `bun.lock`.
- New live templates for Playwright and Cypress.

### Android

- The calls of Espresso and Kaspresso and the steps of a scenario are coloured without a language server. New live templates for both and for Compose UI Test.

### iOS and Swift

- iOS Tools window: the lanes of fastlane, the pods of CocoaPods and the Swift packages of a project in one tree, with their versions, what needs them, and the commands to run, install, update, check for updates and reset.
- fastlane lanes are run configurations with an icon in the `Fastfile`, where completion offers actions, their options and your own lanes.
- Tests of Xcode projects (XCTest, XCUITest, Swift Testing) run one by one from the editor on macOS. The output of a UI test links its screenshots and says what to do about common failures.
- Debug a single test of an Xcode project from its icon: the debugger is attached before the test runs.
- Quick specs have run icons for each group and example.
- Swift attributes, macros, regular expressions and string interpolation are coloured without a language server, as are lanes, pods, packages and versions in `Fastfile`, `Podfile`, podspecs, `Package.swift` and `Package.resolved`, and `.xcconfig`, `.strings` and `project.pbxproj`.
- Live templates for Swift, its tests and fastlane.
- Pod Install and Pod Update use Bundler only when the `Gemfile` names CocoaPods.

### Kotlin

- Ktor: `application.yaml` is read like `application.conf`, and generated requests use the port of `embeddedServer` or an `sslPort`. Go to Declaration leads from `authenticate("admin")` to its provider, and Related Symbol from `install(Plugin)` to the settings of a plugin of the project.
- Koin: a dependency that no module defines is marked, also a parameter of `singleOf(::Service)` and a definition that only another scope has. Nothing is said when a module comes from a library or can't be read.
- jOOQ: the banner about outdated classes also works when the migrations are in another module, and a statement that can't be read silences only the tables it names. Convention plugins are read.
- gRPC: icons in `.proto` files lead to Go as well.
- Functions, properties and enum constants of other files have their colours without a language server, and smart casts a background.

### Python

- SQLAlchemy and SQLModel: SQL in `text()` and the like is highlighted and completed, and Go to Declaration works on the strings of `ForeignKey` and `relationship`.

### All languages

- SQL in the strings of Python, JavaScript, TypeScript, Java, PHP, C# and Ruby is highlighted and completed without a `language=` comment.
- Test identifiers: Go to Declaration leads from `getByTestId("save")` to `data-testid="save"` and back, and the names complete in tests. The same for Compose's `testTag`, Android's `R.id`, Flutter's `Key` and `accessibilityIdentifier`.
- Environment variables: Go to Declaration leads from `process.env.API_URL` to the `.env` files that set it and back, and names complete. Values are never shown.
- Spring Boot: keys of `application.yml` and `application.properties` complete and are explained, from the metadata in the local Maven repository or Gradle's cache and from that of the project.
- Starlark, GLSL, Metal, Handlebars and Liquid files are recognised, as are `.arb`, `bun.lock`, `pubspec.lock` and `.njk`.
- Typos in comments, strings and names are marked, as Settings always said. Alt+Enter offers corrections and the dictionaries.

### Diffs and reviews

- Every diff is made of editors: paired brackets, the editor's colours, search, folding, hover, Go to Declaration, Implementation(s), Find Usages and gutter arrows work in commits, branches, staged changes, Local History, shelves, compared texts and pull requests, side by side and unified. On a changed line, Go to Declaration looks in the other files of the change and in the project index.
- F7 and Shift+F7, next and previous file, Jump to Source and a context menu in every diff; the sides stay level; Collapse Unchanged Fragments works in both viewers; selected lines can be staged; a comparison with a branch or revision can be edited; three compared files have colours and can be selected.
- Changed lines are blue, deleted ones grey and added ones green in every diff. Commits and pull requests used red and green.
- A review comment that was not posted is kept when another diff opens.
- Pull Requests: the latest activity is on top, with its time; a pull request that fails to load can be tried again; what GitHub would refuse is not offered, and the reason is shown.
- Comments on several lines are posted on all of them, on GitHub and GitLab, and appear in the diff at once.
- GitLab: merging keeps the merge request's own choice to squash and to delete the source branch; Cancel Auto-Merge no longer shows an error.

### The app

- Linux and Windows have the main menu, behind a button in the title bar or Alt+\, and every system has Help › About OpenIDEA.
- Windows: opening a file or folder while OpenIDEA runs hands it to the running window instead of starting a second process.
- Settings › Updates lists newer versions of the language servers and tools that OpenIDEA installed, with a button to update each.
- Two servers that ask for a password at the same time get an answer each; one used to cancel the other.
- Ctrl+C works in the terminal also when a program that ignores it started OpenIDEA.
- Agents get the problems that only an editor finds also for files that are not open.
- A justfile recipe with required parameters asks for them, and a tool that is missing comes with the address of its install page. `import glob` is read.
- JSON Lines: Open Record in Scratch File lays a record out.
- Rename in place: Select All selects the name.
- `Cargo.toml`: names of crates complete in `[patch.crates-io]`.
- Long titles in the Alt+Enter list, in Settings and in the debugger are no longer cut off.
- Hovering and following an entry of a Gradle version catalog no longer reads files while you type.

## [0.5.0] - 2027-01-02

Configuration files without language servers, and toolkits for the libraries Kotlin, Go and Rust projects are built on.

This version has no plugins: installed ones are not loaded, and the Plugins page and the marketplace are gone for now. Their files stay on disk. Import IntelliJ Theme still works, also for themes you imported before.

### Configuration files

- JSON, YAML, TOML, XML, Protocol Buffers, Dockerfiles, Makefiles, `.env`, INI and `.properties` files no longer need a language server. The IDE reports their errors, completes keys and values from JSON Schemas, DTDs, XSDs and imports, and formats JSON, TOML and XML. Nothing of this is loaded before the first such file is opened.
- Dockerfiles: errors by BuildKit's rules, completion of instructions, flags, stages, variables and paths, rename and quick fixes. `COPY` and `ADD` warn about a file that is missing or left out by `.dockerignore`, with a jump to the rule. Advice is an inspection of its own and follows `# check=skip=`.
- Docker Compose: unknown services, networks and volumes, cycles, taken ports and missing files, links to the stages and arguments of the Dockerfile, variables from `.env`.
- Renaming a stage of a Dockerfile also changes `target` in the Compose files that build it, and the other way round.
- `.gitignore`, `.dockerignore` and CODEOWNERS: rules that have no effect, completion of paths, and the files a rule matches.
- CODEOWNERS: GitLab's `!` exclusions, sections and roles are understood, and owners who are never asked because of them are marked.
- GitLab CI: stages, jobs, templates and `!reference`s that the pipeline does not have are marked, as are `needs` and `extends` that go in circles. Names that an include from elsewhere can bring are left alone.
- GitHub Actions: a local action or reusable workflow that is not in the repository and unknown properties of contexts (`github.repositry`, `needs.build.outputs.x`) are marked. Alt+Enter offers the closest name.
- `.env`, CODEOWNERS, ignore files and `requirements.txt` are highlighted.
- JSON Lines (`.jsonl`, `.ndjson`): every line is checked as a document of its own, also in files too large to edit, up to the first 100 MB (20 MB with a schema). Keys complete from other records, and hovering over a brace lays the record out.
- HOCON: `application.conf`, its variants for environments, `reference.conf` and includes are read as one configuration. `${path}` leads to the key in every layer, unknown substitutions are marked, and the hover shows the value of each layer with passwords and tokens hidden.
- nginx and systemd: misplaced and misspelled directives and keys, descriptions, and links from `proxy_pass` to its `upstream`, through includes and between units.
- justfiles: highlighting, Structure, errors, completion and navigation with `import` and `mod`. A recipe runs from its icon in the editor.
- GraphQL: the schema is built from all files of the project, and operations are checked against it. GraphQL Config files are read.
- Markdown: links to files, folders, pictures, headings and labels are checked and completed, a link shows what it leads to, and renaming a heading changes the links to it across the project. `[[…]]` work in folders with an Obsidian, marksman or markdown-oxide configuration.
- `requirements.txt`: errors in package lines, repeated packages, and versions that conflict with the files of `-r` and `-c`.

### Kotlin

- Ktor: routes in Endpoints and Search Everywhere, also those declared in `Route` extension functions, in wrappers of your own and with constants. Icons beside them make a request, find clients and copy the URL. Find Clients lists the calls of Ktor's HTTP client.
- Ktor: Go to Declaration opens the `application.conf` key that Kotlin code reads and the functions listed in `ktor.application.modules`, and Find Usages on a key lists the code that reads it. A client's URL leads to its route and WireMock stubs, and a stub's URL to the calls it answers, for Feign, `RestTemplate`, `WebClient` and `RestClient` too.
- jOOQ: SQL in jOOQ and JDBC calls is highlighted, completed and checked against the database schema. Regenerate jOOQ Sources runs the Gradle task. Related Symbol on a table or column opens the Flyway migrations that made or changed it, and shows it in the Database tool window when a connected data source has it.
- jOOQ: a banner tells when the generated classes are behind the Flyway migrations, names the tables and columns that differ and offers to regenerate them.
- Koin: Related Symbol goes from a request (`by inject()`, `get()`, `koinViewModel()`) to its definitions, and from a definition to the places that ask for it.
- Koin and gRPC: icons lead from a definition to the places that ask for it and back, and from an `rpc` in a `.proto` file to the Kotlin method that serves it and back.
- Ktor: the whole path of a route stands beside its line and in Structure. A parameter that the path does not have is marked, and Alt+Enter mends it.
- Kotlin has the colours of IntelliJ IDEA at once, without a language server: the calls of the DSLs of Ktor, Koin and Gradle, extensions, properties, named arguments, type parameters, labels and annotations. The parameters in a route's path stand out, and calls of `suspend` functions have a colour of their own.
- Coroutines: lines that call `suspend` functions have an icon. Exceptions thrown inside an Arrow `either` or `Raise` scope are marked.
- New inspections: blocking calls in coroutines, with a fix that turns `Thread.sleep` into `delay`; `Either` results dropped in an Arrow Raise scope, with a fix that adds `.bind()`; secrets in string literals, off by default.
- Gradle version catalogs: `libs.…` completes in build scripts, and newer versions of the plugins are offered. They are looked up in the repositories of `pluginManagement`, else on the Gradle Plugin Portal, in trusted projects only.
- detekt 2 runs the rules that need types once the project's classpath is known, and loads rule jars of your own.
- Tests named in backticks and tests in nested classes, Java's `@Nested` too, run from the editor, and Rerun Failed Tests runs them one by one.
- JSON to Kotlin Data Class… makes `@Serializable` classes from a sample. New live templates: `runt`, `coev`, `cover`, `scls`, `kser`, and for Ktor and Koin `ktroute`, `ktget`, `ktpost`, `ktplugin`, `ktclient`, `kmodule`, `ksingle`.

### Go

- SQL in strings is highlighted without a `language=` comment, also when it is joined from constants, for `database/sql`, pgx, sqlx, go-jet and squirrel. Tables, columns and aliases complete from the connected data source; an unresolved one is a warning.
- go-jet: Regenerate go-jet Code… runs the module's generator on a PostgreSQL data source, and the password stays out of the command. Generated code that no longer fits the connected database is a warning. Show Table in Database opens the table or column of `table.Book.Title`.
- go-jet: a column name in `.AS("…")` that no `db` tag of the result struct has is a warning.
- Related Symbol goes from an `rpc` in a `.proto` file to the Go method that serves it, and from an interface to its gomock or mockery mock, and back.
- templ: `.templ` files have highlighting, Structure and the templ language server.
- Formats, JSON, regular expressions, struct tags and routes are highlighted in Go strings, and the commands of goose and dbmate in SQL migrations.

### Rust

- Axum: routes in Endpoints and Search Everywhere with their whole paths, across modules and crates, and an icon that makes a request. Routes that would stop the program at its start are errors while you type.
- Axum: Related Symbol goes from a route to its handler and back. A path with more parameters than the handler's `Path<…>` takes is marked.
- Tokio: calls that block a thread of the runtime are marked in async code, with quick fixes.
- Diesel: `table!` macros are compared with the connected database and struct fields with the macro. Run configurations for the CLI, New Diesel Migration.
- GPUI: a run configuration with hot reload.
- SQL in strings of sqlx, Diesel's `sql_query` and the query calls of database clients is highlighted without a comment. With a connected database, tables and columns complete and unknown ones are marked.
- sqlx: a struct with `FromRow` is marked when the query does not return a column it needs. No database is needed for this.
- Packages with `console-subscriber` have run configurations for tokio-console.
- Tools › Check Cargo Dependencies runs those of cargo-audit, cargo-deny and cargo-machete that are installed.
- Keywords, attributes, lifetimes, macros, format strings and documentation comments have their colours before rust-analyzer answers.
- Alt+Enter on a lint of clippy or rustc suppresses it or opens its documentation. Inlay hints, the linter's arguments and the test runner have settings.
- Alt+Enter on a lint also sets its level in `Cargo.toml` for the package or the workspace, or the limit it checks in `clippy.toml`.
- Run configurations for examples and benchmarks. Those of cargo-nextest have its profile, retries and filter.
- Expand Macros in File and Expand Macros in Module show the code that `cargo expand` makes, in a tab of its own.
- A test builds and debugs only the target of its file.

### Python

- Debugger: NumPy arrays, PyTorch tensors, pandas and polars tables show their shape, type and device beside the value. View as Table opens them in a tab with slices and pages, which follows the program as it runs.
- FastAPI, Flask, Starlette and Django routes have an icon that makes a request and finds the calls that reach the route, tests included. A request for FastAPI has the fields of the Pydantic model. WebSocket routes, `add_api_route`, `Route` and `Mount` are listed.
- Go to Declaration on the path in `client.get("/items/1")` opens the route that answers it. A path parameter that a FastAPI function does not take is a warning with a fix.
- pytest: registered markers complete, and Add fixture types writes the types of fixtures into a test's parameters with the imports they need.
- Apps are also found in `api.py`, `app/app.py`, `app/api.py` and the `entrypoint` of `[tool.fastapi]`.

### Build files and dependencies

- Gradle scripts, TOML and `requirements.txt` have the colours of IntelliJ IDEA without a language server. The group, name and version of a dependency are told apart inside one string, as are the scope of an npm package and the owner of a Go module.
- `package.json`, `requirements.txt`, `pyproject.toml` and `go.mod`: newer versions and the descriptions of packages.
- Icons run the targets of `Cargo.toml` and the scripts of `pyproject.toml`, `package.json`, Gradle and Vite.
- Go to Declaration on `project(":core")` opens the module's build script, and on an alias of a version catalog shows where it is used.

### Agents

- `get_file_problems` and `check_files` also report what the IDE finds without a language server, undefined names in GitLab CI and GitHub Actions among them, and check JSON Lines of any size. `check_files` says `tooLarge` for other files that are too long to be checked.

### Editor

- Java, Python, JavaScript, TypeScript, HTML, XML, CSS, YAML, TOML, Markdown, SQL and shell scripts have the colours of IntelliJ IDEA's Islands themes, with brighter values in YAML and TOML, commands and variables in shell scripts and fields in Python. Go has them in Islands Light.
- `.properties` files are highlighted. Keywords of Islands Dark for red-green vision are lighter and easier to read.

### Changed

- java-analyzer is no longer offered as a second Java server. Eclipse JDT LS serves Java, also where the settings had turned it off in favour of java-analyzer; a notification says so. Completion, hover and warnings for Spring Boot keys in `application*.yml` and `bootstrap*.yml` came from java-analyzer and are gone. Go to Definition and Find Usages on these keys stay.
- These language servers are off by default, as the IDE does their work: vscode-json-language-server, yaml-language-server, taplo, lemminx, buf, dockerfile-language-server, graphql-lsp, marksman and markdown-oxide. Turn them back on in Settings › Languages & Frameworks › Language Servers. One that your settings already name stays on.
- Validation against a whole XSD, buf's style rules and warnings about unknown YAML tags need those servers. GraphQL inside TypeScript and other languages needs graphql-lsp.
- `application.conf`, `reference.conf`, nginx's files and systemd units are no longer INI. Other `.conf` files are told apart by their content; File Types in the settings wins.
- A full check with detekt 2 takes about twice as long and may find what an older baseline lacks. `@TestInstance` alone no longer makes a class a test.
- Requests generated from Ktor routes use the port and root path of `application.conf`, not always port 8080. A string in Kotlin or Java that leads somewhere is a link as a whole, not one word of it.
- Go to Implementation(s) in a `.proto` file leads to the Go method.
- gopls no longer colours strings in Go. `// language=text` keeps a string plain.
- Unity: Play, Pause, Step, Refresh Unity Assets and the action that adds the OpenIDEA package are gone for now. That package does not accept this app as Unity's script editor, so they could not connect. Tests, the Console, Recompile Scripts and debugging do not need it.

### Security

- In Restricted Mode a project can no longer start an agent when its commands are listed or an imported conversation is opened, have a program run for a new project, or use spelling dictionaries and CMake presets from outside its folder.
- A saved FTP password goes only to the host, port and user it was entered for. After the update it is asked for once more.
- The sign-in request to the web server has a size limit, and the links in an unpacked zip are checked together.
- The log hides passwords and tokens in the forms they usually have, also in the output of other programs. Look through it before you share it: a value on a line of its own is not recognised.

### Fixed

- Settings, bookmarks, change lists and recent projects: a file that is damaged or was written by a newer version is kept as a copy, and the IDE says so. It was overwritten in silence.
- Stop ends only what the IDE started. In a container it could end another program of this computer, and for Android the build of another window.
- Undo right after a rename or refactoring brings back every file. Undo in the Project tree takes back a whole move.
- Actions that failed in silence say why, and a repository that Git could not read no longer looks like one without changes.
- Code in packages named `build`, `out`, `target`, `dist` or `bin` is seen by search, rename and the debugger.
- Remote development: Find Usages, inspections, agents, databases, HTTP requests, Save As, Diesel migrations and pictures attached to a message use the files of the project's machine. Save As leaves a file alone that somebody made meanwhile. What an agent may do in new tasks is remembered for each machine.
- Agents: correct patches were refused or went into the wrong file, and settings that Copilot refuses are reported.
- Java: no full rebuild without need, and Gradle finds the JDKs that Debian and Ubuntu install.
- The code font of the settings is used in every view.
- No more crashes at an unclosed cron expression, wide characters in routes and damaged files.
- The Python profiler no longer swaps the numbers of calls with new versions of yappi.
- Remote development: a file with unsaved text can be saved after the connection was lost and restored.
- Extract Method in Java renames the new method, not the type of a parameter.
- Go to File closes Search Everywhere, and the other way round.
- `go run`, `go generate` and `go mod` no longer open an empty test tree.
- Single-line imports stay folded when the file is parsed again.
- Icons in the gutter also appear in files that were open before the project was trusted.
- Errors of `make -j` with clang no longer open the file of the same name in another folder when the output of several folders is mixed.
- Windows: the app has its own icon in Explorer, the taskbar, Alt+Tab and Task Manager, its file properties show the version, and its windows share one taskbar button.
- Running a Python file through MCP no longer starts the project's entry point instead. Run Context Configuration works in scripts without a `__main__` block, and a script no longer opens an empty test tree.
- pytest: fixtures of plugins and of nested classes complete and lead to their definition. Rerun Failed Tests no longer runs a whole folder again.
- The environment Poetry keeps in its cache is used without choosing it by hand.
- Kotlin: a construct the highlighter does not know, such as `[]` as a default value, no longer leaves the rest of the file without colours and Structure.
- Figures of matplotlib that the IDE missed while a program ran are in Plots when it ends.
- Rust: a derive or an attribute macro taken from the completion list comes without `()`.
- Rust: Inline on a function adds the brackets that keep the value the same. Blocking calls are no longer marked in tests, examples and builders.
- Rerunning a debug session no longer asks whether to stop the program that is just ending.
- MCP tools wait for a window that is still opening its project, instead of finding nothing in it.
- Java annotations and Python decorators keep their colour once the language server answers.

### Known issues

- Windows and macOS were tried mostly by automatic tests. Please report what you find.
- Windows: opening the app a second time starts a second process.
- The builds are not signed by Apple or Microsoft, so both systems warn at the first start. The notes under Install say what to do.
- Spell checking has settings but does not run yet.
- Remote development: a run configuration for Cargo takes its features and profile from this computer, and Check Cargo Dependencies, the Rust Console and New Rust Module look for the project here.
- In 0.4.0 and older the plugin marketplace is empty once this version is the latest. Plugins that are installed there keep working.

## [0.4.0] - 2026-12-31

Inspections and quick fixes that work without a language server, Emmet and inline suggestions, Django and Android tooling, gRPC and MongoDB, debugging on My Mac, and one set of rules for every dialog.

### Languages

- Context actions that work without a language server: numbers, JSON objects, tags and attributes, Markdown lists and tables, CSS colours and shorthands, `.properties`, Python, PHP, Go, Ruby, shell and `Cargo.toml`. More of them for JavaScript and TypeScript.
- Postfix templates for Java, Go, C# and C/C++; the built-in ones can be edited. Surround With for PHP, Ruby and Swift, live templates for Django.
- Java: Move for classes, members and methods, Generate Javadoc, a JShell Console with the project's classpath, Cucumber steps linked to their definitions, SQL in `@NativeQuery` and `@NamedQuery` highlighted. A changed constant recompiles only the classes that use it.
- Maven, Gradle and sbt: linked sbt projects, an sbt tool window with projects, tasks and dependencies, `sbt Task` configurations, a fix for duplicate Maven dependencies, version catalog aliases in `findLibrary`.
- Android: a build variant chooser, the SDK in Settings, Logcat filters by age, crashes and stack traces.
- Android: previews of XML layouts and Compose functions, phones and emulators in the run device chooser, local unit tests, and build errors of resources, manifests, KSP and R8 in Problems.
- Dockerfile, PowerShell, R and Perl files are highlighted without a language server, and so are `go.mod`, AsciiDoc, Gherkin and Protocol Buffers text.
- .NET and Unity: a Solution pane, Add New Project, unused types greyed out, Unity tests and the Unity Console.
- Python: choose the file, class and framework in Create Test, requirements files read the way pip does, richer Quick Documentation. Go: Change Signature reorders and removes parameters, Go Playground, reads and writes in Find Usages, HTML in Go templates. PHP: generate constructors, accessors and magic methods.
- C and C++: configure, build and run CMake projects in a Docker container; Generate handles arrays, move-only fields and operators.
- XML: generate a DTD, and go to the class from the Java names in logging, JPA, Hibernate, JSF, Struts and TestNG files.
- GitHub workflows: jobs, contexts and functions, and Go to Definition on an action. GitLab CI jobs and stages, Makefile targets, problems in `.editorconfig`, quick fixes for JSON Schema.
- fish is a built-in language. CUDA files open as C++, `.t` files as Perl.
- Inspections with quick fixes that work from the text: Python (18 of them), Java, PHP, JavaScript, HTML, YAML, Maven POMs, `.properties`, XML and Gradle version catalogs. Run Inspection by Name takes a file mask.
- Django and Jinja: templates, URLs, settings and static files of the project complete, lead to their declaration and are checked.
- Python: more Alt+Enter conversions, sections and tags in docstrings, environments created in the background, and an optional popup that imports an unresolved name. Creating an environment can be cancelled, stub-only packages can be installed, and External Libraries refreshes after a package is installed.
- Python: four more inspections (a set literal for `set()`, too broad `except`, the definition of properties, duplicate dictionary keys), Fix docstring for all entries at once, and Alt+Enter between loops and comprehensions, `if`/`else` and conditional expressions, raw strings and f-strings.
- Python Console: run the current file, history kept per project, links in the output. Flask: templates and `url_for` complete in Jinja. Requirements files complete installed packages.
- Java: comments made by `/**` follow JavaDoc templates, copied files get the package and imports of their new folder. Go to Declaration works on package and automatic module names in `module-info.java`. Maven: Show Effective POM and checks for newer versions.
- Android: Build APK, Build App Bundle and Clean Project.
- .NET solution folders can be created, renamed and removed in the Solution pane. Rust: choose the fields in Generate. More context actions for JavaScript, PHP, Ruby and YAML.
- PHP: fixes for code that newer versions spell shorter, `switch` to `match`, more context actions, Add PHPDoc and Update PHPDoc.
- Maven: New Project from an archetype, Generate Maven Wrapper, sources of a single dependency, JVM options for Maven, and usages of a property. More profile conditions, repository settings and module paths are read as Maven reads them.
- Java: the Hard wrap at setting works in Reformat Code, and the project's JDK is found in more Gradle and Maven files and beside `JAVA_HOME`. Spring: requests generated from a controller follow the server's profile, SSL and context path.
- JavaScript and Vue: duplicate branches in regular expressions are reported, and JSDoc tags are coloured in component scripts. Vue finds its TypeScript plugin beside the selected Node.js and types templates with older TypeScript.
- Rust: the features of a dependency complete and open in `Cargo.toml`. Go: External Libraries follow the project's toolchain. Liquibase changelogs are checked, and JSONL and NDJSON files are read line by line.

### Editor

- Smart keys for attribute quotes, JSON commas, YAML lists, `${` in strings, Javadoc tags and Markdown tables. Pasting keeps YAML nesting and escapes text in JavaScript strings.
- Rename both tags of a pair, Export to HTML, Check RegExp, Find Usages in File, Bold, Italic and Code in Markdown.
- CamelHumps caret movement, Move Element Left/Right, Fill Paragraph, Unwrap/Remove, Complete Current Statement and Expression Type Info.
- Go to Declaration follows links and URLs, and finds declarations without a language server. A `language=` comment highlights the string below it in another language.
- Markdown: run code blocks and command lines from the gutter, Create Link, export to HTML.
- Inspection profiles can be copied, filtered, imported and exported.
- Custom file types with keywords and comments. A background image for one project.
- Vim mode in the commit message, more of `.ideavimrc`, and the input method is off outside Insert.
- Notebooks: split and merge cells, run the cells above or below.
- CSV and TSV files over 512 MB open read-only, page by page.
- Emmet, on by default: expand abbreviations with Tab, Update Tag and Surround With Emmet. Surround With for Django, Jinja and JSX tags, postfix templates for PHP. Tab after a plain word in HTML text now makes a tag; Settings › Editor › General › Emmet changes the key or turns it off.
- Inline suggestions of plugins and language servers appear in grey at the caret; Tab inserts them. Turn them off in Settings › Editor › Inline Completion. One of several lines at the end of the window scrolls into view.
- Asking for completion a second time lists the names of a Python project with their imports. Notebook cells pair brackets and quotes.
- Last Edit Location and Next Edit Location. Paste from History also works in terminals and in the message to an agent.
- Markdown: insert and move table rows, copy a code block, convert links, and warnings for an outdated table of contents and unused links.
- The line height can be set as a multiple of the font height. Export to HTML takes files and folders of the Project view.
- Parameter Info switches between the overloads of a call with Ctrl+Up and Ctrl+Down (Option+Up and Option+Down on macOS). Page Up and Page Down can get other keys, and select with Shift.
- EJS templates. Surround With for JSON values and properties. End tags for Jinja2 block tags, and pairs for braces in format strings and for LaTeX math.
- Completion opens on the characters a language server asks for, and on `->` in C, C++, Objective-C and PHP. A postfix keyword typed in full, such as `.if`, comes first.
- Method bodies can be folded when a file opens, and folding of imports can be turned off. Code Vision shows the usages of Java and Kotlin fields and constants. File templates know the month, day and time.

### Search and project

- Find in Files names the function of each result and can change case in a regex replacement with `\u`, `\l`, `\U`, `\L` and `\E`. Search Everywhere calculates and opens `file#L42`.
- Reformat File asks for the scope, imports and rearranging. Flatten Packages lists packages by their full name. The Bookmarks window lists breakpoints too.
- The symbol index takes less memory and loads faster.
- Find Usages lists results while the servers are still searching and has a settings dialog. When a search ends early, the list says that usages may be missing. The preview below the results is a real editor, and results stay on their code while you edit.
- Search Everywhere opens a pasted path, understands a query typed in the wrong keyboard layout, finds actions by an abbreviation you give them, and turns plugins on and off with `/plugins`.
- Slow copies and deletes in the Project view show progress and can be cancelled. A build file the IDE did not detect offers Load Project.
- Recent Files selects the best match and finds files by their path. Type Hierarchy says so when there is no type at the caret.
- Drag the corner where two tool windows meet to resize both. The detached Terminal keeps its size and place. Themes can underline the selected editor tab (`--tab-underline-selected`).
- Interrupted downloads of tools and JDKs go on where they stopped.
- Settings highlight the searched text, and an option blocks background network requests. Settings Sync can overwrite one side, and each operating system keeps its own keymap. The main toolbar can have separators.
- File Nesting in the Project view covers what the TypeScript compiler, Sass, Less and minifiers write. The File Nesting Rules dialog lists each parent suffix once. Rules you saved stay as they are. The groups start closed and open for a file you search for, select or create. It is on by default, unless you changed the options of the Project view before.
- A dialog blocks the shortcuts of the window beneath it. The windows of the generators and refactorings, such as Override Methods and Pull Members Up, are such dialogs now.
- The buttons of every question stand in one order: Cancel first, the main one at the right. Enter presses the main one and Escape cancels, but Enter does not confirm a question that deletes something or gives trust or a permission. The permission card of an agent still allows once on Enter.
- Find Action finds every tool window by its name, and GitLab Accounts. Shift+Escape hides the active tool window. More Tool Windows keeps the rows of the open windows and marks them.
- Search Everywhere says when nothing is found. A menu taller than the window scrolls and shows where there is more. Settings opened during the start keeps the keyboard. Find in Files, Stash, Resolve Conflicts and Surround With are fully in Russian.
- A folder that disappears while the Project view refreshes no longer raises an error.
- A question that starts with a value has it selected, so typing replaces it. Rename of a file selects the name without the extension, and a message of several lines starts with the caret at its end.
- Cut, Copy and Paste in the Project view have their usual shortcuts.
- Tool windows come back after a restart when no file was open, and those on the right side too.

### Git and version control

- Git Log filters by several branches. A single change can be committed from the gutter. Worktrees have a context menu, and Stash can group files by folder.
- Diff: Find in the left side, and one menu for whitespace, highlighting, soft wrap and scrolling.
- GitHub Issues: more filters and sorting. Subversion: incoming changes, working copies and a repository browser.
- Merge editor: go from conflict to conflict, take one side for all of them, resolve the simple ones and restore them. Merge and Squash and Merge on a pull request ask for the message first, starting from the one GitHub proposes.
- The Push dialog and Amend no longer wait for the whole history. Subversion: switch to another branch, convert the working copy to a newer format, and commit many files faster. Annotations of a shallow clone say so and offer the full history.
- Merge editor: Apply asks before it saves a result that still has lines like conflict markers, such as an indented marker or a conflict that lost one. Marker lines the versions of the file hold themselves are not taken for a conflict.
- Commit is disabled while files have unresolved conflicts, and the tooltip of a disabled Commit button says why. A project that only has Subversion working copies no longer shows the controls of Git.
- Resolve Conflicts… in the Commit window: in the context menu of a conflicted file or its group, by double-click or Enter.
- Git › Show Diff opens the diff at the caret's line, and a branch can be compared with the current one by an action of its own. A detached HEAD shows its tag or short commit beside the project root.
- Apply Patch groups files by folder, lets you choose files, and asks before it overwrites files that are already there. What it overwrites is kept in Local History.
- The output of commit hooks is shown in the Commit window.
- Merge editor: Compare Contents, and Optimize Imports for Java. Subversion: Configure Branches.

### Run, debug and test

- Set Next Statement, inline watches, Pin to Top in Variables, merged identical threads in a thread dump, Go core dumps.
- Import Tests from File, Show Diff for failed assertions, and gutter runs for Minitest, testify, Vitest 5, Terraform and OpenTofu.
- Coverage for Deno, Java, Spring and Go programs, an HTML report, and aggregated JaCoCo reports.
- Run Spock and ScalaTest tests from the gutter. Show Diff for XCTest and Swift Testing failures, several test reports imported at once, Maven run configurations imported from JetBrains IDEs, and Cargo test templates used by gutter runs.
- Move a breakpoint by dragging it, keep using the IDE beside Evaluate Expression, inline values in Rust format strings, and deadlocks between static initializers in a thread dump. Attach to Tuanjie editors.
- Terminal: Ctrl+Space completes paths, commands and history in bash, zsh and fish, with Shell integration on in Settings › Tools › Terminal (it is off by default).
- Xcode: Debug on My Mac for macOS apps and command-line tools, with breakpoints in Swift, Objective-C and C from the first line. When macOS refuses the debugger, the IDE says why and what to change. Command-line tool schemes also run.
- JAR Application configurations run with coverage. Logcat completes its filter. The log of a container can be searched.
- Podman works in place of Docker.
- Application configurations suggest main classes. Run configurations for Flask and FastAPI app factories and Poetry scripts.
- Run configurations for the Django server and Sphinx. Conda's activation scripts run before the program.
- Tests: jump to a passed JVM test, `<Click to see difference>` in the output, and clearer names and icons for test configurations.
- Terminal: completion of commands in PowerShell.

### Remote development

- Open a folder in WSL, or on an x86_64 Windows machine over SSH (#83).
- The IDE offers to rebuild a dev container when its configuration changes.
- SSH through an HTTP or SOCKS5 proxy, and Kerberos sign-in on macOS. The files of a commit can be uploaded to a server from the Git Log.
- Uploads can warn before they overwrite a file that changed on the server. Off by default, in the deployment configuration.

### HTTP client and databases

- Requests: completion and highlighting in `.http` files, cookies kept between requests, timeout and redirect tags, Go to the endpoint of a URL, and Move to another request file.
- Endpoints lists the routes of Django, Go (net/http, Gin, Chi, Gorilla mux) and Micronaut, and reads Laravel and Symfony routes the way the frameworks do.
- Database: add, duplicate and paste rows, copy rows as SQL INSERT, and Stop ends the running statement.
- Services: pull an image, Exec, Scale and Create Container.
- Ctrl+Enter (Cmd+Enter on macOS) runs the HTTP request at the caret.
- Requests: gRPC, responses shown while they arrive, `>>` and `>>!` to save a response to a file, binary downloads, and `$env` for variables of the operating system.
- Database: export a table or a result to an Excel workbook, Go to DDL (Ctrl+B, Cmd+B on macOS), and View Options that group tables by prefix and show table sizes. Diagrams and related rows follow foreign keys declared in the project.
- Database: browse MongoDB collections, load all rows, refresh a table at an interval, ask for the values of a statement's parameters, group PostgreSQL partitions under their table, and Reformat Code for SQL with a Code Style page. `.sql` files are formatted by the IDE and no longer through sqls.

### AI agents and plugins

- Agent Settings has a Providers tab. A conversation can be exported as Markdown, and Claude Code's suggested next prompt is accepted with Tab.
- Plugin API 1.24 to 1.26: plugins can provide the merge editor, open links of their hosts, add gutter buttons and labels, and extend the menus of commits, changed files, Maven and Gradle.
- Plugin pages show screenshots, and the marketplace sorts by downloads, name or date. The IDE asks before a plugin runs a tool that was installed after you allowed the plugin.
- An agent can read the console output of a debug session and run Java programs and tests through MCP. A task's changes no longer include edits made before it or by another task.
- Review an agent's edits in the editor: each change can be kept or undone, with a bar to go from change to change. Off by default, in Settings › Tools › Agents.
- Comment on lines in the diff of a task's change, and send the selection or files to the agent's message. The output of commands Claude Code runs in the background can be read while they run.
- Commit messages can be written by a provider's model directly. Copilot signs in on a GitHub Enterprise host, TRAE CLI is a built-in agent, agents you don't use can be hidden, and tasks sort by created or updated time.
- Plugin API 1.27: plugins can call each other's APIs, check a rename, show notices above an editor, refresh inlay hints and read a folder you choose in their settings. The marketplace installs what a plugin requires together with it.
- The IDE asks before a plugin runs a program that was replaced since you allowed it.
- Changes view: Keep and Keep All mark files as done, and Roll Back All leaves them alone. Sent messages show simple Markdown.
- Plugins: downloads show progress and can be cancelled, and a failure can be reported to the author. Settings say whether updates are announced (on) and downloaded ahead (off).
- Plugin API 1.28: read many files at once, stream edits of large files, Save As, capture a key press, follow the caret, and choose which MCP tools are listed.
- Reviewing an agent's edits in the editor also works in the modes that approve everything (still off by default). CodeBuddy lets you choose the sign-in site, and Qoder shows whether it is signed in.

### Changed

- Enter in the "Other" answer to an agent starts a new line; Ctrl+Enter (Cmd+Enter on macOS) sends it.
- Coverage follows the file in the editor. Child debug sessions are grouped under their parent.
- Java: Build, Run and Debug write the classes of Maven modules to `target/classes` and `target/test-classes` instead of the IDE's cache, so Spring Boot DevTools and an external Tomcat see them. Opening a project or typing writes nothing there. A module whose folder is shared, a symbolic link, read-only or tracked by Git keeps its classes in the cache.
- Databases, the plugin runtime, the MCP server's status, Logcat and GitLab start when they are first used. Large projects use less memory for the index and are searched with fewer pauses.
- Subversion schedules a deleted file for removal only as Version Control › Confirmation › When files are deleted says. By default nothing is scheduled, and the file shows as missing until a commit removes it.
- HTTP client: a response that sends no data for 60 seconds times out, and reading stops at 256 MB.
- A rename that may miss some usages, or change others with the same name, opens a list of its changes first. It used to be applied at once.
- Enter in Go indents as gofmt does. Dates in file templates are local instead of UTC.
- Export… of a database table opens a menu with CSV and Excel.
- The Database tree lists tables in natural order, `item2` before `item10`, ignoring case. View Options › Use Natural Order When Sorting turns it off.
- The Python Console imports the project's Django or Flask app when it starts, so opening it runs code of the project. A project you do not trust starts no console. The commands typed there are kept, unencrypted, in the app's data folder, without those that seem to hold a password or a token.
- Maven: a dependency on a module that is open in the same workspace uses that module, compiled together with your project, instead of the installed JAR. Folders tracked by Git are neither written nor read.

### Fixed

- A project setting changed in one window reaches the project's other windows at once, and the plugins that read it.
- Saving a `.properties` file no longer loses escaped spaces, `=`, `:`, `#`, `!` and backslashes. This changed values when the native-to-ascii option was on.
- Strip trailing spaces on save and Ensure every saved file ends with a line break (Settings › System Settings › Files) did nothing. They now work, on by default: only lines you changed lose their trailing spaces, and `.editorconfig` wins.
- The completion list opens when a plugin finishes loading while you type, and Ctrl+Space opens it in the editor.
- Enter runs the chosen item of the Alt+Enter list in Python, YAML and JSON.
- Breakpoints and bookmarks keep their place when a file is reloaded. Resume waits until the debugger has the changed breakpoints.
- Autosave stays off after Keep My Version until you save the file yourself.
- A notebook cell no longer fails now and then with "Connection reset by peer" while the kernel starts.
- Accepting a side of a conflict records only the resolved files. A commit across repositories that stops midway says what was committed.
- Fields, buttons and dialogs have their proper colours in the light themes. Tooltips and menus show the shortcuts of your platform.
- External Libraries lists dependencies from imported BOMs and leaves out excluded folders.
- Git Log keeps commit messages readable in a small window. The debugger's toolbar and Logcat's buttons stay in reach there too.
- Coverage and the profiler use the project's Python interpreter.
- A file or test you open, or `@` you type to an agent, while the project is still being scanned waits for the file.
- Java to Kotlin always says what it could not convert.
- The gutter Run menu works from the keyboard, and Show Diff compares the full values of a failed pytest assertion.
- The refactoring cards and Local History work from the keyboard, and a refactoring that does nothing says why.
- C# solutions with many projects no longer flood the language server with requests.
- A restricted project cannot reach folders outside it. Keyboard shortcuts are no longer read from project settings.
- A failed reinstall of a tool keeps the version that was installed.
- QuickJS, which runs HTTP client scripts and Check RegExp, is updated for RUSTSEC-2026-0709. zbus, which reaches the desktop's password store and settings on Linux, is updated for RUSTSEC-2026-0740.
- Maven and Gradle: many builds with linked projects, unusual settings files, annotation processors or modules that are not installed now build and resolve their libraries. So do modules that only repackage their dependencies with the shade plugin.
- The Java and Python language servers say when they run out of memory; the Java one restarts.
- Bookmarks and breakpoints keep their lines in files that are not open. Join Lines, Fill Paragraph, block comments and completing a statement handle more cases.
- Run configurations reload after an edit of `run.local.toml`, every CMake build preset can be selected, and bracketed pnpm workspace lists are read. Surefire failures no longer land in the test before them.
- Debugging C++ with CodeLLDB waits for the program to load, and Kotlin falls back to kotlin-debug-adapter.
- Remote development sends small replies ahead of large ones.
- Passwords are no longer offered for another host. A commit message stays with its project when you open another one, and Refresh saves unsaved edits first.
- A damaged `run.toml` is no longer overwritten when run configurations are saved.
- Plugins from Git URLs ask before they are installed.
- Partial staging and patches work with unusual file names and folder prefixes.
- A restricted project restricts its whole workspace window. An export that fails keeps the file it would have replaced.
- Menus and tooltips name keys and the file manager as Linux and Windows do.
- Menus keep visible separators in the dark themes, and a tooltip no longer covers the menu its button opened. Git banners wrap in a narrow Commit window.
- The debugger no longer shows a session as running after its start was rejected.
- Errors of a recursive `make` open the file in the folder that was compiled, also when several folders build at once or have files of the same name.
- Stop ends everything a run started, in Run and in Debug, including programs started through Gradle and Maven.
- A lost remote connection is noticed after about 30 seconds instead of hanging the window.
- Shelved and unshelved changes survive a power cut. Patches no longer include files you did not select, or lose paths written without `a/` and `b/`.
- Lines of a commit template that start with `#` are kept. Putting local changes aside works on Windows. A repository without a remote no longer blocks Push.
- The history of a selection and the line counts of the Git Log work with renames, unusual paths, and branches named like files.
- The commit buttons stay in reach in a low window, and the panes of a diff or merge no longer jump back when one side is shorter.
- Inline watches follow their lines in files that are not open. Java exception breakpoints work with java-analyzer. Maven package tests include subpackages.
- Proxy variables set for a program replace the manual proxy. Terminal links that wrap over several rows open.
- Windows: Ctrl+C reaches programs run in the terminal, Git Bash shows when it is busy, and PowerShell text is readable on Windows 10. Stop in the debugger reaches console programs also when the IDE was started with Ctrl+C disabled.
- Faster Git Log colours, file lists of Subversion commits, TODO updates and reviews of an agent's edits.
- Agents: rolling back keeps files you saved in the IDE meanwhile and warns before it discards another task's edits. Lines of a refactoring you undo are no longer shown as the agent's.
- Agents: queued messages wait after Stop, and a message that could not be sent returns to its field. A task's notification closes once you read or answer it.
- Agents: with Review edits in the editor on, the edits of a turn are no longer sometimes left without their marks and without Keep and Undo.
- Agents: `AGENTS.md` and Hermes's `config.yaml` stay whole when writing them fails. Quick changes of a session's MCP, skill and memory settings no longer overwrite each other.
- Renaming one side of an object shorthand leaves the other. An Angular rename reaches the usages in templates.
- A language server that hangs is restarted, and one that is stopped can end by itself. ESLint checks committed text under the file's own path.
- YAML keys are compared by what they say. Maven and Gradle builds inside a `src` folder are found.
- Python: Create Test keeps the test framework of an existing file, Install package is not offered for modules of attached projects, and the language servers know the chosen Conda or Pixi environment.
- Maven: Offline Mode applies to every build, and a dependency whose POM is missing is named after a reload. Tomcat: the WAR is built again after another Maven profile is chosen.
- Android: Logcat goes on when a device reconnects, its filter completes regular expressions and negated keys, and the default Build Variant follows `isDefault`.
- Files of libraries, SDKs and archives can no longer be renamed, moved or deleted from the Project view. Copying them into the project works.
- A changed file opened through a link has its Git colour in the Project view. Problems of deleted files disappear, and the index notices folders renamed only in letter case.
- A closing tag typed in full is no longer doubled, Go to Declaration on a shorthand property goes to its variable, and Unwrap keeps Swift code valid.
- Go to Declaration works right after typing in Django, Jinja, Ruby and Cucumber files. In Python, a quick second Ctrl+Space lists the names of the project. F4 in the preview of Find Usages keeps the line of the caret.
- Logged classes become links in the run console also while the project is still being indexed.
- Database: connections to OceanBase, Manual mode after a typed COMMIT, rollback after a failed ALTER, SQL Server triggers and routines, and details missing from the DDL of PostgreSQL. Long ClickHouse rows load faster. Quotes are escaped when you paste into a string.
- A slow marketplace no longer delays the plugins.
- Code Vision rows no longer jump while scrolling. Escape closes Quick Documentation in Vim mode. Turning on one inspection code of a language server no longer turns on the others.

### Known issues

- This is the first release for Windows. It was tried mostly by automatic tests, so expect rough edges and please report them.
- Windows: characters typed with AltGr may start shortcuts.
- Windows: opening the app a second time starts a second process.
- The builds are not signed by Apple or Microsoft, so macOS and Windows warn at the first start. The notes under Install say what to do.
- Agent tasks saved by 0.4.0 may not be read correctly by 0.3.0 if you go back to it.
- Apply Patch: a file that Git ignores and that a patch overwrites is not kept in Local History.
- Maven: before a launch cleans by itself, only `target` is checked for files tracked by Git. A build folder with another name, and files in `target` that Git does not track, are not protected.

## [0.3.0] - 2026-12-23

PHP, .NET and Unity support, remote development in a full window, the Agent window rebuilt around conversations, plugins that can extend most of the IDE, and a Russian interface.

### Languages

- .NET: run, watch, debug and test C#, F# and Visual Basic projects, a Unit Tests window, coverage, profiling, publishing, EF Core migrations, user secrets, T4 templates, CSharpier and `dotnet format`, schema completion for `launchSettings.json`; .NET assemblies open as decompiled C# or IL.
- Unity: attach to and control the Unity Editor, ShaderLab and HLSL completion, USS and UXML, assembly definitions, YAML assets and warnings about missing `.meta` files.
- PHP: PHPUnit and Pest with coverage, PHPStan, PHP-CS-Fixer and Laravel Pint, also with the interpreter of a container; Blade and Twig.
- New languages: Odin, WGSL, Assembly, ArkTS, Gleam, CFML, Protocol Buffers text format, ShaderLab and HLSL. Tree-sitter grammars for Scala and F#. Optional JSP server; shuck and markdown-oxide as fallback servers.
- Java: Maven tool window with profiles, lifecycle, plugins and dependencies; Method Hierarchy; navigation to packages, property keys, Spring XML and `web.xml`; SQL colours in MyBatis annotations; javac heap size and arguments in Settings.
- Gradle and sbt: tasks of the whole build, builds linked in IntelliJ IDEA, version catalog hover, Isolated Projects; Build Project and test results for sbt.
- Python: Change Signature with a project-wide preview, move symbols to another module, module to package and back, Pydantic field validators, `requirements.txt` from the imports, install the package of an unresolved import, memray and yappi.
- Rust: a console on evcxr, paste JSON as serde structs, run a standalone file with rustc, create a member crate, publishing order of a workspace.
- Go: check the project with `go vet`, structs from JSON, debugging on SSH, Docker and Compose targets, add a module from a dialog, inlay hint categories, inputs of gopls refactorings asked in the editor.
- TypeScript and JavaScript: an npm Scripts window, version mismatch explanations, JSX tags that close and rename together, Rearrange Code, Move to File, suites and tests in Structure. Svelte components are known to TypeScript.
- Ruby: Go to Test, Create Test, and new gems and apps on the chosen Ruby.
- Flutter: devices, hot reload, the widget inspector and one configuration on several devices.

### Editor

- Notebooks: run cells from the keyboard, see how long each took, with completion, hover, diagnostics and definitions in Python cells.
- Vim: window commands, `:split`, `:vsplit`, `:only`, `:close` and IntelliJ action ids.
- Colour schemes for single languages, theme plugins that colour the editor, background images and project colours.
- CSV and TSV files as a grid, named macros, Reformat only changed text, custom postfix templates, Override File Type.
- Extend Selection by statement groups, Inheritors in Code Vision, colours of CSS and Tailwind classes, occurrences of the selection on the scrollbar.
- Structural search, and Show Diff for duplicates.

### Git and version control

- Commit window: a staging area with drag and drop, reformatting, and messages written by the coding agent.
- Git Log: branch colours, containing branches, comparing branches, Compare with Branch or Revision.
- Diff: word highlights, zoom, a file counter, Local History for a selection; Compare Directories also reads archives.
- Merge: Java import conflicts are resolved automatically.
- GitHub Issues, with a branch from an issue. Changelists, confirmations and issue links have their settings.
- Subversion: a menu of its own and checkout from Get from Version Control.
- SSH, Git and Subversion ask for passwords in a dialog, and SSH key passphrases can be remembered.

### Remote development

- Open a folder on another machine over SSH, or a project in its dev container, in a full IDE window. The connection comes back after a drop and unsaved text is kept.
- Ports lists what programs on the remote machine listen on and forwards it.
- Closing a remote window asks whether to keep its backend running.
- Remote Host browses SSH hosts as well as deployment servers, groups servers, and compares and syncs files.

### AI agents

- Conversations show edit previews, a summary of what each turn changed, plans, background tasks and notices; the changed files are listed above the composer.
- Agent Setup installs and updates agent CLIs, also on remote hosts. New built-in agents: Google Antigravity, Jcode and CodeBuddy Code.
- Fork a running task, import earlier sessions, run attempts in separate worktrees, and drop files, pictures and PDFs into the composer.
- Automations have a group of their own and can set effort and context window. Commands can be blocked per project.
- MCP: find implementations, type hierarchy, test run points, Git Log filters and permissions for single tools.
- While an agent tab is in front, agents can read the last editor selection.

### Plugins

- Plugins can add tool windows, settings pages, run configuration types, editor decorations, hover cards, panes in the Project view, Git branch commands, database menus, clone sources and rename providers.
- Linked plugins reload when their files change.

### Tools

- Database: columns in the tree, table sizes, WHERE and ORDER BY in tables, diagrams of foreign keys, table colours, a Record, Value and Aggregates panel, column lists for `SELECT *`, SQL scripts on several data sources, Windows sign-in for SQL Server.
- HTTP client: pre-request and response scripts, `import` and `run`, Copy as cURL and JSON checks. An Endpoints window lists the project's HTTP endpoints.
- Docker: container terminals, Push Image, live charts, and CPU and memory limits of dev containers.
- Run and debug: a Run Targets page, import of JetBrains run configurations, environment files, exception filters before the first session, marked objects, heap and thread inspection, Java Flight Recorder.
- Android and Xcode: Android debugging on the active device and Xcode test schemes.
- Terminal: inline images, detachable panels, and new tabs that find the project's SDKs.

### Workbench and settings

- The main menu, settings, dialogs and tool windows are available in Russian.
- Linux and Windows: Ctrl shortcuts for the actions that needed Super, and keymaps of other editors.
- Switch between project windows, hide or maximize tool windows, Quick Lists, context menus that filter as you type, and contexts restored with the branch.
- Find in Files: scopes, recent masks, import filter and export.
- Settings import from JetBrains IDEs and sync through WebDAV or a folder of a repository.

### Changed

- The Build tool window opens only when a build has errors.
- The preview tab is off by default.
- Trusted projects use their own TypeScript.

### Performance

- Faster indexing, file watching, search, Git status, blame, Git Log refresh and terminal output, with less memory.
- Java modules compile in parallel.
- Language servers of front-end projects use less memory.

### Fixed

- Git: case-only renames, decomposed file names on macOS, commit message encodings, partial clones, LFS images, and nested or symlinked repositories.
- Files: saving keeps links, permissions and extended attributes; copy, paste and undo no longer lose or alter files.
- Settings: an invalid value is dropped with a warning instead of the whole file.
- A debugger stop in a background tab is no longer hidden behind a tool window.
- The Gradle and Maven windows no longer stay empty after a project is trusted.
- Open in New Window opens only the chosen file, not the other window's tabs.
- Agent View Options changed in quick succession keep the last choice.
- The usages list stays open when a replace finishes, tabs of files missing from a replaced folder close, and the merge resolver no longer shows an error in place of a conflict.
- A background event that arrives while the app quits no longer crashes it.
- Agents: imported sessions open with their history, and a hanging version check no longer stops the agents from loading.
- Agents: the settings list of an agent no longer stays marked as refreshing when its answer arrives late.
- Agents: a rollback never writes through a symlink.
- Database: scripts are split correctly around literals and routine bodies, a console keeps its transaction and temporary tables, and Stop cancels at once.
- .NET: the Unit Tests window lists the tests of a project that was just trusted.
- Remote Host shows an SSH configuration as soon as it is added.
- Database: a data source added while the list is still being read no longer disappears from it.
- Database, Windows: a data source is saved also while its file is being read.
- Plugins: a question asked from a plugin's settings page appears above Settings.
- Notebooks: a long output no longer stops the kernel, and a notebook changed on disk is reloaded.
- Switching the GitHub account of a project twice in a row keeps the last choice.
- Security: plugins run on wasmtime 51.0.2, with the fixes of RUSTSEC-2026-0633 to 0648.
- Files the IDE compiles and scripts it writes are in a temporary folder only the current user can open; downloaded tools need HTTPS and a checksum.
- Windows: Stop sends Ctrl+C before ending a console program, a cancelled Git command also ends what its hooks started, and Open in Associated Application works.

## [0.2.0] - 2026-12-08

Language support, Git and GitLab, Settings, mobile and C/C++ tooling for the native app. This release also removes the old Tauri app and web frontend from the repository.

### Languages

- Rust and Cargo: Rust expressions under lldb-dap, rebuild over a running debuggee, a Cargo run form, nextest, doctests and benches (#186).
- Go: test and benchmark gutter, go.mod actions, Delve goroutines, remote and core-dump debugging, gopls assists (#203).
- Kotlin and Gradle: Gradle tool window, dependency analyzer, build script assists, Go to Test, Kotest, Kotlin Multiplatform and exception breakpoints (#204).
- Python: interpreter in the status bar, runs and tests, debugpy, environments, packages, console, plots, intentions and New Python Project (#205).
- TypeScript: TSX, code intelligence through vtsls, `tsc` project errors and running `.ts` files (#208).
- YAML: schemas, navigation, Structure, Helm and a schema widget (#210).
- Ruby: code intelligence, tests, debugging, Bundler, Rails navigation and the IRB console (#312).
- Swift packages: sourcekit-lsp, gutter runs and test tree, debugging, build, dependencies, SwiftLint and coverage (#313).

### Git and GitLab

- Git and GitHub: remotes, tags, annotate, accounts, clone, share, worktrees, patches, rebase plan, submodules, directory and image diff, Actions and pull requests (#131).
- GitLab: accounts, clone, share, merge requests, pipelines, references and snippets (#209).

### Settings

- A Settings window (Cmd+, / Ctrl+Alt+S) with a page tree, search, Global and This project scopes, and Reset, Cancel, Apply and OK (#207).

### Workbench

- New themes (Solarized Light and Dark, High Contrast, red-green vision adjustment), rainbow brackets, memory indicator, background image, view modes, toolbar dialog and Vim support (#211).
- Rerun while a configuration is starting, single instance per data directory, recovered files that are gone from disk, Problems and double Shift (#206).

### Integrations

- Project trust, What's New, Run Anything, scratch files, HTTP client, database, Docker, MCP, templates, deployment, notebooks and plugins (#202).

### AI agents

- The Agent window gains a conversation view and a task list (#311).
- Automations and session schedules in the Agent window (#351).

### Mobile

- Logcat tool window, Android emulators, run and debug on a device, and the iOS Simulator log (#315).

### C and C++

- CMake, Make and Meson projects, clangd, tests, debugging and memory checks (#356).

### Fixes

- Go, YAML, TypeScript, Python, Kotlin and Gradle: fixed crashes on non-ASCII text, wrong targets for dependency updates, Go to Test, golangci-lint and pprof, run and debug configurations with program arguments and working directories, the Python console, intentions and packages, ktlint, inspections and the thread dump (#338, #339, #340, #341, #352, #353, #354, #355).
- Rust: Debug from the Cargo window and gutter, Cargo window reload, completion sources, debugging nextest and toolchain test configs, the stop-running-binary prompt, RUST_BACKTRACE, debugger views per session, native watchpoints, JVM attach and late auto-imports (#366, #373, #375).
- Git, GitHub and GitLab: Share, remotes, push, directory compare, image diff, pull requests, Create and Apply Patch, rebase plan, rebase and merge abort, Apply Suggestion, accounts and merge request titles (#362, #365, #367).
- Settings and Workbench: settings sync, project scope, keymap, list fields, editor font size, Vim engine, Presentation mode, toolbar dialog and dialogs in Zen modes (#359, #363).
- Integrations: database, MCP and trust dialogs, deployment secrets, plugin consent, workspace, notebooks, Run Anything and Remote Host (#357, #358).
- Single instance, recovered files, Save As, encodings and macOS signing entitlements (#364).
- Swift: with Swift 6.3 and later, Build no longer lists the build tool's "failed with a nonzero exit code" and "Build failed" lines as errors of their own next to the compiler's errors.

### Removed

- The old Tauri desktop app, its web frontend and the crates only it used. The native GPUI app is the only app this repository ships (#377).

### Build and release

- Releases are built by GitHub Actions instead of on a local machine: the macOS arm64 DMG as before, and a Linux x86_64 tarball (binary, desktop entry, icon and an `install.sh` for `~/.local`), each with a `.sha256` file (#314).
- The app builds on Linux. On Linux it keeps its settings in `~/.config/io.github.pecnikas.openidea-gpui` and its data in `~/.local/share/io.github.pecnikas.openidea-gpui` (or under `$XDG_CONFIG_HOME` and `$XDG_DATA_HOME`), and its windows carry the app id `io.github.pecnikas.openidea-gpui`, so desktops match them to the desktop entry. The Linux build is compiled and its tests run in CI; it has not been tried on a Linux desktop yet (#314).
- CI moves to `macos-15`, runs the Subversion and remaining workspace tests, and a release reuses an existing draft (#317).
- GitHub Actions dependencies updated (#316).

## [0.1.1] - 2026-12-07

Small follow-up to 0.1.0.

### Changed

- The app now names itself OpenIDEA GPUI on the welcome screen, in window titles and in the macOS app menu.
- New app identity `io.github.pecnikas.openidea-gpui` (bundle id and settings folder). On the first start, 0.1.1 moves the 0.1.0 folder `~/Library/Application Support/ai.l0ng.openidea.gpui` to `~/Library/Application Support/io.github.pecnikas.openidea-gpui`, so settings, recent projects, local history and bookmarks carry over. The official OpenIDEA app's folder is never touched.
- Python tools installed into the old folder (ruff, the Python language servers) are reinstalled on demand, because their venvs pointed at the old path.

### Upgrading from 0.1.0

- Quit 0.1.0 before the first start of 0.1.1.
- macOS sees 0.1.1 as a new app: privacy prompts and saved window state start fresh, and the first start reads the login shell PATH once more.

Tested on macOS 27.2.1 (Apple Silicon).

## [0.1.0] - 2026-12-07

First release of OpenIDEA GPUI, an unofficial native front end for OpenIDEA, drawn with GPUI instead of a WebView. It reuses OpenIDEA's Rust backend crates, with some changes for Java, Kotlin and Gradle, so editing, language servers, debugging, git and search come from the official app. This is not a release of the OpenIDEA project.

### Highlights

- Native window, no WebView: GPU-drawn editor, tool windows, popups and dialogs.
- Rust, Go, Kotlin and Java support, including Gradle multi-module projects.
- Side-by-side diff viewer with hunk staging, Commit window with Shelf and Stash, Git Log, inline blame.
- Debugger with breakpoints dialog and session tabs, run configurations, test tree, terminal with splits and find.
- Search Everywhere, Find in Files, Structure, Bookmarks, TODO, Problems.
- Several project windows in one process; unsaved files are recovered after a crash.
- Own settings folder (`~/Library/Application Support/ai.l0ng.openidea.gpui`), so it runs next to the official OpenIDEA without sharing its state.

### Parity with the WebView version

Tracked in a matrix of 171 rows, each one a visible element or behaviour of the WebView app.

- Core rows (134): 128 seen working on screen in the release build.
- All rows (171): 163 done, 8 partial.
- The other 6 core rows are partial: they need a check by hand and have not had one yet: multiple carets with held modifiers (Alt+Shift+click, rectangular selection by mouse), tab-list type-ahead, mouse buttons 4/5 and swipe for Back/Forward, double Shift, speed search in the tree, GitHub checks in Git Log.

### Known limits

- Tested on macOS 27.2.1 (Apple Silicon) only.
- Not notarized, ad-hoc signed.
- Rust debugging through lldb-dap uses C syntax for conditions and expressions.
- Run on a running configuration opens a second tab.
- No settings window, plugins, databases, Docker, notebooks or remote development in this version.
- Refactorings beyond rename and Local History are included but were outside the parity matrix and are not checked on screen.

### Credits

Based on OpenIDEA by l0ng-ai (Apache-2.0), built on GPUI from Zed and gpui-component by Longbridge (both Apache-2.0). Not affiliated with or endorsed by the OpenIDEA authors. See NOTICE and THIRD_PARTY_LICENSES.md.

[Unreleased]: https://github.com/Pecnikas/openidea-gpui/compare/v0.5.0...HEAD
[0.5.0]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.5.0
[0.4.0]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.4.0
[0.3.0]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.3.0
[0.2.0]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.2.0
[0.1.1]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.1.1
[0.1.0]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.1.0
