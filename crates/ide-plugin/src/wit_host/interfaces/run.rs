//! `run-targets`, `run` and `command-runner`.

use crate::wit_host::*;

impl bindings::openidea::plugin::run_targets::Host for StoreData {
    fn register(
        &mut self,
        project: Resource<ProjectRes>,
        target: bindings::openidea::plugin::run_targets::RunTarget,
    ) -> Fallible<()> {
        self.register_plugin_run_target(
            project,
            crate::PluginRunTarget {
                id: target.id,
                name: target.name,
                program: target.program,
                args: target.args,
                workdir_args: target.workdir_args,
                container_root: target.container_root,
                commands: target
                    .commands
                    .into_iter()
                    .map(|(name, args)| ide_core::remote_settings::PluginCommandOverride {
                        name,
                        args,
                        workdir_args: None,
                    })
                    .collect(),
            },
        )
    }
    fn register_with_overrides(
        &mut self,
        project: Resource<ProjectRes>,
        target: bindings::openidea::plugin::run_targets::RunTargetWithOverrides,
    ) -> Fallible<()> {
        self.register_plugin_run_target(
            project,
            crate::PluginRunTarget {
                id: target.id,
                name: target.name,
                program: target.program,
                args: target.args,
                workdir_args: target.workdir_args,
                container_root: target.container_root,
                commands: target
                    .commands
                    .into_iter()
                    .map(|c| ide_core::remote_settings::PluginCommandOverride {
                        name: c.name,
                        args: c.args,
                        workdir_args: c.workdir_args,
                    })
                    .collect(),
            },
        )
    }
    fn unregister(&mut self, project: Resource<ProjectRes>, id: String) -> wasmtime::Result<()> {
        let root = self.table.get(&project)?.root.clone();
        self.host.unregister_run_target(&root, &id);
        Ok(())
    }
}

impl bindings::openidea::plugin::run::Host for StoreData {
    fn start(&mut self, config: String, args: Vec<String>, debug: bool) -> Fallible<String> {
        self.start_with_options(
            config,
            args,
            bindings::openidea::plugin::run::StartOptions { debug, output_mode: None },
        )
    }

    fn start_with_options(
        &mut self,
        config: String,
        args: Vec<String>,
        options: bindings::openidea::plugin::run::StartOptions,
    ) -> Fallible<String> {
        use bindings::openidea::plugin::run::OutputMode as WitOutputMode;
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        if args.len() > MAX_ARGS || args.iter().any(|a| a.len() > MAX_ARG_BYTES || a.contains('\0')) {
            return Ok(Err(wit::Error::Invalid("invalid run arguments".into())));
        }
        let options = crate::PluginRunStartOptions {
            debug: options.debug,
            output_mode: options.output_mode.map(|m| match m {
                WitOutputMode::Pipes => crate::PluginOutputMode::Pipes,
                WitOutputMode::Pty => crate::PluginOutputMode::Pty,
            }),
        };
        Ok(self
            .host
            .start_run(self.window()?, &config, args, options, &self.cancel.token(), self.remaining())
            .map_err(to_wit))
    }

    fn stop(&mut self, id: String) -> Fallible<()> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        if id.trim().is_empty() || id.len() > MAX_TITLE || id.contains('\0') {
            return Ok(Err(wit::Error::Invalid("invalid run id".into())));
        }
        Ok(self.host.stop_run(self.window()?, &id, &self.cancel.token(), self.remaining()).map_err(to_wit))
    }

    fn upsert_configuration(&mut self, draft: bindings::openidea::plugin::run::RunConfigDraft) -> Fallible<String> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        if draft.name.trim().is_empty() || draft.name.len() > MAX_TITLE || draft.name.contains('\0') {
            return Ok(Err(wit::Error::Invalid("invalid configuration name".into())));
        }
        if draft.type_id.trim().is_empty() || draft.type_id.len() > MAX_TITLE || draft.type_id.contains('\0') {
            return Ok(Err(wit::Error::Invalid("invalid run configuration type id".into())));
        }
        if draft.args.len() > MAX_ARGS || draft.args.iter().any(|a| a.len() > MAX_ARG_BYTES || a.contains('\0')) {
            return Ok(Err(wit::Error::Invalid("invalid run arguments".into())));
        }
        if draft.env.len() > 64
            || draft.env.iter().any(|(k, v)| k.is_empty() || k.contains('=') || k.contains('\0') || v.contains('\0'))
        {
            return Ok(Err(wit::Error::Invalid("invalid environment variable".into())));
        }
        if draft.params.len() > 128
            || draft.params.iter().any(|(k, v)| k.trim().is_empty() || k.contains('\0') || v.contains('\0'))
        {
            return Ok(Err(wit::Error::Invalid("invalid configuration parameter".into())));
        }
        let draft = crate::RunConfigDraft {
            id: draft.id,
            type_id: draft.type_id,
            name: draft.name,
            command: draft.command,
            args: draft.args,
            cwd: draft.cwd,
            env: draft.env,
            params: draft.params,
            allow_parallel: draft.allow_parallel,
        };
        Ok(self
            .host
            .upsert_run_configuration(self.window()?, draft, &self.cancel.token(), self.remaining())
            .map_err(to_wit))
    }

    fn open_edit_configurations(&mut self, config_id: Option<String>) -> Fallible<()> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        if let Some(ref id) = config_id
            && (id.trim().is_empty() || id.len() > MAX_TITLE || id.contains('\0'))
        {
            return Ok(Err(wit::Error::Invalid("invalid configuration id".into())));
        }
        Ok(self
            .host
            .open_edit_configurations(self.window()?, config_id, &self.cancel.token(), self.remaining())
            .map_err(to_wit))
    }

    fn refresh_configurations(&mut self, project: Option<Resource<ProjectRes>>) -> Fallible<()> {
        if self.in_run_configurations {
            return Ok(Err(wit::Error::Invalid(
                "run.refresh-configurations cannot be called while listing run configurations".into(),
            )));
        }
        let explicit_root = match project {
            Some(res) => Some(self.table.get(&res)?.root.clone()),
            None => None,
        };
        Ok(self
            .host
            .refresh_run_configurations(
                self.invocation.client.as_deref(),
                explicit_root.as_deref(),
                self.invocation.workspace_root.as_deref(),
            )
            .map_err(to_wit))
    }
}

impl bindings::openidea::plugin::command_runner::Host for StoreData {
    fn execute(&mut self, id: String, arg: Option<String>) -> Fallible<Option<String>> {
        let window = if self.confirmed_own_executor(&id) { self.require_client() } else { self.require_window() };
        if let Err(e) = window {
            return Ok(Err(e));
        }
        if !self.host.owns_command(&id)
            && let Err(e) = self.require(Capability::IdeCommands)
        {
            return Ok(Err(e));
        }
        if id.len() > 256 || arg.as_ref().is_some_and(|a| a.len() > 64 << 10) {
            return Ok(Err(wit::Error::Invalid("command id or argument too long".into())));
        }
        Ok(self
            .host
            .execute_command(&self.invocation, &id, arg, &self.cancel.token(), self.remaining())
            .map_err(to_wit))
    }
}
