//! The `android` block of a module as the sync script reports it.

use serde::{Deserialize, Serialize};

/// `android { … }` of a module, as written.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedAndroid {
    /// `application`, `library`, `test`, `dynamic-feature` or `kmp-library`.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub namespace: Option<String>,
    /// The platform folder name (`android-36`), or a bare API level from older reports.
    #[serde(default)]
    pub compile_sdk: Option<String>,
    #[serde(default)]
    pub min_sdk: Option<u32>,
    #[serde(default)]
    pub target_sdk: Option<u32>,
    #[serde(default)]
    pub application_id: Option<String>,
    #[serde(default)]
    pub application_id_suffix: Option<String>,
    #[serde(default)]
    pub test_build_type: Option<String>,
    /// The `test<Variant>UnitTest` tasks Gradle has; `None` in reports from before they were read.
    #[serde(default)]
    pub unit_test_tasks: Option<Vec<String>>,
    #[serde(default)]
    pub build_types: Vec<BuildType>,
    #[serde(default)]
    pub flavor_dimensions: Vec<String>,
    #[serde(default)]
    pub product_flavors: Vec<Flavor>,
    #[serde(default)]
    pub source_sets: Vec<AndroidSourceSet>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildType {
    pub name: String,
    #[serde(default)]
    pub application_id_suffix: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Flavor {
    pub name: String,
    #[serde(default)]
    pub dimension: Option<String>,
    #[serde(default)]
    pub application_id: Option<String>,
    #[serde(default)]
    pub application_id_suffix: Option<String>,
    /// AGP's `isDefault` flag on a product flavor, used to pick the default variant (#15224).
    #[serde(default)]
    pub is_default: bool,
}

/// A DSL source set (`main`, `debug`, `free`, `freeDebug`, `test`, `androidTestFree`, …); absolute folders.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AndroidSourceSet {
    pub name: String,
    /// Java and Kotlin folders.
    #[serde(default)]
    pub src: Vec<String>,
    #[serde(default)]
    pub res: Vec<String>,
    #[serde(default)]
    pub resources: Vec<String>,
    #[serde(default)]
    pub assets: Vec<String>,
    #[serde(default)]
    pub aidl: Vec<String>,
    #[serde(default)]
    pub manifest: Option<String>,
}
