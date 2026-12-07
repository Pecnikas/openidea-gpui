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
