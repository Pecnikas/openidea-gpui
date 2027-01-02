//! What the runs of Cargo that the IDE makes take from the project.

use crate::{Host, ops};
use ide_command::command;
use ide_core::IdeResult;
use ide_core::settings::Settings;
use ide_run::RunConfig;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The choices of the project for a Cargo run of the gutter, the Cargo tool window or a detected configuration.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CargoRunOptions {
    /// `package/feature`.
    pub features: Vec<String>,
    pub profile: String,
    /// See [`ide_sdk::cargo::default_packages`].
    pub default_packages: Vec<String>,
    /// The saved template of Cargo configurations.
    pub template: Option<RunConfig>,
    /// Tests run with `cargo nextest run`.
    pub nextest: bool,
}

impl CargoRunOptions {
    /// Those of the project at `root`. Reads its files.
    pub fn of(root: &Path, settings: &Settings) -> Self {
        let rust = &settings.languages.rust;
        let templates = ide_run::load_templates(root).unwrap_or_default();
        Self {
            features: rust.features.clone(),
            profile: rust.profile.clone(),
            default_packages: ide_sdk::cargo::default_packages(root),
            template: templates.into_iter().find(|t| t.kind == "cargo"),
            nextest: rust.test_runner == "nextest",
        }
    }
}

/// [`CargoRunOptions`] of the window's project.
#[command(trust = trusted)]
pub async fn cargo_run_options(host: &Host, window: &str) -> IdeResult<CargoRunOptions> {
    let project = host.project(window)?;
    ops::blocking(move || Ok(CargoRunOptions::of(&project.root, &project.settings.effective()))).await
}

ide_command::domain!(
    cargo:
    cargo_run_options,
);
