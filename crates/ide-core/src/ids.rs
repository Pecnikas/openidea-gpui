use serde::{Deserialize, Serialize};
use std::hash::{BuildHasher as _, RandomState};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering};

macro_rules! id_type {
    ($($(#[$doc:meta])* $name:ident = $first:expr),* $(,)?) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub u32);

        impl $name {
            /// Allocates a process-unique id.
            pub fn next() -> Self {
                static NEXT: LazyLock<AtomicU32> = LazyLock::new(|| AtomicU32::new($first));
                Self(NEXT.fetch_add(1, Ordering::Relaxed))
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}#{}", stringify!($name), self.0)
            }
        }
    )*};
}

/// Where the ids of requests and background tasks start. They cross machines: with the same small numbers in every
/// process, a cancel would fall on another one's, and a window could not tell its own tasks from those of the
/// project's machine. A server also remembers a cancel for a request that it does not know yet.
fn random_first() -> u32 {
    // Half of the numbers stay ahead: a later request has a higher id.
    (RandomState::new().hash_one(std::process::id()) as u32 >> 1).max(1)
}

id_type!(
    /// An open document buffer.
    DocId = 1,
    /// A cancellable, streaming backend request issued by the UI.
    RequestId = random_first(),
    /// An integrated terminal session.
    TerminalId = 1,
    /// A process started from a run configuration.
    RunId = 1,
    /// A debug adapter session.
    DebugSessionId = 1,
    /// A running language server instance.
    ServerId = 1,
    /// A long-running background task shown in the status bar.
    TaskId = random_first(),
);

/// Language identifier, e.g. `rust`, `typescript`, `kotlin`. Matches LSP `languageId`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LanguageId(pub String);

impl LanguageId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn plain_text() -> Self {
        Self::new("plaintext")
    }
}

impl std::fmt::Display for LanguageId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
