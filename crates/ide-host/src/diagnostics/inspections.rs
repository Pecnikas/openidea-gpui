//! How an inspection profile changes what a check reports, for the windows and for the host's own answers.

use ide_core::settings::{InspectionLevel, InspectionOverride};
use ide_core::{Diagnostic, Severity};
use std::collections::BTreeMap;

pub type Profile = BTreeMap<String, InspectionOverride>;

/// The editor severity a highlighting level is shown with.
pub fn severity(level: InspectionLevel) -> Severity {
    match level {
        InspectionLevel::Error => Severity::Error,
        InspectionLevel::Warning | InspectionLevel::ServerProblem => Severity::Warning,
        InspectionLevel::WeakWarning | InspectionLevel::Typo => Severity::Info,
        InspectionLevel::None => Severity::Hint,
    }
}

/// `items` of the inspection `id`, which is on, under `profile`: a code's own override wins over the inspection's,
/// which wins over its `default` level.
pub fn apply(
    profile: &Profile,
    id: &str,
    default: Option<InspectionLevel>,
    items: impl IntoIterator<Item = Diagnostic>,
) -> Vec<Diagnostic> {
    let own = profile.get(id);
    items
        .into_iter()
        .filter_map(|mut d| {
            let code = d.code.as_ref().and_then(|c| profile.get(&format!("{id}:{c}")));
            if code.and_then(|c| c.enabled) == Some(false) {
                return None;
            }
            let level = code.and_then(|c| c.severity).or(own.and_then(|o| o.severity)).or(default);
            if let Some(level) = level {
                d.severity = severity(level);
            }
            Some(d)
        })
        .collect()
}
