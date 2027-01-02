//! The running Unity Editor. It is reached from the project host, where Unity runs too.
use crate::Host;
use ide_command::command;
use ide_core::error::ErrorKind;
use ide_core::event::{UnityEditorState, UnityPipelineState, UnityRecompileResult, UnityTestMode, UnityTestRun};
use ide_core::{IdeError, IdeResult, RequestId, WorkspaceEdit};
use ide_workspace::unity::{
    self,
    editor::UnityCommand,
    model::{self, UnityProjectModel},
    package::{self, UnityPackageChange},
};

/// Follows the Unity Editor while the project is open and trusted. Changes arrive as `IdeEvent::UnityEditor`.
#[command(trust = trusted)]
pub async fn unity_editor_state(host: &Host, window: &str) -> IdeResult<UnityEditorState> {
    let project = host.project(window)?;
    crate::ops::blocking_value(move || project.unity_editor.follow()).await
}

/// Sends `command` once the Editor confirmed that it has this project open.
#[command(trust = trusted)]
pub async fn unity_editor_command(host: &Host, window: &str, command: UnityCommand) -> IdeResult<()> {
    let project = host.project(window)?;
    crate::ops::blocking(move || project.unity_editor.send(command)).await
}

/// Follows the running Unity Editor's `com.unity.pipeline` service while the project is open and
/// trusted. Changes arrive as `IdeEvent::UnityPipeline`.
#[command(trust = trusted)]
pub async fn unity_pipeline_state(host: &Host, window: &str) -> IdeResult<UnityPipelineState> {
    let project = host.project(window)?;
    crate::ops::blocking_value(move || project.unity_pipeline.follow()).await
}

/// Triggers a script recompile through `com.unity.pipeline`, waits through any domain reload,
/// publishes compiler errors to Problems and returns the outcome.
#[command(trust = trusted)]
pub async fn unity_recompile_scripts(host: &Host, window: &str, request: RequestId) -> IdeResult<UnityRecompileResult> {
    let project = host.project(window)?;
    let cancel = host.begin_project_request(window, request);
    let result = crate::ops::blocking(move || project.unity_pipeline.recompile_scripts(&cancel)).await;
    host.end_request(request);
    result
}

/// Runs Unity EditMode or PlayMode tests, optionally filtered by test name, follows their progress
/// through Editor reloads, publishes failed tests to Problems and returns the completed run.
#[command(trust = trusted)]
pub async fn unity_run_tests(
    host: &Host,
    window: &str,
    mode: UnityTestMode,
    filter: Option<String>,
    request: RequestId,
) -> IdeResult<UnityTestRun> {
    let project = host.project(window)?;
    let cancel = host.begin_project_request(window, request);
    let result =
        crate::ops::blocking(move || project.unity_pipeline.run_tests_with_cancel(mode, filter, &cancel)).await;
    host.end_request(request);
    result
}

/// Puts the OpenIDEA package into the Unity project as `Packages/com.openidea.ide`, or brings it to this version, and
/// removes the manifest's line with the address of earlier versions. All of it is one edit, which
/// `undo_workspace_edit` takes back. Returns what the project had: for `changed`, nothing was done unless `overwrite`
/// is set.
#[command(trust = trusted)]
pub async fn unity_add_package(host: &Host, window: &str, overwrite: bool) -> IdeResult<UnityPackageChange> {
    let project = host.project(window)?;
    crate::ops::blocking(move || {
        project.require_trust()?;
        if !unity::is_project(&project.root) {
            return Err(IdeError::invalid("This is not a Unity project"));
        }
        let path = package::manifest_path(&project.root)?;
        let plan = || package::plan(&project.root, &project.text_of(&path)?, overwrite);
        let (before, planned) = plan()?;
        let Some(planned) = planned else {
            return Ok(UnityPackageChange { before, edit: None });
        };
        let mut change = WorkspaceEdit { files: planned.files.clone(), ..Default::default() };
        // Unity or Git can write the same files while we look at them.
        project.documents.prepare_workspace_edit(&mut change)?;
        // Workspace edits leave dirty buffers unsaved, but Unity reads the manifest on disk.
        if let Some(doc) = project.documents.by_path(&path)
            && project.documents.is_dirty(doc)?
        {
            return Err(IdeError::invalid("Save Packages/manifest.json first, then try again."));
        }
        if plan()? != (before, Some(planned.clone())) {
            return Err(IdeError::new(ErrorKind::OutOfSync, "The package changed meanwhile, try again."));
        }
        let edit = project.documents.apply_workspace_edit_with(&change, &planned.contents)?;
        Ok(UnityPackageChange { before, edit })
    })
    .await
}

/// The read-only Unity project model: editor version, installed packages, assembly definitions
/// and `.asmref` files with resolved GUID references, and diagnostics about the assembly graph.
#[command(trust = always)]
pub async fn unity_project_model(host: &Host, window: &str, request: RequestId) -> IdeResult<UnityProjectModel> {
    let project = host.project(window)?;
    let cancel = host.begin_project_read_request(window, request);
    let result = crate::ops::blocking(move || model::load(&project.root, &project.exclude_globs(), &cancel)).await;
    host.end_request(request);
    result
}

ide_command::domain!(
    unity: unity_editor_state,
    unity_editor_command,
    unity_add_package,
    unity_project_model,
    unity_pipeline_state,
    unity_recompile_scripts,
    unity_run_tests
);
