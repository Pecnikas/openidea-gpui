//! The project model that ties documents, settings and history together.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod files;
mod host;
mod project;

pub use files::{file_moves, file_ops, file_refs, history, libraries, sass_members, text_refs};
pub use host::{caches, devcontainer, memory, process, system};
pub use project::{dependencies, project_discovery, recent, roots, window_groups, workspace};
pub use settings::{editorconfig, file_defaults, settings_sync};

pub mod documents;

pub mod settings;

pub mod unity;
pub mod unreal;

pub use documents::{
    DetectLanguage, DocumentEncoding, DocumentInfo, DocumentLanguage, Documents, SaveIoBlock, TextSnapshot,
};
pub use files::file_moves::{FileMove, FileMoves, FolderCleanup, UndoOutcome};
pub use files::history::{DeletionUndo, DirectoryHistory, HistoryEntry, HistoryKind, LocalHistory, Retention};
pub use files::libraries::LibraryRoots;
pub use project::recent::{RecentProject, RecentProjectGroup, RecentProjects};
pub use project::roots::{ProjectRoots, RootKind, SourceFolder};
pub use settings::editorconfig::{EditorConfig, EditorConfigProps};
pub use settings::file_defaults::FileDefaults;
pub use settings::{ProjectSettingsReader, SettingsScope, SettingsStore};

#[cfg(test)]
mod assertions {
    fn send_sync<T: Send + Sync>() {}

    #[test]
    fn types_are_thread_safe() {
        send_sync::<super::Documents>();
        send_sync::<super::LocalHistory>();
        send_sync::<super::RecentProjects>();
        send_sync::<super::SettingsStore>();
    }
}
