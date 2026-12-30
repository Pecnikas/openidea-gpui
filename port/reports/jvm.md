# Lane JVM: final report

Branch `w6/jvm`, head `fd1b8bf5786c1be2afdd17e522a9e74e7edd85c7`, pushed. origin/main 74423a290a (PR 678) is merged in. Of 74 commits: 63 done, 4 already here, 5 skipped, 2 unfinished. Ready to merge; see "Not verified" and "Decisions".

## Done (63)
Maven and build
- 714bb9d1cc (+ 3255f98b8f, its test): reloading a project clears the last build's warnings from its files
- 1bd16921f1: with maven.test.skip=true, running or recompiling a test still compiles it
- 6e72f3f951: stray .groovy/.kt/.scala files no longer push a Maven Run/Debug out of the fast build
- 1ede130de1: Generate Maven Wrapper, Download Sources for one dependency, JVM options for Maven
- 3bc219fe72: delegated launches use a linked project's current classes. Differs: the other reactor is cleaned only when a source of its last build is gone, not when nothing is known, because `clean` deletes the whole build folder
- a65dcaf303: sources and Javadoc for versions containing "+"
- 1e5866fe2b, a934604fe3, eea8066f98, 24ee1aa9b2, 4024105836: profiles activated by java.specification.version, separator properties, properties in <jdk>, ${packaging} or ${maven.multiModuleProjectDirectory} bring in their modules
- f71c5c86e7: find usages of a Maven property, jump to its value
- 51c72e4646: a dependency JAR rewritten with the same bytes no longer recompiles everything
- 13bae62b4a: Surefire settings are read before the first sync
- 3e40be7054: Offline Mode also applies to IDE builds and before-launch builds
- 949abea9f4: files an annotation processor writes from one source stay incremental
- 8193687a70: the same for Hibernate's metamodel generator before 5.4
- 26e3891376: Windows + JDK 8: each class path folder is read once per compile
- 4e441f70da: wrapper version is right when a mirror URL has apache-maven- in a folder name
- 17a9d90a67, a04faec561: the local repository is the last maven.repo.local, or the one the Maven installation names
- 6d185de9d7: a dependency whose POM is missing is named after a reload
- 2a5dae1981: module and parent paths with a leading slash work
- 652ca4d5a7: managed versions of a POM are looked up in one walk
- 9f1be310f5 (+ 0b98f3ac93, its test): JAR artifacts can unpack libraries into the JAR. Only through `projectStructure.artifacts` in .openidea/settings.toml; there is no Artifacts page here
- ee1a18292b: dependencies on modules open in the same workspace use those modules, not installed JARs. The module is compiled together with its consumer, so its output is never taken unchecked. Ambiguous coordinates, other build settings and delegated projects resolve as before. A test checks that a Git-tracked target/classes is neither written nor read

Java and Gradle
- 496b464552, 3715b3d59e, 956cc1fdd8, 710bc60cf6, bff1c696bd, 4ae46e3e90: project JDK read correctly from Gradle (semicolons, comments, split lines, property reads) and POMs (comments, relativePath)
- 4cb371b8ad: JDKs beside JAVA_HOME are found
- 79fb198def, 6f6b7eca1a: --class-path=… is shortened too; line breaks survive argument files
- aed80fbf22, 01c1cd1259: Hard wrap at works with jdtls and java-analyzer
- 5ee7ae2ffe: a Gradle JVM that is too new is told apart from one too old
- 16eac6539c: java-analyzer knows explicitly linked external Maven projects
- b00edb38c2: without a language server, Go to Declaration picks the method by the receiver's type
- 80583dae2c: Copy String Concatenation Text keeps parts after comments
- 66efc9117c: splitting for-loop variables keeps the loop correct

Spring and Tomcat
- f33fedac7e, 741ba21fc3, e44c272191, 0720218307, 3a9e998fbf, f23b878e61, ce873751ea, adea4cd848: generated HTTP requests follow default profiles, relaxed names, escaped backslashes, SSL aliases, empty context path, last value, SSL bundles/PEM, named Map parameters
- c1bc374221: YAML keys with unquoted Maven placeholders are read
- 6d8351eadb: from a key in an open YAML to the code that reads it by name
- 70406320be, 4332db101e: faster configuration index; bounded walks of types that refer to each other
- cf40220b82: the WAR is rebuilt after another Maven profile is chosen

Android, Logcat, scaffolding
- 4fdcc49778: Logcat resumes when a device reconnects
- 114c85c57a: regex and negated keys in the filter's completion (the list already stayed still)
- d74ec16ffa: Build Variant respects a flavour's isDefault
- acebdac325, c97b4ab578, ab21157dd7: New Project > Maven Archetype, popular ones first, with a filter field

Own fixes for bugs found on the way: Generate Maven Wrapper crashed from the action search; its progress text stayed English in the Russian UI; a shut-down iOS simulator stayed in the Logcat picker; an error shared by several modules was listed repeatedly.

## Already here (4)
834413c14f (caret set at once), 8ef8927681 (one reload covers all projects), ce82346843 (build results offer nothing to turn off), ed9a4d16d6 (depth limit; test added).

## Skipped (5)
- 0074d2a987: the cost is the web view's
- 512ca7fad1: extends android_env/classpath.gradle, absent here
- c252283798: no Build > Sync tab here
- f0af6b9ae4: java_library_constants has no caller in the app
- 66b958af97: import fixes are recognised by their edit here, not by title

## Unfinished (2, not in the branch)
- 8c232417c5: sharing concurrent identical POM loads. Needs invalidation hooks; benefit not measured here
- 2f983ef616: Maven beside a Gradle build with the IDE's Java build. Speed only, rewrites build records

## Decisions
1. Selecting Maven Archetype in New Project downloads Maven Central's catalogue (about 19 MB, at most once a day, cached in ~/.cache/openidea). New network traffic, but the user starts it. Recommend: keep.
2. ee1a18292b changes which classes win when a matching module is open. Recommend: keep, name it in the notes.
3. A settings page for artifacts. Recommend: later, own change.
4. 2f983ef616 and 8c232417c5. Recommend: separate reviewed change for the first; measure before doing the second.
5. Some ported commit messages carry upstream "Closes/Fixes #14541, #14648, #14786, #15224". If this repository has issues with those numbers, a merge into main would close them. Recommend: check before merging.

## Tests
- `cargo fmt --all --check`: clean at the head.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: rc=0 at c3df2891f5. The only later commit changes one line of ru.json.
- `cargo-test-each.sh --skips .github/linux-test-skips.txt ide-core ide-language ide-lsp ide-run ide-sdk ide-scaffold ide-android-preview ide-build` at c3df2891f5: 3640 passed, 1 failed (build_tools_get_the_console_encoding…, on the brief's list)
- same for ide-host at c3df2891f5: 2668 passed, 2 failed (vcs_remotes_clipboard_and_open_url, go_vet cancelling_kills_the_running_go…, both on the brief's list)
- `cargo test -p ide-gpui --lib` at the head: 2292 passed, 2 failed (keeps_old_when_the_rename_fails, the_gradle_jvms_get_the_agent_alone, both on the brief's list)
- ide-gpui, all integration files except `everything`, run with cargo test in batches of 8 with the same skips: 1973 passed, 16 failed. The first 40 or so files ran before the ru.json line changed.
  - 12 need rust-analyzer, which is not installed here (on the brief's list)
  - gradle_init_scripts run_debug_and_test_scripts…: Maven Central answered 429, twice. So this test has NOT passed on this branch
  - agent_review a_created_file_is_deleted… and django a_flask_endpoint…: timed out once in the batch, passed twice alone. Flaky under load; cause not investigated
  - debug attach_to_process_lists_filters…: fails every time (3 of 3), no stop after attaching with the real lldb-dap. My diff does not touch the debugger, but I did NOT run it on main. Please compare with main's CI
- java/java-usages/tests/configuration.py on JDT LS 1.63.0, JDK 25: rc=0 (before the ee1a work, which doesn't touch java/). java-usages and java-build JARs were rebuilt from source.

## Not verified
- ide-gpui `everything` was not run; CI's `alone` shard does.
- Nothing ran on Windows or macOS.
- Android: only a fake adb, no real device; nothing that needs dl.google.com.
- The java-analyzer and jdtls formatter tests against real servers are ignored tests and were not run.
- ee1a18292b was tested through real Maven/JDK builds in tests (12 passed), not by hand in the app. In the app I looked at the missing-POM banner, the Maven project menu and New Project > Maven Archetype, in both themes.

## To try by hand
Windows
1. JDK 8 Maven project: build, change one class, build again; it should be quick and correct (26e3891376).
2. Run a Java project with a very long class path (79fb198def, 6f6b7eca1a).
3. Two JDKs side by side in one folder, JAVA_HOME on one: the other is offered.
4. Maven tool window > Generate Maven Wrapper, then build with mvnw.cmd.
Windows and macOS
5. Two Maven projects in one workspace, one depending on the other at the same version: change a method in the library, run the app without `mvn install`; the change shows. Then Git-track the library's target/classes: Git must show no change there after a build.
6. New Project > Maven Archetype: filter, create, open.
7. Android device with Logcat open: unplug and replug, the log continues. On macOS also shut down an iOS simulator: it leaves the picker.
8. Offline Mode on, then build and run.

## Proposed changelog lines
- Maven: New Project from an archetype, Generate Maven Wrapper, Download Sources for one dependency, JVM options for Maven, find usages of properties and jump to their value.
- Maven: a dependency on a module open in the same workspace uses that module instead of the installed JAR. Offline Mode applies to every build, and a dependency whose POM is missing is named after a reload.
- Maven: more profile conditions, local repository settings and module paths are read as Maven reads them.
- Java builds recompile less with annotation processors, Hibernate's metamodel and rewritten dependency JARs.
- Java: Hard wrap at works in Reformat Code, the project JDK is detected in more Gradle and Maven files, and JDKs beside JAVA_HOME are found.
- Spring: generated HTTP requests follow the server's profile, SSL and context path settings; keys in an open YAML lead to the code that reads them.
- Tomcat: the WAR is rebuilt after another Maven profile is chosen.
- Android: Logcat resumes when a device reconnects and its filter completes regex and negated keys; the default Build Variant follows isDefault.
- JAR artifacts can include their libraries unpacked (`projectStructure.artifacts` in .openidea/settings.toml).
