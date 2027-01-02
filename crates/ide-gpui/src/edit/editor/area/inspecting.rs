//! Files looked at for an agent: opened without a tab, so that the checks that run in an editor see them, and let go of
//! once those have answered.

use super::*;
use ide_core::Diagnostic;

/// How often the problems of such a file are looked at.
const STEP: Duration = Duration::from_millis(100);
/// Without a change for this long the checks are taken to have answered: most rest for
/// [`CHECK_DELAY`](crate::code::analysis::CHECK_DELAY) first.
const QUIET: Duration = Duration::from_millis(1200);
/// A slow check, one that starts a program for instance, is not waited for any longer.
const LIMIT: Duration = Duration::from_secs(12);

impl EditorArea {
    /// The problems that the Problems window lists for `path` when it is open; `None` when it cannot be opened.
    pub fn inspect_file(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<Vec<Diagnostic>>> {
        let intel = self.services.intel.clone();
        let of = |area: &Self, path: &Path, cx: &App| area.tabs.iter().find(|t| t.read(cx).path == path).cloned();
        if let Some(tab) = of(self, &path, cx).filter(|tab| !self.diff_opened.contains(tab)) {
            let path = tab.read(cx).path.clone();
            return Task::ready(Some(intel.read(cx).diagnostics_for(&path)));
        }
        self.inspecting.push(path.clone());
        self.open_behind(path.clone(), window, cx);
        cx.spawn(async move |this, cx| {
            let (mut claim, mut found, mut rest, mut waited) = (None, Vec::new(), Duration::ZERO, Duration::ZERO);
            while waited < LIMIT && rest < QUIET {
                cx.background_executor().timer(STEP).await;
                waited += STEP;
                let now = this
                    .update(cx, |this, cx| {
                        let tab = of(this, &path, cx)?;
                        claim.get_or_insert_with(|| this.claim_hidden(&tab, cx));
                        Some(this.services.intel.read(cx).diagnostics_for(&path))
                    })
                    .ok()?;
                let Some(now) = now else { continue };
                rest = if now == found { rest + STEP } else { Duration::ZERO };
                found = now;
            }
            let opened = claim.take().is_some();
            this.update(cx, |this, cx| {
                // Another call may look at the same file.
                if let Some(i) = this.inspecting.iter().position(|p| *p == path) {
                    this.inspecting.swap_remove(i);
                }
                this.sweep_diff_tabs(cx);
                // The list of closed tabs is the user's: this was none.
                if let Some(i) = this.closed.iter().rposition(|p| *p == path).filter(|_| of(this, &path, cx).is_none())
                {
                    this.closed.remove(i);
                }
            })
            .ok()?;
            opened.then_some(found)
        })
    }
}
