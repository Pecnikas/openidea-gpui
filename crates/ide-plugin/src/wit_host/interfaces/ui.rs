//! `ui`: notifications, status items, pickers, the clipboard.

use crate::wit_host::*;

pub(crate) const MAX_STATUS_TEXT: usize = 128;

pub(crate) const MAX_PICK_KEY: usize = 256;

/// Filters of a `ui.pick-file` dialog, and extensions of each.
const MAX_FILE_FILTERS: usize = 32;

/// Checks a status item's menu (`ui.set-status-item-menu`); the host checks that its commands are declared.
pub(crate) fn status_menu(entries: Vec<ui::StatusMenuEntry>) -> Result<Vec<crate::StatusMenuEntry>, wit::Error> {
    const MAX_ENTRIES: usize = 64;
    if entries.len() > MAX_ENTRIES {
        return Err(wit::Error::Invalid(format!("a status item menu has at most {MAX_ENTRIES} entries")));
    }
    let line = |text: &str, what: &str| {
        if text.trim().is_empty() || text.len() > 256 || text.chars().any(char::is_control) {
            Err(wit::Error::Invalid(format!("invalid menu {what} {text:?}")))
        } else {
            Ok(())
        }
    };
    let mut checked = Vec::with_capacity(entries.len());
    for entry in entries {
        checked.push(match entry {
            ui::StatusMenuEntry::Action(a) => {
                line(&a.label, "label")?;
                if let Some(description) = &a.description {
                    line(description, "description")?;
                }
                if a.argument.as_ref().is_some_and(|arg| arg.len() > 64 << 10) {
                    return Err(wit::Error::Invalid("a menu argument is limited to 64 KiB".into()));
                }
                crate::StatusMenuEntry::Action {
                    label: a.label,
                    description: a.description,
                    command: a.command,
                    argument: a.argument,
                }
            }
            ui::StatusMenuEntry::Separator => crate::StatusMenuEntry::Separator,
            ui::StatusMenuEntry::Header(label) => {
                line(&label, "header")?;
                crate::StatusMenuEntry::Header { label }
            }
        });
    }
    Ok(checked)
}

/// Checks `ui.notify` buttons; the host checks that their commands are declared.
fn notification_actions(actions: Vec<ui::NotificationAction>) -> Result<Vec<crate::NotificationAction>, wit::Error> {
    const MAX_ACTIONS: usize = 3;
    if actions.len() > MAX_ACTIONS {
        return Err(wit::Error::Invalid(format!("a notification has at most {MAX_ACTIONS} actions")));
    }
    let mut checked = Vec::with_capacity(actions.len());
    for a in actions {
        if a.label.trim().is_empty() || a.label.len() > 256 || a.label.chars().any(char::is_control) {
            return Err(wit::Error::Invalid(format!("invalid action label {:?}", a.label)));
        }
        if a.argument.as_ref().is_some_and(|arg| arg.len() > 64 << 10) {
            return Err(wit::Error::Invalid("an action argument is limited to 64 KiB".into()));
        }
        checked.push(crate::NotificationAction { label: a.label, command: a.command, argument: a.argument });
    }
    Ok(checked)
}

impl ui::Host for StoreData {
    fn notify(
        &mut self,
        level: wit::NotificationLevel,
        title: String,
        body: String,
        actions: Vec<ui::NotificationAction>,
    ) -> Fallible<()> {
        let actions = match notification_actions(actions) {
            Ok(actions) => actions,
            Err(e) => return Ok(Err(e)),
        };
        let (title, body) = (clip(title, MAX_TITLE), clip(body, 16 << 10));
        Ok(self.host.notify(self.client(), notification_level(level), title, body, actions).map_err(to_wit))
    }

    fn notify_project(
        &mut self,
        target: Resource<ProjectRes>,
        level: wit::NotificationLevel,
        title: String,
        body: String,
        actions: Vec<ui::NotificationAction>,
    ) -> Fallible<()> {
        let actions = match notification_actions(actions) {
            Ok(actions) => actions,
            Err(e) => return Ok(Err(e)),
        };
        let root = self.table.get(&target)?.root.clone();
        let (title, body) = (clip(title, MAX_TITLE), clip(body, 16 << 10));
        Ok(self.host.notify_project(&root, notification_level(level), title, body, actions).map_err(to_wit))
    }

    fn show_notification(
        &mut self,
        level: wit::NotificationLevel,
        title: String,
        body: String,
    ) -> wasmtime::Result<()> {
        let (title, body) = (clip(title, MAX_TITLE), clip(body, 16 << 10));
        // A plain notification has nothing the host could refuse.
        let _ = self.host.notify(self.client(), notification_level(level), title, body, Vec::new());
        Ok(())
    }

    fn set_status_item(&mut self, id: String, item: ui::StatusItem) -> wasmtime::Result<()> {
        let item = StatusItem {
            text: clip(item.text, MAX_STATUS_TEXT),
            tooltip: item.tooltip.map(|t| clip(t, 1024)),
            command: item.command.map(|c| clip(c, 128)),
            menu: Vec::new(),
        };
        self.host.status_item(&clip(id, 64), Some(item));
        Ok(())
    }

    fn remove_status_item(&mut self, id: String) -> wasmtime::Result<()> {
        self.host.status_item(&clip(id, 64), None);
        Ok(())
    }

    fn set_window_status_item(&mut self, id: String, item: ui::StatusItem) -> Fallible<()> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        let item = StatusItem {
            text: clip(item.text, MAX_STATUS_TEXT),
            tooltip: item.tooltip.map(|t| clip(t, 1024)),
            command: item.command.map(|c| clip(c, 128)),
            menu: Vec::new(),
        };
        Ok(self.host.window_status_item(self.window()?, &clip(id, 64), Some(item)).map_err(to_wit))
    }
    fn set_status_item_menu(
        &mut self,
        id: String,
        item: ui::StatusItem,
        menu: Vec<ui::StatusMenuEntry>,
    ) -> Fallible<()> {
        let item = match self.status_item_with_menu(item, menu) {
            Ok(item) => item,
            Err(e) => return Ok(Err(e)),
        };
        self.host.status_item(&clip(id, 64), Some(item));
        Ok(Ok(()))
    }
    fn set_window_status_item_menu(
        &mut self,
        id: String,
        item: ui::StatusItem,
        menu: Vec<ui::StatusMenuEntry>,
    ) -> Fallible<()> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        let item = match self.status_item_with_menu(item, menu) {
            Ok(item) => item,
            Err(e) => return Ok(Err(e)),
        };
        Ok(self.host.window_status_item(self.window()?, &clip(id, 64), Some(item)).map_err(to_wit))
    }
    fn remove_window_status_item(&mut self, id: String) -> Fallible<()> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        Ok(self.host.window_status_item(self.window()?, &clip(id, 64), None).map_err(to_wit))
    }
    fn set_console_rules(&mut self, rules: Vec<ui::ConsoleRule>) -> Fallible<()> {
        let rules = rules
            .into_iter()
            .map(|r| crate::ConsoleRule {
                pattern: r.pattern,
                ignore_case: r.ignore_case,
                foreground: r.foreground,
                background: r.background,
                styles: r.styles,
                whole_line: r.whole_line,
                enabled: r.enabled,
            })
            .collect();
        Ok(self.host.console_rules(rules).map_err(to_wit))
    }
    fn set_console_links(&mut self, rules: Vec<ui::ConsoleLinkRule>) -> Fallible<()> {
        if let Err(e) = self.host.require_api("ui.set-console-links", 21) {
            return Ok(Err(to_wit(e)));
        }
        let rules = rules
            .into_iter()
            .map(|r| crate::ConsoleLinkRule {
                pattern: r.pattern,
                ignore_case: r.ignore_case,
                command: r.command,
                argument: r.argument,
                tooltip: r.tooltip,
                foreground: r.foreground,
                styles: r.styles,
                enabled: r.enabled,
            })
            .collect();
        Ok(self.host.console_links(rules).map_err(to_wit))
    }
    fn set_context(&mut self, key: String, value: ui::ContextValue) -> Fallible<()> {
        let valid_key =
            (1..=64).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
        if !valid_key {
            return Ok(Err(wit::Error::Invalid(format!("context key {key:?}: expected 1-64 of A-Za-z0-9_-"))));
        }
        // Kept as JSON text, which the windows parse into their context.
        let json = match value {
            ui::ContextValue::Flag(b) => b.to_string(),
            ui::ContextValue::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => (n as i64).to_string(),
            ui::ContextValue::Number(n) => match serde_json::Number::from_f64(n) {
                Some(n) => n.to_string(),
                None => return Ok(Err(wit::Error::Invalid("context value: not a finite number".into()))),
            },
            ui::ContextValue::Text(t) if t.len() <= 1024 => serde_json::Value::String(t).to_string(),
            ui::ContextValue::Text(_) => {
                return Ok(Err(wit::Error::Invalid("context value: text longer than 1024 bytes".into())));
            }
        };
        let client = self.invocation.client.clone();
        Ok(self.host.set_context(client.as_deref(), &key, Some(json)).map_err(to_wit))
    }

    fn remove_context(&mut self, key: String) -> wasmtime::Result<()> {
        let client = self.invocation.client.clone();
        // Nothing to remove under an invalid key.
        let _ = self.host.set_context(client.as_deref(), &key, None);
        Ok(())
    }

    fn copy_to_clipboard(&mut self, text: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::Clipboard) {
            return Ok(Err(e));
        }
        let client = self.invocation.client.clone();
        Ok(self.host.copy_to_clipboard(client.as_deref(), clip(text, crate::runtime::MAX_TEXT)).map_err(to_wit))
    }

    fn read_clipboard(&mut self) -> Fallible<ui::ClipboardContent> {
        if let Err(e) = self.require(Capability::ClipboardRead) {
            return Ok(Err(e));
        }
        // Never unattended: not from an event handler, a web view message or a command
        // another plugin ran through `command-runner` (its chain is not empty).
        let client = match &self.invocation.client {
            Some(client) if self.user_invoked && self.invocation.command_chain.is_empty() => client.clone(),
            _ => {
                let why = "clipboard.read (only in a command or view action the user ran)";
                return Ok(Err(wit::Error::Denied(why.into())));
            }
        };
        let started = Instant::now();
        let content = self.host.read_clipboard(&client, &self.cancel.token());
        // The window may ask the user first: the wait doesn't count against the call's budget.
        let waited = started.elapsed();
        self.deadline += waited;
        self.call_started += waited;
        let content = match content {
            Ok(content) => content,
            Err(e) => return Ok(Err(to_wit(e))),
        };
        let max = crate::runtime::MAX_CLIPBOARD_BYTES;
        if content.text.as_ref().is_some_and(|t| t.len() > max) || content.image.as_ref().is_some_and(|i| i.len() > max)
        {
            return Ok(Err(wit::Error::Failed(format!("the clipboard holds more than {} MiB", max >> 20))));
        }
        Ok(Ok(ui::ClipboardContent { text: content.text, image: content.image }))
    }

    fn open_url(&mut self, url: String) -> Fallible<()> {
        let trimmed = url.trim();
        let valid = (trimmed.starts_with("https://") || trimmed.starts_with("http://")) && trimmed.len() <= 8192;
        if !valid {
            return Ok(Err(wit::Error::Invalid(format!("{url:?}: expected an http:// or https:// URL"))));
        }
        let client = self.invocation.client.clone();
        Ok(self.host.open_url(client.as_deref(), trimmed.to_owned()).map_err(to_wit))
    }

    fn pick(&mut self, title: String, items: Vec<ui::PickItem>) -> Fallible<Option<String>> {
        let answer = self.pick_prompt(title, items, false, None);
        Ok(answer.map(|keys| keys.and_then(|keys| keys.into_iter().next())))
    }

    fn pick_at(
        &mut self,
        title: String,
        path: String,
        line: u32,
        items: Vec<ui::PickItem>,
    ) -> Fallible<Option<String>> {
        if let Err(error) = validate_ui_path(&path) {
            return Ok(Err(error));
        }
        let anchor = crate::PickAnchor { path, line };
        let answer = self.pick_prompt(title, items, false, Some(anchor));
        Ok(answer.map(|keys| keys.and_then(|keys| keys.into_iter().next())))
    }

    fn pick_directory(&mut self, title: String, initial: Option<String>) -> Fallible<Option<String>> {
        if let Some(path) = &initial
            && let Err(error) = validate_ui_path(path)
        {
            return Ok(Err(error));
        }
        self.pick_path(Prompt::PickDirectory { title: clip(title, MAX_TITLE), initial })
    }

    fn pick_file(&mut self, title: String, dialog: ui::FileDialog) -> Fallible<Option<String>> {
        let filters = dialog
            .filters
            .into_iter()
            .take(MAX_FILE_FILTERS)
            .map(|f| crate::PluginFileFilter {
                name: clip(f.name, MAX_TITLE),
                extensions: f.extensions.into_iter().take(MAX_FILE_FILTERS).map(|e| clip(e, MAX_PICK_KEY)).collect(),
            })
            .collect();
        // A suggested file name only: the dialog starts where the user last was, never at a
        // directory the plugin names.
        let name = dialog
            .name
            .and_then(|n| n.rsplit(['/', '\\']).next().map(str::to_owned))
            .filter(|n| !n.is_empty() && n != "." && n != "..")
            .map(|n| clip(n, MAX_TITLE));
        let result =
            self.pick_path(Prompt::PickFile { title: clip(title, MAX_TITLE), save: dialog.save, name, filters })?;
        if dialog.save && self.host.require_api("fs.begin-write", 28).is_ok() {
            self.save_choice = result.as_ref().ok().and_then(|choice| {
                let requested = choice.as_ref()?;
                let path = self.writable_file(requested).ok()?;
                self.host.check_file_write(&path).ok()?;
                Some(crate::write_session::SaveChoice::capture(requested.clone(), path))
            });
        }
        Ok(result)
    }

    fn pick_search(&mut self, title: String, initial: Vec<ui::PickItem>, multiple: bool) -> Fallible<ui::PickStep> {
        Ok((|| {
            self.host.require_api("ui.pick-search", 26).map_err(to_wit)?;
            self.require_interactive()?;
            if self.picker.is_some() {
                return Err(wit::Error::Invalid("a search picker is already open".into()));
            }
            self.picker = Some(
                self.host
                    .open_picker(
                        self.client(),
                        clip(title, MAX_TITLE),
                        Self::pick_items(initial)?,
                        multiple,
                        self.cancel.token(),
                    )
                    .map_err(to_wit)?,
            );
            self.picker_step(None)
        })())
    }

    fn pick_reply(&mut self, page: Result<ui::PickPage, String>) -> Fallible<ui::PickStep> {
        let reply = page.map_err(|message| clip(message, 1024)).and_then(|page| {
            if page.next.as_ref().is_some_and(|cursor| cursor.len() > 4096) {
                return Err("picker cursor exceeds 4096 bytes".into());
            }
            let items = Self::pick_items(page.items).map_err(|e| format!("{e:?}"))?;
            Ok(crate::PickerPage { items, next: page.next })
        });
        Ok(self.picker_step(Some(reply)))
    }

    fn pick_many(&mut self, title: String, items: Vec<ui::PickItem>) -> Fallible<Option<Vec<String>>> {
        Ok(self.pick_prompt(title, items, true, None))
    }

    fn input(&mut self, prompt: String, value: Option<String>) -> Fallible<Option<String>> {
        let prompt =
            Prompt::Input { prompt: clip(prompt, MAX_TITLE), value: value.map(|v| clip(v, 4096)), multiline: false };
        Ok(self.ask(prompt).map(|answer| answer.and_then(|text| text.into_iter().next())))
    }

    fn input_multiline(&mut self, prompt: String, value: Option<String>) -> Fallible<Option<String>> {
        let prompt =
            Prompt::Input { prompt: clip(prompt, MAX_TITLE), value: value.map(|v| clip(v, 4096)), multiline: true };
        Ok(self.ask(prompt).map(|answer| answer.and_then(|text| text.into_iter().next())))
    }

    fn read_key(&mut self) -> Fallible<Option<String>> {
        let answer = (|| {
            self.require(Capability::InputEvents)?;
            self.host.require_api("ui.read-key", 28).map_err(to_wit)?;
            self.ask(Prompt::ReadKey).map(|answer| answer.and_then(|keys| keys.into_iter().next()))
        })();
        Ok(answer)
    }

    fn confirm(&mut self, title: String, body: String) -> Fallible<bool> {
        let prompt = Prompt::Confirm { title: clip(title, MAX_TITLE), message: clip(body, 16 << 10) };
        Ok(self.ask(prompt).map(|answer| answer.is_some()))
    }

    fn message(&mut self, kind: wit::NotificationLevel, title: String, body: String) -> Fallible<()> {
        let prompt = Prompt::Message {
            level: notification_level(kind),
            title: clip(title, MAX_TITLE),
            message: clip(body, 16 << 10),
        };
        Ok(self.ask(prompt).map(|_| ()))
    }

    fn locale(&mut self) -> wasmtime::Result<String> {
        Ok(self.host.locale())
    }

    fn appearance(&mut self) -> wasmtime::Result<ui::ColorScheme> {
        // Like other calls without an error result, a plugin declaring an older
        // API gets the neutral value: the default theme's.
        if self.host.require_api("ui.appearance", 26).is_err() {
            return Ok(ui::ColorScheme::Light);
        }
        Ok(match self.host.appearance() {
            crate::Appearance::Light => ui::ColorScheme::Light,
            crate::Appearance::Dark => ui::ColorScheme::Dark,
        })
    }

    fn http_environment(&mut self, path: Option<String>) -> wasmtime::Result<Option<String>> {
        Ok(self.host.http_environment(self.client(), path.as_deref()))
    }

    fn set_http_environment(&mut self, path: Option<String>, environment: Option<String>) -> Fallible<()> {
        Ok(self.host.set_http_environment(self.client(), path.as_deref(), environment.as_deref()).map_err(to_wit))
    }
}
