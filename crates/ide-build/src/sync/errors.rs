//! What to tell the user when a sync fails.

use crate::process::Output;

/// What a sync records when a *successful* child run's output was truncated: parsing a
/// truncated listing would silently produce an incomplete model, so it is surfaced, not hidden.
pub(crate) fn truncation_note(out: &Output) -> Option<String> {
    out.truncated.then(|| {
        format!(
            "the build printed more than the retained {} MiB of output; the model may be incomplete",
            crate::process::MAX_TEXT_BYTES / (1024 * 1024)
        )
    })
}

/// The first error line of a failed build's console text.
pub(crate) fn error_headline(text: String) -> String {
    let summary = error_summary(&Output { success: false, text, truncated: false });
    summary.lines().next().unwrap_or_default().to_owned()
}

/// The first error lines of a failed build, for the tool window.
pub(crate) fn error_summary(output: &Output) -> String {
    let text = &output.text;
    // The JVM's "could not find or load main class" (localized) when `gradlew` has no jar.
    if text.contains("org.gradle.wrapper.GradleWrapperMain") {
        return "gradle/wrapper/gradle-wrapper.jar is missing (often excluded by a `*.jar` rule in .gitignore). \
                Restore it, run `gradle wrapper` with an installed Gradle, or choose Distribution: Local installation \
                in Settings › Build, Execution, Deployment › Gradle."
            .to_owned();
    }
    if let Some(mut summary) = gradle_failure(text) {
        if output.truncated {
            summary.push_str("\n[the build printed more than the retained output; this summary may miss lines]");
        }
        return summary;
    }
    // sbt's compiler errors of a build definition (`/p/build.sbt:106: error: not found: value x`),
    // printed without an `[error]` prefix; the `[error]` lines after them only say `EvalException`.
    let definition: Vec<&str> =
        text.lines().map(str::trim).filter(|l| l.contains(".sbt:") && l.contains(": error: ")).take(4).collect();
    if !definition.is_empty() {
        let mut summary = definition.join("\n");
        if output.truncated {
            summary.push_str("\n[the build printed more than the retained output; this summary may miss lines]");
        }
        return summary;
    }
    let found = text
        .lines()
        .filter(|l| {
            let l = l.trim_start();
            l.starts_with("[ERROR]")
                || l.starts_with("[error]")
                || l.starts_with("FAILURE:")
                || l.starts_with("* What went wrong")
                || (l.starts_with("> ") && !l.starts_with("> Task ") && !l.starts_with("> Configure "))
        })
        .map(|l| {
            let l = l.trim_start();
            let mut l = l.strip_prefix("[error]").unwrap_or(l).trim();
            // Maven repeats the mark on the errors of a POM it can't read.
            while let Some(rest) = l.strip_prefix("[ERROR]") {
                l = rest.trim();
            }
            l
        })
        .filter(|l| {
            !l.is_empty()
                && !l.starts_with("Re-run Maven")
                && !l.starts_with("To see the full stack trace")
                // sbt's interactive retry prompt when project loading fails.
                && !l.starts_with("(r)etry")
        })
        // Maven's reactor summary and its links; the errors are between them.
        .filter(|l| {
            *l != "BUILD FAILURE"
                && !(l.contains(" FAILURE [") && l.contains("..."))
                && !["For more information about the errors", "-> [Help ", "[Help "].iter().any(|p| l.starts_with(p))
        })
        // Headings of the errors in the POMs.
        .filter(|l| {
            !l.starts_with("Some problems were encountered while processing the POMs")
                && !(l.starts_with("The build could not read ") && l.contains(" project"))
        });
    // Maven names the POM before its errors; the errors lead.
    let (mut lines, mut project) = (Vec::new(), None);
    for line in found {
        if line.starts_with("The project ") && (line.ends_with(" error") || line.ends_with(" errors")) {
            lines.extend(project.replace(line));
        } else {
            // Several modules can have the same error.
            if !lines.contains(&line) {
                lines.push(line);
            }
            lines.extend(project.take());
        }
        if lines.len() >= 4 {
            break;
        }
    }
    lines.extend(project);
    lines.truncate(4);
    let mut summary = if lines.is_empty() {
        text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("the build failed").trim().to_owned()
    } else {
        lines.join("\n")
    };
    if output.truncated {
        summary.push_str("\n[the build printed more than the retained output; this summary may miss lines]");
    }
    summary
}

/// Lines of one `* What went wrong:` section kept in a summary; the rest is in the sync log.
const FAILURE_LINES: usize = 12;

/// Gradle's `* What went wrong:` sections, root cause first. Gradle nests each cause under the
/// one it explains (`> Could not resolve all artifacts …` / `   > Could not resolve x` / `      >
/// Dependency requires …`), so the section's last `> ` line is the root cause; the section follows
/// it for context. A build that needs a newer JVM than Gradle runs on says so first, in the words
/// the IDE's JDK actions read ("needs JDK 25 or newer").
fn gradle_failure(text: &str) -> Option<String> {
    let mut sections: Vec<Vec<&str>> = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "* What went wrong:" {
            sections.extend(current.replace(Vec::new()));
            continue;
        }
        let Some(section) = current.as_mut() else { continue };
        // `* Try:`, `* Exception is:`, `BUILD FAILED`, and with several failures `2: Task failed …`
        // after a row of `=`.
        let numbered =
            trimmed.split_once(": ").is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if trimmed.starts_with("* ") || trimmed.starts_with("BUILD FAILED") || trimmed.starts_with("====") || numbered {
            sections.extend(current.take());
        } else if !trimmed.is_empty() {
            section.push(line.trim_end());
        }
    }
    sections.extend(current);
    sections.retain(|s| !s.is_empty());
    let first = sections.first()?;
    let cause = first.iter().rev().find_map(|l| l.trim_start().strip_prefix("> ")).unwrap_or_else(|| first[0].trim());
    let mut summary = String::new();
    if let Some(hint) = gradle_jvm_hint(text) {
        summary.push_str(&hint);
        summary.push('\n');
    }
    summary.push_str(cause);
    for section in &sections {
        if section.len() == 1 && section[0].trim().trim_start_matches("> ") == cause {
            continue;
        }
        summary.push_str("\n\n");
        summary.push_str(&section.iter().take(FAILURE_LINES).copied().collect::<Vec<_>>().join("\n"));
        if section.len() > FAILURE_LINES {
            summary.push_str("\n…");
        }
    }
    Some(summary)
}

/// "Gradle runs on Java 17, but this build needs JDK 25 or newer", when Gradle reports that the
/// build, a plugin or Gradle itself needs a newer JVM than the Gradle JVM, or that the Gradle JVM
/// is too new for this Gradle.
pub(super) fn gradle_jvm_hint(text: &str) -> Option<String> {
    const CLASS_VERSION: &str = "Unsupported class file major version ";
    // Groovy compiling a script reads the classes of the JDK it runs on: `BUG! exception in phase
    // 'semantic analysis' in source unit '_BuildScript_' Unsupported class file major version 65`,
    // in older Gradle versions `General error during conversion: Unsupported class file major version 65`.
    let too_new = text
        .lines()
        .filter(|l| l.contains("BUG! exception in phase ") || l.contains("General error during "))
        .find_map(|l| number_after(l, CLASS_VERSION)?.checked_sub(44));
    if let Some(java) = too_new {
        return Some(format!(
            "This Gradle version does not support Java {java}. Choose an older Gradle JVM or use a newer Gradle version."
        ));
    }
    // `Dependency requires at least JVM runtime version 25. This build uses a Java 17 JVM.` (a
    // plugin built for a newer Java, such as Fabric Loom), `Gradle requires JVM 17 or later to run.
    // Your build is currently configured to use JVM 11.`, `Run this build using a Java 25 or newer
    // JVM.` (Gradle's own advice), `Unsupported class file major version 69` (a plugin's Java 25 classes).
    let need = number_after(text, "requires at least JVM runtime version ")
        .or_else(|| number_after(text, "Gradle requires JVM "))
        .or_else(|| number_after(text, "Run this build using a Java "))
        .or_else(|| number_after(text, CLASS_VERSION).and_then(|v| v.checked_sub(44)))?;
    let have = number_after(text, "This build uses a Java ")
        .or_else(|| number_after(text, "Your build is currently configured to use JVM "));
    Some(match have {
        Some(have) => format!("Gradle runs on Java {have}, but this build needs JDK {need} or newer."),
        None => format!("Gradle runs on an older Java, but this build needs JDK {need} or newer."),
    })
}

/// The number right after the first `prefix` in `text`.
fn number_after(text: &str, prefix: &str) -> Option<u32> {
    let rest = &text[text.find(prefix)? + prefix.len()..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    rest[..digits].parse().ok()
}
