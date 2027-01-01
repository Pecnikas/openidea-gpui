mod cache;
mod gradle_builds;
mod maven_builds;
mod sbt_builds;

#[cfg(unix)]
use super::SyncOptions;
#[cfg(unix)]
use crate::maven;
#[cfg(unix)]
use crate::sync::maven::{apply_maven_cache, sync_maven};
#[cfg(unix)]
use ide_core::CancellationToken;
#[cfg(unix)]
use std::path::Path;

/// A project whose `mvnw` prints `out.txt`, and what a sync of it leaves in the model.
#[cfg(unix)]
fn synced_with(root: &Path, output: &str, fails: bool) -> maven::MavenModel {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(root.join("out.txt"), output).unwrap();
    std::fs::write(root.join("mvnw"), format!("#!/bin/sh\ncat out.txt\nexit {}\n", u8::from(fails))).unwrap();
    std::fs::set_permissions(root.join("mvnw"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let repo = format!("-Dmaven.repo.local={}", root.join("repo").display());
    let options = SyncOptions { maven_options: vec![repo], ..SyncOptions::default() };
    sync_maven(root, &root.join("cache"), &options, &CancellationToken::new(), &|_| {}).unwrap();
    cached_model(root)
}

#[cfg(unix)]
fn cached_model(root: &Path) -> maven::MavenModel {
    let mut model = maven::load_with_repo(root, None);
    apply_maven_cache(root, &root.join("cache"), &mut model);
    model
}
