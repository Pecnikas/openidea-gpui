//! Tests of an Xcode project from the editor: XCTest, XCUITest and Swift Testing in a file that a test target of the
//! project compiles run through `xcodebuild test -only-testing:<target>/…`.

use crate::exec::targets::{Kind, Target};
use ide_run::RunConfig;
use ide_run::test_targets::{TestTarget, test_config, test_target_of};
use std::path::{Path, PathBuf};

/// The project folder of `file`, which is at `rel` in it.
fn project_of(file: &Path, rel: &str) -> Option<PathBuf> {
    let depth = rel.split(['/', '\\']).filter(|s| !s.is_empty() && *s != ".").count();
    Some(file.ancestors().nth(depth)?.to_path_buf())
}

/// The test target of an Xcode project that compiles `file`.
pub fn owner(file: &Path, rel: &str) -> Option<TestTarget> {
    test_target_of(file, &project_of(file, rel)?)
}

/// Runs the test or suite `target` of `file`, whose text is `text`.
pub fn config(target: &Target, file: &Path, rel: &str, text: &str) -> Option<RunConfig> {
    let owner = owner(file, rel)?;
    if crate::lang::native::quick::is_group(target) {
        let examples = crate::lang::native::quick::examples(text, target);
        return test_config(&owner, &examples, &format!("Test {}", target.name));
    }
    let mut path = target.path.clone();
    if target.kind == Kind::Test && !crate::lang::native::swift::is_xctest(text, &target.path) {
        // Swift Testing knows a test by its whole name, `adds(_:to:)`; XCTest by that of the method alone.
        *path.last_mut()? = signature(text, target.row as usize)?;
    }
    test_config(&owner, &[path], &format!("Test {}", target.name))
}

/// `func adds(_ a: Int, to b: Int = 0)` at the line `row` → `adds(_:to:)`.
pub fn signature(text: &str, row: usize) -> Option<String> {
    let start: usize = text.split_inclusive('\n').take(row).map(str::len).sum();
    let code = crate::lang::native::swiftsource::blank(text);
    let blanked = code.get(start..)?;
    let at = blanked.find("func")? + "func".len();
    let open = at + blanked[at..].find('(')?;
    let name = text.get(start + at..start + open)?.split('<').next()?.trim().trim_matches('`');
    let mut labels = String::new();
    let (mut depth, mut first) = (0i32, true);
    for (i, c) in blanked[open..].char_indices() {
        match c {
            '(' | '[' | '{' | '<' => depth += 1,
            '>' if blanked[open..open + i].ends_with('-') => {}
            ')' | ']' | '}' | '>' => depth -= 1,
            ',' if depth == 1 => first = true,
            c if first && depth == 1 && (c.is_alphanumeric() || c == '_' || c == '@' || c == '`') => {
                let parameter = &blanked[open + i..];
                let parameter = &parameter[..parameter.find(':').unwrap_or(parameter.len())];
                let label = parameter.split_whitespace().find(|w| !w.starts_with('@')).unwrap_or("_");
                labels.push_str(label.trim_matches('`'));
                labels.push(':');
                first = false;
            }
            _ => {}
        }
        if depth == 0 {
            return Some(format!("{name}({labels})"));
        }
    }
    None
}
