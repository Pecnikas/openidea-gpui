//! Inspections and context actions, and the tool windows that list their results.

pub mod configinspect;
pub mod inspect;
pub mod inspections;
pub mod intentions;
pub mod langactions;
pub mod langcomments;
pub mod problems;
pub mod spelling;
pub mod structural;
pub mod textinspect;

/// How long a text rests after an edit before the checks that read only that text run again.
pub(crate) const CHECK_DELAY: std::time::Duration = std::time::Duration::from_millis(300);
