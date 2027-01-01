//! Run Anything, run configurations, run targets and test results.

use super::*;

/// Longest text a run configuration field completion inserts.
const MAX_RUN_CONFIG_INSERT: usize = 4096;

fn test_event_from_wit(event: wit_tests::TestEvent) -> crate::PluginTestEvent {
    use crate::{PluginTestEvent as E, TestFailed, TestOutput, TestPassed, TestSkipped, TestStart};
    let location = |l: wit_types::Location| crate::Location {
        path: l.path.into(),
        range: ide_core::Range::new(
            ide_core::Pos::new(l.range.start.line, l.range.start.character),
            ide_core::Pos::new(l.range.end.line, l.range.end.character),
        ),
    };
    let start = |v: wit_tests::TestStart| TestStart {
        id: v.id,
        parent: v.parent,
        name: v.name,
        location: v.location.map(location),
    };
    match event {
        wit_tests::TestEvent::SuiteStarted(v) => E::SuiteStarted(start(v)),
        wit_tests::TestEvent::TestStarted(v) => E::TestStarted(start(v)),
        wit_tests::TestEvent::Passed(v) => E::Passed(TestPassed { id: v.id, duration_ms: v.duration_ms }),
        wit_tests::TestEvent::Failed(v) => E::Failed(TestFailed {
            id: v.id,
            duration_ms: v.duration_ms,
            message: v.message,
            expected: v.expected,
            actual: v.actual,
            location: v.location.map(location),
        }),
        wit_tests::TestEvent::Skipped(v) => E::Skipped(TestSkipped { id: v.id, reason: v.reason }),
        wit_tests::TestEvent::Output(v) => E::Output(TestOutput { id: v.id, text: v.text }),
        wit_tests::TestEvent::Other(v) => E::Other { kind: v.kind, data: v.data },
    }
}

impl Runtime {
    pub fn has_run_anything(&self) -> bool {
        self.exports.run_anything.is_some()
    }

    /// Run Anything entries for `text` (API 1.18); none without the export.
    pub fn run_anything_suggest(
        &mut self,
        prefix: &str,
        text: &str,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<Vec<crate::RunAnythingItem>, CallError> {
        if self.exports.run_anything.is_none() {
            return Ok(Vec::new());
        }
        let root = invocation.workspace_root.as_deref().map(to_ipc).unwrap_or_default();
        let items = self.call(invocation, timeout, |e, store| {
            exported(&e.run_anything)?.call_suggest(store, &root, prefix, text)
        })?;
        Ok(items
            .into_iter()
            .take(crate::MAX_RUN_ANYTHING_ITEMS)
            .map(|i| crate::RunAnythingItem {
                label: clip(i.label, MAX_TITLE),
                detail: i.detail.map(|d| clip(d, MAX_TITLE)),
                line: i.line.map(|l| clip(l, 4096)),
            })
            .collect())
    }

    /// Runs a Run Anything line (API 1.18): whether the plugin claimed it.
    pub fn run_anything_run(
        &mut self,
        prefix: &str,
        line: &str,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<bool, CallError> {
        if self.exports.run_anything.is_none() {
            return Ok(false);
        }
        let root = invocation.workspace_root.as_deref().map(to_ipc).unwrap_or_default();
        self.call(invocation, timeout, |e, store| exported(&e.run_anything)?.call_run(store, &root, prefix, line))
    }

    /// Completions for `field` of this plugin's configuration `config` (API 1.18); none
    /// without the export. Items whose range falls outside `text`, or whose text is over the
    /// limit, are dropped.
    pub fn run_configuration_complete(
        &mut self,
        config: &str,
        field: &str,
        text: &str,
        caret: u32,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<Vec<crate::RunConfigCompletion>, CallError> {
        if self.exports.run_config_completion.is_none() {
            return Ok(Vec::new());
        }
        let root = invocation.workspace_root.as_deref().map(to_ipc).unwrap_or_default();
        let items = self.call(invocation, timeout, |e, store| {
            exported(&e.run_config_completion)?.call_complete(store, &root, config, field, text, caret)
        })?;
        let len = text.encode_utf16().count() as u32;
        Ok(items
            .into_iter()
            .filter(|i| i.replace_start <= i.replace_end && i.replace_end <= len)
            .take(crate::MAX_RUN_CONFIG_COMPLETIONS)
            .filter(|i| i.insert.as_ref().unwrap_or(&i.label).len() <= MAX_RUN_CONFIG_INSERT)
            .map(|i| crate::RunConfigCompletion {
                insert: i.insert.unwrap_or_else(|| i.label.clone()),
                label: clip(i.label, MAX_TITLE),
                detail: i.detail.map(|d| clip(d, MAX_TITLE)),
                replace_start: i.replace_start,
                replace_end: i.replace_end,
            })
            .collect())
    }

    pub fn has_run_target_validation(&self) -> bool {
        self.exports.run_target_validation.is_some()
    }

    /// Missing optional validators allow the launch without a guest call.
    pub fn validate_run_target(
        &mut self,
        root: String,
        target: String,
        launch: crate::RunTargetLaunch,
        timeout: Duration,
    ) -> Result<Result<(), String>, CallError> {
        if self.exports.run_target_validation.is_none() {
            return Ok(Ok(()));
        }
        let invocation = Invocation { workspace_root: Some(root.clone().into()), ..Default::default() };
        let launch = wit_rtv::LaunchInfo {
            operation: match launch.operation {
                crate::RunTargetOperation::Run => wit_rtv::Operation::Run,
                crate::RunTargetOperation::Test => wit_rtv::Operation::Test,
            },
            program: launch.program,
            cwd: launch.cwd,
        };
        self.call(invocation, timeout, |e, store| {
            exported(&e.run_target_validation)?.call_validate(store, &root, &target, &launch)
        })
        .map(|r| r.map_err(|message| clip(message, 4096)))
    }

    /// Complete configurations from the optional API 1.18 export, else API 1.9, else API 1.4.
    pub fn run_configurations(
        &mut self,
        root: String,
        timeout: Duration,
    ) -> Result<Vec<crate::PluginRunConfiguration>, CallError> {
        self.store.data_mut().in_run_configurations = true;
        let result = self.run_configurations_inner(root, timeout);
        self.store.data_mut().in_run_configurations = false;
        result
    }

    fn run_configurations_inner(
        &mut self,
        root: String,
        timeout: Duration,
    ) -> Result<Vec<crate::PluginRunConfiguration>, CallError> {
        let invocation = Invocation { workspace_root: Some(root.clone().into()), ..Default::default() };
        let items: Vec<crate::PluginRunConfiguration> = if self.exports.execution_configurations.is_some() {
            let items = self.call(invocation, timeout, |e, store| {
                exported(&e.execution_configurations)?.call_configurations(store, &root)
            })?;
            if items.len() > 1000 {
                return Err(CallError::Guest(GuestError::Invalid("too many run configurations".into())));
            }
            items
                .into_iter()
                .map(|c| crate::PluginRunConfiguration {
                    id: c.id,
                    name: c.name,
                    program: c.program,
                    args: c.args,
                    cwd: c.cwd,
                    test: c.test,
                    framework: c.framework,
                    env: c.env,
                    debugger: match c.debugger {
                        Some(wit_exec_launch::Debugger::Launch(language)) => {
                            Some(crate::PluginDebugger::Launch { language })
                        }
                        Some(wit_exec_launch::Debugger::AttachChild(a)) => Some(crate::PluginDebugger::AttachChild {
                            kind: a.kind,
                            command_contains: a.command_contains,
                        }),
                        Some(wit_exec_launch::Debugger::Other(_)) | None => None,
                    },
                    output_mode: match c.output_mode {
                        wit_run::OutputMode::Pipes => crate::PluginOutputMode::Pipes,
                        wit_run::OutputMode::Pty => crate::PluginOutputMode::Pty,
                    },
                })
                .collect()
        } else if self.exports.launch_configurations.is_some() {
            let items = self.call(invocation, timeout, |e, store| {
                exported(&e.launch_configurations)?.call_configurations(store, &root)
            })?;
            if items.len() > 1000 {
                return Err(CallError::Guest(GuestError::Invalid("too many run configurations".into())));
            }
            items
                .into_iter()
                .map(|c| crate::PluginRunConfiguration {
                    id: c.id,
                    name: c.name,
                    program: c.program,
                    args: c.args,
                    cwd: c.cwd,
                    test: c.test,
                    framework: c.framework,
                    env: c.env,
                    debugger: match c.debugger {
                        Some(wit_launch::Debugger::Launch(language)) => {
                            Some(crate::PluginDebugger::Launch { language })
                        }
                        Some(wit_launch::Debugger::AttachChild(a)) => Some(crate::PluginDebugger::AttachChild {
                            kind: a.kind,
                            command_contains: a.command_contains,
                        }),
                        Some(wit_launch::Debugger::Other(_)) | None => None,
                    },
                    output_mode: crate::PluginOutputMode::Pipes,
                })
                .collect()
        } else if self.exports.run_configurations.is_some() {
            let items = self.call(invocation, timeout, |e, store| {
                exported(&e.run_configurations)?.call_configurations(store, &root)
            })?;
            if items.len() > 1000 {
                return Err(CallError::Guest(GuestError::Invalid("too many run configurations".into())));
            }
            items
                .into_iter()
                .map(|c| crate::PluginRunConfiguration {
                    id: c.id,
                    name: c.name,
                    program: c.program,
                    args: c.args,
                    cwd: c.cwd,
                    test: c.test,
                    framework: c.framework,
                    ..Default::default()
                })
                .collect()
        } else {
            return Err(CallError::missing_export("run-configurations"));
        };
        Ok(items)
    }

    /// Selects tests under the same budget as the test parser.
    pub fn select_tests(
        &mut self,
        config: String,
        tests: Vec<Vec<String>>,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<Option<Vec<String>>, CallError> {
        if self.exports.test_results.is_none() {
            return Err(CallError::missing_export("test-results"));
        }
        self.call(invocation, timeout, |e, store| exported(&e.test_results)?.call_select_tests(store, &config, &tests))
    }

    /// One editor-budget batch of a plugin test parser.
    pub fn parse_test_results(
        &mut self,
        config: String,
        chunk: String,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<Vec<crate::PluginTestEvent>, CallError> {
        if self.exports.test_results.is_none() {
            return Err(CallError::missing_export("test-results"));
        }
        let items =
            self.call(invocation, timeout, |e, store| exported(&e.test_results)?.call_parse(store, &config, &chunk))?;
        if items.len() > 10000 {
            return Err(CallError::Guest(GuestError::Invalid("too many test events".into())));
        }
        Ok(items.into_iter().map(test_event_from_wit).collect())
    }
}
