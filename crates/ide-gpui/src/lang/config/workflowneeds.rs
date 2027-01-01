//! `needs:` of a GitHub Actions workflow that can never be met: a job the workflow does not have, and jobs that wait
//! for each other.

use crate::edit::editor::DocView;
use gpui_kit::{Context, Task};
use ide_host::formats::needs::{self, Problems};
use std::path::Path;
use std::time::Duration;

pub use ide_host::formats::needs::{CYCLIC, UNDEFINED};
const DELAY: Duration = Duration::from_millis(300);

pub fn applies(path: &Path) -> bool {
    let file = |p: &Path, name: &str| p.file_name().is_some_and(|n| n == name);
    path.extension().is_some_and(|e| e == "yml" || e == "yaml")
        && path.parent().is_some_and(|dir| file(dir, "workflows") && dir.parent().is_some_and(|d| file(d, ".github")))
}

fn problems(text: &str) -> Problems {
    needs::problems(crate::edit::typing::smartkeys::syntax(), text, &crate::app::locale::message)
}

/// Checks the file again once the text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if applies(&view.path) {
        view.workflow_needs = Some(run(now, cx));
    }
}

fn run(now: bool, cx: &mut Context<DocView>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let Ok(text) = this.update(cx, |v, cx| v.text(cx)) else { return };
        let checked = text.clone();
        let found = cx.background_executor().spawn(async move { problems(&checked) }).await;
        this.update(cx, |v, cx| {
            if v.text(cx) != text {
                return;
            }
            let path = v.path.clone();
            v.intel.clone().update(cx, |i, cx| {
                i.publish(path.clone(), UNDEFINED, found.undefined, cx);
                i.publish(path, CYCLIC, found.cyclic, cx);
            });
        })
        .ok();
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::Diagnostic;

    /// The undefined names and the cycles of a workflow with these jobs and what each needs.
    fn found(jobs: &[(&str, &str)]) -> (Vec<String>, Vec<String>) {
        let mut text = "on: push\njobs:\n".to_owned();
        for (job, needs) in jobs {
            text.push_str(&format!("  {job}:\n    needs: [{needs}]\n    runs-on: x\n"));
        }
        let after = |d: &Diagnostic, mark: &str| d.message.split_once(mark).unwrap().1.trim_matches('\'').to_owned();
        let p = problems(&text);
        (
            p.undefined.iter().map(|d| after(d, "no job ")).collect(),
            p.cyclic.iter().map(|d| after(d, "dependency: ")).collect(),
        )
    }

    #[test]
    fn jobs_the_workflow_does_not_have_are_found() {
        let (missing, cycles) = found(&[("build", ""), ("test", ""), ("deploy", "Build, tests, test")]);
        assert_eq!((missing, cycles), (vec!["tests".to_owned()], vec![]));
        let at = problems("jobs:\n  a:\n    needs: nope\n").undefined[0].range;
        assert_eq!((at.start.line, at.start.col, at.end.col), (2, 11, 15));
    }

    #[test]
    fn jobs_that_wait_for_each_other_are_found() {
        assert_eq!(found(&[("a", "a")]).1, ["a → a"]);
        assert_eq!(found(&[("a", "b"), ("b", "c"), ("c", "a")]).1, ["a → b → c → a", "b → c → a → b", "c → a → b → c"]);
        // `d` waits for a cycle without being in it; `b` and `c` share a dependency.
        assert_eq!(found(&[("a", "b"), ("b", "a"), ("d", "a")]).1.len(), 2);
        assert_eq!(found(&[("a", ""), ("b", "a"), ("c", "a"), ("d", "b, c")]).1, [] as [&str; 0]);
    }

    #[test]
    fn nothing_is_said_about_yaml_that_does_not_parse() {
        assert_eq!(problems("jobs:\n  a:\n    needs: [b\n  b: {\n"), Problems::default());
    }

    #[test]
    fn workflows_are_told_by_their_folder() {
        assert!(applies(Path::new("/r/.github/workflows/ci.yml")));
        assert!(!applies(Path::new("/r/workflows/ci.yml")));
        assert!(!applies(Path::new("/r/.github/dependabot.yml")));
    }
}
