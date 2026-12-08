//! Version Control (web: `pages/vcs/*.tsx`): Directory Mappings, Commit, Confirmation and Git, with
//! the options the native Git integration reads when it runs.

use crate::settings::{Opt, PageSpec, Section, groups};

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("vcs", groups::VCS, "Directory Mappings")
            .order(0)
            .keywords(&["vcs", "version control", "repository roots"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::list("vcs.mappings.added", "Added repository roots")
                    .hint("Comma-separated roots detection does not reach; relative to the project."),
                Opt::list("vcs.mappings.excluded", "Excluded repositories")
                    .hint("Comma-separated detected roots the IDE leaves alone."),
            ])),
        PageSpec::new("vcs.commit", groups::VCS, "Commit")
            .order(10)
            .keywords(&["commit message", "sign-off", "commit options"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::toggle("vcs.git.signOff", "Sign-off commits by default")
                    .hint("The Sign-off option of the Commit window starts checked."),
            ])),
        PageSpec::new("vcs.confirmation", groups::VCS, "Confirmation")
            .order(20)
            .keywords(&["confirm", "dialog", "drop commits"])
            .project_scope()
            .section(Section::plain(vec![Opt::toggle(
                "vcs.confirmation.confirmDropCommits",
                "Confirm before dropping commits",
            )])),
        PageSpec::new("vcs.git", groups::VCS, "Git")
            .order(40)
            .keywords(&["git executable", "update method", "rebase", "protected branches", "inline blame", "staging"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::text("vcs.git.executable", "Path to Git executable").hint("Empty: git on PATH."),
                Opt::select("vcs.git.updateMethod", "Update method", &[("merge", "Merge"), ("rebase", "Rebase")]),
                Opt::text("vcs.git.protectedBranches", "Protected branches")
                    .hint("Branch name globs, separated by ; — force push to them is prohibited."),
                Opt::toggle("vcs.git.inlineBlame", "Show inline blame for the current line"),
                Opt::toggle("vcs.git.stagingArea", "Enable staging area"),
            ])),
    ]
}
