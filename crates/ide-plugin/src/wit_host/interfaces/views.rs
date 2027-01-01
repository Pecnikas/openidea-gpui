//! `views`: tool windows, content tabs, terminals and reviews.

use crate::wit_host::*;

/// Validates and normalizes a plugin view stripe badge (API 1.21).
/// Text is limited to 4 characters with no control characters; `None`, `""`,
/// whitespace-only, or `"0"` clears the badge; numeric strings above 99 render as `"99+"`.
pub fn normalize_view_badge(badge: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = badge else {
        return Ok(None);
    };
    if raw.chars().count() > 4 {
        return Err("view badge is limited to 4 characters".into());
    }
    if raw.chars().any(char::is_control) {
        return Err("view badge must not contain control characters".into());
    }
    let text = raw.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        let count: u32 = text.parse().unwrap_or(u32::MAX);
        if count == 0 {
            return Ok(None);
        }
        return Ok(Some(if count > 99 { "99+".to_owned() } else { count.to_string() }));
    }
    Ok(Some(text.to_owned()))
}

impl views::Host for StoreData {
    fn open_terminal_session(&mut self, key: String, title: String, cmd: process::Command) -> Fallible<String> {
        self.open_keyed_terminal(key, title, cmd, None)
    }
    fn open_terminal_session_in(
        &mut self,
        key: String,
        title: String,
        cmd: process::Command,
        cwd: String,
    ) -> Fallible<String> {
        if let Err(e) = self.host.require_api("views.open-terminal-session-in", 18) {
            return Ok(Err(to_wit(e)));
        }
        self.open_keyed_terminal(key, title, cmd, Some(cwd))
    }
    fn write_terminal(&mut self, key: String, text: String) -> Fallible<()> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        if text.len() > MAX_STDIN_BYTES {
            return Ok(Err(wit::Error::Invalid("terminal write too large".into())));
        }
        Ok(self.host.write_terminal(self.window()?, &key, text, &self.cancel.token(), self.remaining()).map_err(to_wit))
    }
    fn open_content_tab(&mut self, tab: views::ContentTab) -> Fallible<()> {
        if let Err(e) = self.require_presentation_window() {
            return Ok(Err(e));
        }
        Ok(self
            .host
            .open_content_tab(self.window()?, tab.into(), &self.cancel.token(), self.remaining())
            .map_err(to_wit))
    }
    fn open_review_diff(
        &mut self,
        diff: views::FileDiff,
        key: String,
        path: String,
        review: views::DiffReview,
    ) -> Fallible<()> {
        if let Err(e) = self.require_presentation_window() {
            return Ok(Err(e));
        }
        Ok(self
            .host
            .require_api("views.open-review-diff", 24)
            .and_then(|()| self.open_diff_review(diff.into(), key, path, review.into(), None))
            .map_err(to_wit))
    }

    fn open_review_diff_at(
        &mut self,
        diff: views::FileDiff,
        key: String,
        path: String,
        review: views::DiffReview,
        line: u32,
        side: views::ReviewSide,
    ) -> Fallible<()> {
        if let Err(e) = self.require_presentation_window() {
            return Ok(Err(e));
        }
        let side = match side {
            views::ReviewSide::Left => crate::ReviewSide::Left,
            views::ReviewSide::Right => crate::ReviewSide::Right,
        };
        let at = crate::DiffPosition { line, side };
        Ok(self
            .host
            .require_api("views.open-review-diff-at", 25)
            .and_then(|()| self.open_diff_review(diff.into(), key, path, review.into(), Some(at)))
            .map_err(to_wit))
    }

    fn reply_diff_review(&mut self, request_id: String, reply: Result<views::DiffReview, String>) -> Fallible<()> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        let window = self.window()?;
        Ok(self
            .host
            .require_api("views.reply-diff-review", 24)
            .and_then(|()| self.host.reply_diff_review(window, &request_id, reply.map(Into::into)))
            .map_err(to_wit))
    }

    fn open_diff(&mut self, diff: views::ContentDiff, file_name: Option<String>) -> Fallible<()> {
        if let Err(e) = self.require_presentation_window() {
            return Ok(Err(e));
        }
        let diff = crate::FileDiff::from(crate::ContentDiff::from(diff));
        Ok(self.host.open_diff(self.window()?, diff, file_name, None).map_err(to_wit))
    }
    fn open_file_diff(&mut self, diff: views::FileDiff, file_name: Option<String>) -> Fallible<()> {
        if let Err(e) = self.require_presentation_window() {
            return Ok(Err(e));
        }
        Ok(self.host.open_diff(self.window()?, diff.into(), file_name, None).map_err(to_wit))
    }
    fn open_file_diff_at(
        &mut self,
        diff: views::FileDiff,
        file_name: Option<String>,
        line: u32,
        side: views::ReviewSide,
    ) -> Fallible<()> {
        if let Err(e) = self.require_presentation_window() {
            return Ok(Err(e));
        }
        let side = match side {
            views::ReviewSide::Left => crate::ReviewSide::Left,
            views::ReviewSide::Right => crate::ReviewSide::Right,
        };
        let at = crate::DiffPosition { line, side };
        let window = self.window()?;
        Ok(self
            .host
            .require_api("views.open-file-diff-at", 24)
            .and_then(|()| self.host.open_diff(window, diff.into(), file_name, Some(at)))
            .map_err(to_wit))
    }
    fn open_revision_comparison(&mut self, comparison: views::RevisionComparison) -> Fallible<()> {
        self.request_revision_comparison(comparison)
    }
    fn reply_content_tab(&mut self, request_id: String, reply: views::ContentTabReply) -> Fallible<()> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        Ok(self.host.reply_content_tab(self.window()?, &request_id, reply.into()).map_err(to_wit))
    }

    fn refresh(&mut self, view: String) -> wasmtime::Result<()> {
        self.host.refresh_view(&clip(view, 64));
        Ok(())
    }

    fn reveal(&mut self, view: String) -> Fallible<()> {
        if let Err(e) = self.require_presentation_window() {
            return Ok(Err(e));
        }
        let client = self.invocation.client.clone();
        Ok(self.host.reveal_view(client.as_deref(), &clip(view, 64), self.interactive).map_err(to_wit))
    }

    fn set_badge(&mut self, view: String, badge: Option<String>) -> Fallible<()> {
        if let Err(e) = self.host.require_api("views.set-badge", 21) {
            return Ok(Err(to_wit(e)));
        }
        let badge = match normalize_view_badge(badge.as_deref()) {
            Ok(badge) => badge,
            Err(msg) => return Ok(Err(wit::Error::Invalid(msg))),
        };
        let client = self.invocation.client.clone();
        Ok(self.host.set_view_badge(client.as_deref(), &view, badge).map_err(to_wit))
    }

    fn post_message(&mut self, view: String, message: String) -> Fallible<()> {
        if message.len() > MAX_VIEW_MESSAGE {
            return Ok(Err(wit::Error::Invalid(format!("messages are limited to {MAX_VIEW_MESSAGE} bytes"))));
        }
        if self.in_mcp_call && self.invocation.client.is_none() {
            return Ok(Err(wit::Error::Invalid("requires an open project window".into())));
        }
        let client = self.invocation.client.clone();
        Ok(self.host.post_view_message(client.as_deref(), &clip(view, 64), message).map_err(to_wit))
    }

    fn open_terminal(&mut self, title: String, program: String, args: Vec<String>) -> Fallible<()> {
        if !self.interactive
            && let Err(e) = self.require_presentation_window()
        {
            return Ok(Err(e));
        }
        if let Err(e) = self.require(Capability::Process(program.clone())) {
            return Ok(Err(e));
        }
        if args.len() > 256 || args.iter().any(|a| a.len() > 4096) {
            return Ok(Err(wit::Error::Invalid("too many or too long arguments".into())));
        }
        let cwd = self.invocation.workspace_root.clone();
        let client = self.invocation.client.clone();
        let title = clip(title, crate::runtime::MAX_TITLE);
        Ok(self
            .with_process_review(|s, review| {
                s.host.open_terminal(client.as_deref(), title, &program, args, cwd.as_deref(), review)
            })
            .map_err(to_wit))
    }

    fn open_log_tab(&mut self, key: String, title: String, log: views::ProcessLog) -> Fallible<()> {
        if let Err(e) =
            self.require_presentation_window().and_then(|()| self.require(Capability::Process(log.program.clone())))
        {
            return Ok(Err(e));
        }
        if let Err(message) = check_log_tab(&key, &title, &log) {
            return Ok(Err(wit::Error::Invalid(message)));
        }
        let Some(client) = self.invocation.client.clone() else {
            return Ok(Err(wit::Error::Invalid("a log tab opens from a command or event of a window".into())));
        };
        let log = crate::ServiceLog {
            program: log.program,
            args: log.args,
            toggles: log
                .toggles
                .into_iter()
                .map(|t| crate::ServiceLogToggle { id: t.id, label: t.label, args: t.args })
                .collect(),
        };
        Ok(self.with_process_review(|s, review| s.host.open_log_tab(&client, key, title, log, review)).map_err(to_wit))
    }

    fn open_location(&mut self, path: String, line: u32, column: u32) -> Fallible<()> {
        if let Ok(real) = sandbox::resolve_granted(&self.builtin_read_roots(), &path) {
            if !self.interactive
                && let Err(e) = self.require_presentation_window()
            {
                return Ok(Err(e));
            }
            return Ok(self.host.open_location(self.client(), &real, line, column).map_err(to_wit));
        }
        if !self.interactive
            && let Err(e) = self.require_presentation_window()
        {
            return Ok(Err(e));
        }
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let Some(root) = self.invocation.workspace_root.clone() else {
            return Ok(Err(wit::Error::Invalid("no project is open in this window".into())));
        };
        let real = match sandbox::resolve_in_root(&root, &path) {
            Ok(real) => real,
            Err(e) => return Ok(Err(wit::Error::Invalid(e))),
        };
        let client = self.invocation.client.clone();
        Ok(self.host.open_location(client.as_deref(), &real, line, column).map_err(to_wit))
    }
}

impl settings::Host for StoreData {
    fn get(&mut self, key: String) -> wasmtime::Result<Option<String>> {
        let root = if self.invocation.global_settings { None } else { self.invocation.workspace_root.clone() };
        Ok(self.lookup(|this| this.host.setting(root.as_deref(), &clip(key, 128))))
    }

    fn open(&mut self, page: Option<String>) -> Fallible<()> {
        self.open_settings(SettingsTarget::Page(page.map(|p| clip(p, 128))))
    }

    fn open_permissions(&mut self) -> Fallible<()> {
        self.open_settings(SettingsTarget::Permissions)
    }
}

/// The limits of a log tab, the same a web view's `open-log-tab` has.
fn check_log_tab(key: &str, title: &str, log: &views::ProcessLog) -> Result<(), String> {
    let line = |s: &str, max: usize| !s.is_empty() && s.chars().count() <= max && !s.contains(['\0', '\r', '\n']);
    let args = |a: &[String]| a.iter().all(|a| a.len() <= 4096 && !a.contains('\0'));
    let total = log.args.len() + log.toggles.iter().map(|t| t.args.len()).sum::<usize>();
    let mut ids = std::collections::BTreeSet::new();
    if !line(key, 128) || !line(title, 256) {
        Err("a log tab's key (at most 128 characters) and title (256) are one nonempty line".into())
    } else if !line(&log.program, 256) || log.program.trim() != log.program {
        Err(format!("{:?} is not a program name", log.program))
    } else if log.toggles.len() > 32
        || log.toggles.iter().any(|t| !line(&t.id, 64) || !line(&t.label, 128) || !ids.insert(t.id.as_str()))
    {
        Err("at most 32 toggles, with unique ids (at most 64 characters) and labels (128)".into())
    } else if total > 256 || !args(&log.args) || log.toggles.iter().any(|t| !args(&t.args)) {
        Err("at most 256 arguments in all, of at most 4096 bytes each".into())
    } else {
        Ok(())
    }
}

/// Largest message between a plugin and its view's frame.
const MAX_VIEW_MESSAGE: usize = 8 << 20;

impl bindings::openidea::plugin::project_view_types::Host for StoreData {}

impl bindings::openidea::plugin::project_view::Host for StoreData {
    fn refresh(&mut self, view_id: String, directory: Option<String>) -> Fallible<()> {
        if let Err(error) = self.require(Capability::ProjectRead).and_then(|_| self.require_interactive()) {
            return Ok(Err(error));
        }
        Ok(self
            .host
            .refresh_project_view(self.client(), self.invocation.workspace_root.as_deref(), &view_id, directory)
            .map_err(to_wit))
    }

    fn select_in(&mut self, view_id: String, path: String, focus: Option<bool>) -> Fallible<()> {
        if let Err(error) = self.require(Capability::ProjectRead).and_then(|_| self.require_window()) {
            return Ok(Err(error));
        }
        Ok(self.host.select_in_project_view(self.window()?, &view_id, path, focus.unwrap_or(true)).map_err(to_wit))
    }
}

/// Paths belong to the UI machine, which can have a different OS than the plugin host.
pub(crate) fn validate_ui_path(path: &str) -> Result<(), wit::Error> {
    let b = path.as_bytes();
    let absolute = path.starts_with('/')
        || path.starts_with("\\\\")
        || (b.first().is_some_and(u8::is_ascii_alphabetic)
            && b.get(1) == Some(&b':')
            && matches!(b.get(2), Some(b'/' | b'\\')));
    if !absolute || path.len() > 8192 || path.chars().any(char::is_control) {
        return Err(wit::Error::Invalid("expected an absolute UI directory path of at most 8192 bytes".into()));
    }
    Ok(())
}

impl From<bindings::openidea::plugin::views::ContentAction> for crate::ContentAction {
    fn from(v: bindings::openidea::plugin::views::ContentAction) -> Self {
        Self { id: v.id, label: v.label, icon: v.icon, primary: v.primary, save: v.save }
    }
}

impl From<views::DiffReview> for crate::DiffReview {
    fn from(v: views::DiffReview) -> Self {
        Self {
            can_comment: v.can_comment,
            threads: v
                .threads
                .into_iter()
                .map(|t| crate::ReviewThread {
                    id: t.id,
                    start: t.start,
                    end: t.end,
                    side: match t.side {
                        views::ReviewSide::Left => crate::ReviewSide::Left,
                        views::ReviewSide::Right => crate::ReviewSide::Right,
                    },
                    resolved: t.resolved,
                    can_reply: t.can_reply,
                    can_resolve: t.can_resolve,
                    comments: t
                        .comments
                        .into_iter()
                        .map(|c| crate::ReviewComment { author: c.author, body: c.body, date: c.date })
                        .collect(),
                })
                .collect(),
        }
    }
}

impl From<bindings::openidea::plugin::views::ContentTab> for crate::ContentTab {
    fn from(v: bindings::openidea::plugin::views::ContentTab) -> Self {
        Self {
            key: v.key,
            title: v.title,
            file_name: v.file_name,
            language: v.language,
            content: v.content,
            read_only: v.read_only,
            actions: v.actions.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<bindings::openidea::plugin::views::ContentDiff> for crate::ContentDiff {
    fn from(v: bindings::openidea::plugin::views::ContentDiff) -> Self {
        let mut diff =
            Self { left: v.left, right: v.right, left_label: v.left_label, right_label: v.right_label, title: v.title };
        diff.clip_labels();
        diff
    }
}

impl From<bindings::openidea::plugin::views::FileDiff> for crate::FileDiff {
    fn from(v: bindings::openidea::plugin::views::FileDiff) -> Self {
        let mut diff =
            Self { left: v.left, right: v.right, left_label: v.left_label, right_label: v.right_label, title: v.title };
        diff.clip_labels();
        diff
    }
}

impl From<bindings::openidea::plugin::views::ContentTabReply> for crate::ContentTabReply {
    fn from(v: bindings::openidea::plugin::views::ContentTabReply) -> Self {
        Self {
            content: v.content,
            saved: v.saved,
            read_only: v.read_only,
            status: v.status,
            error: v.error,
            diff: v.diff.map(Into::into),
        }
    }
}

#[cfg(test)]
mod project_ui_tests {
    use super::{body_contains_secret_placeholder, validate_ui_path};
    #[test]
    fn validates_ui_paths_without_using_the_plugin_hosts_os() {
        for path in ["/work/repo", "C:/work/repo", r"C:\work\repo", r"\\server\share\repo"] {
            assert!(validate_ui_path(path).is_ok(), "{path:?}");
        }
        for path in ["repo", "C:repo", "/bad\npath", ""] {
            assert!(validate_ui_path(path).is_err(), "{path:?}");
        }
        assert!(validate_ui_path(&format!("/{}", "x".repeat(8192))).is_err());
    }

    #[test]
    fn detects_secret_placeholders_in_request_bodies() {
        assert!(!body_contains_secret_placeholder(None));
        assert!(!body_contains_secret_placeholder(Some(b"grant_type=client_credentials")));
        assert!(body_contains_secret_placeholder(Some(b"refresh_token={{secret:slack_refresh_token}}")));
        assert!(!body_contains_secret_placeholder(Some(b"\xFF{{secret:refresh_token}}")));
    }
}
