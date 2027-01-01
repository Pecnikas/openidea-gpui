//! The packages of `build.zig.zon`.

use super::*;

pub(crate) fn zig_groups(root: &Path, _project: &Path, s: &Settings, cancel: &CancellationToken) -> Vec<LibraryGroup> {
    let Some(files) = manifests(root, ZIG_MANIFESTS) else { return Vec::new() };
    let Some(zig) = tool(crate::apply::zig_bin(root, s), "zig") else { return Vec::new() };
    cached_cancellable(root, "zig", zig.display().to_string(), &files, cancel, || {
        let Some(env) = query_in_cancellable(&zig, &["env"], root, &[], QUERY_TIMEOUT, cancel)
            .as_deref()
            .and_then(crate::languages::zig::parse_zig_env)
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let version =
            env.version.clone().or_else(|| query_in_cancellable(&zig, &["version"], root, &[], QUERY_TIMEOUT, cancel));
        let name = match version.as_deref().map(str::trim) {
            Some(v) if !v.is_empty() => format!("Zig {v}"),
            _ => "Zig".into(),
        };
        out.extend(env.std_sources().and_then(|std| group(name, "zig", library_roots(vec![std]))));
        if let Some(cache) = env.global_cache_dir.as_deref() {
            let zon = std::fs::read_to_string(root.join("build.zig.zon")).unwrap_or_default();
            let deps = crate::languages::zig::zon_dependencies(&zon);
            out.extend(group("Zig packages", "zigPackages", zig_package_roots(cache, &deps)));
        }
        out
    })
}

/// The fetched sources of a `build.zig.zon`'s dependencies: `p/<hash>` folders
/// (Zig ≤ 0.14 unpacks them) or the package root inside `p/<hash>.tar.gz` (Zig
/// ≥ 0.15 keeps packages as blobs, browsed through the archive VFS). Path
/// dependencies stay in the project tree; unfetched packages are simply absent —
/// listing libraries never downloads.
fn zig_package_roots(cache: &Path, deps: &[crate::languages::zig::ZonDependency]) -> Vec<LibraryRoot> {
    let mut seen = std::collections::HashSet::new();
    deps.iter()
        .filter_map(|d| {
            let hash = d.hash.as_deref()?;
            let dir = cache.join("p").join(hash);
            if dir.is_dir() {
                let zon = std::fs::read_to_string(dir.join("build.zig.zon")).unwrap_or_default();
                let name = match (
                    crate::languages::zig::zon_string_field(&zon, "name"),
                    crate::languages::zig::zon_string_field(&zon, "version"),
                ) {
                    (Some(name), Some(version)) => format!("{name} {version}"),
                    (Some(name), None) => name,
                    _ => hash.to_owned(),
                };
                return Some((name, dir));
            }
            let blob = cache.join("p").join(format!("{hash}.tar.gz"));
            blob.is_file().then_some(hash).map(|hash| {
                // The blob's only top-level folder is the package (`<hash>/`); fall back to
                // the archive root should that layout ever change.
                let entry = if ide_vfs::read_archive_dir(&blob, hash).is_ok() { hash } else { "" };
                (package_label(d, hash), ide_vfs::archive_entry_path(&blob, entry))
            })
        })
        .filter(|(_, path)| seen.insert(path.to_string_lossy().into_owned()))
        .map(|(name, path)| LibraryRoot { name, path: path.into() })
        .collect()
}

/// `probe_pkg 0.1.0` from a Zig ≥ 0.15 package hash (`name-version-<hash>`).
fn package_label(dep: &crate::languages::zig::ZonDependency, hash: &str) -> String {
    let Some((rest, _)) = hash.rsplit_once('-') else { return dep.name.clone() };
    let mut parts: Vec<&str> = rest.split('-').collect();
    let version = parts.pop().unwrap_or_default();
    match parts.is_empty() || !version.starts_with(|c: char| c.is_ascii_digit()) || !version.contains('.') {
        true => dep.name.clone(),
        false => format!("{} {version}", parts.join("-")),
    }
}

#[cfg(test)]
mod zig_tests {
    use super::*;
    use crate::languages::zig::ZonDependency;

    /// Writes a Zig package blob (`p/<hash>.tar.gz`) with a `<hash>/` root folder.
    fn write_package_blob(cache: &Path, hash: &str, files: &[(&str, &str)]) {
        use flate2::write::GzEncoder;
        let blob = cache.join("p").join(format!("{hash}.tar.gz"));
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        let enc = GzEncoder::new(std::fs::File::create(blob).unwrap(), flate2::Compression::default());
        let mut tar = tar::Builder::new(enc);
        for (name, text) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(text.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, name, text.as_bytes()).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
    }

    #[test]
    fn zig_packages_come_from_the_global_cache_without_fetching() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path();
        let (hash, old) = ("zap-0.1.0-ISc0DC0BAAD0X6wRO4jcg4yLywsgmBYSlOsNhFDSnwV8", "1220b7c0");
        write_package_blob(cache, hash, &[(&format!("{hash}/src/lib.zig"), "pub fn hello() {}\n")]);
        let unpacked = cache.join("p").join(old);
        std::fs::create_dir_all(&unpacked).unwrap();
        std::fs::write(unpacked.join("build.zig.zon"), r#".{ .name = .old_pkg, .version = "0.2.0" }"#).unwrap();
        let deps = [
            ZonDependency { name: "zap".into(), hash: Some(hash.into()), path: None, lazy: false },
            ZonDependency { name: "shared".into(), hash: None, path: Some("../shared".into()), lazy: false },
            ZonDependency { name: "gone".into(), hash: Some("gone-1.0.0-BBBBBBBBBB".into()), path: None, lazy: true },
            ZonDependency { name: "old".into(), hash: Some(old.into()), path: None, lazy: false },
        ];
        let roots = zig_package_roots(cache, &deps);
        let summary: Vec<(String, String)> =
            roots.iter().map(|r| (r.name.clone(), r.path.to_string_lossy().into_owned())).collect();
        let blob = cache.join("p").join(format!("{hash}.tar.gz"));
        assert_eq!(
            summary,
            [
                ("zap 0.1.0".into(), format!("{}!/{hash}", blob.display())),
                ("old_pkg 0.2.0".into(), unpacked.to_string_lossy().into_owned())
            ]
        );
    }

    #[test]
    fn zig_package_labels_parse_from_the_hash() {
        let dep = |name: &str| ZonDependency { name: name.into(), hash: None, path: None, lazy: false };
        assert_eq!(package_label(&dep("zap"), "zap-0.1.0-ISc0DC0BAAD0X6wRO4jcg4yLywsgmBYSlOsNhFDSnwV8"), "zap 0.1.0");
        assert_eq!(
            package_label(&dep("diffz"), "diffz-0.0.1-G2tlISvOAQDORzPTSxDgiKwlHuADKeJMdJrw4kRfLufj"),
            "diffz 0.0.1"
        );
        assert_eq!(
            package_label(&dep("zig-anytype"), "zig-anytype-0.1.0-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
            "zig-anytype 0.1.0"
        );
        assert_eq!(package_label(&dep("old"), "1220b7c0"), "old");
    }

    #[cfg(unix)]
    #[test]
    fn zig_libraries_list_the_stdlib_and_fetched_packages() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let stdlib = root.join("stdlib");
        std::fs::create_dir_all(&stdlib).unwrap();
        std::fs::write(root.join("build.zig"), "").unwrap();
        let hash = "zap-0.1.0-ISc0DC0BAAD0X6wRO4jcg4yLywsgmBYSlOsNhFDSnwV8";
        let cache = root.join("zig-cache");
        write_package_blob(&cache, hash, &[(&format!("{hash}/src/lib.zig"), "pub fn hello() {}\n")]);
        std::fs::write(
            root.join("build.zig.zon"),
            r#".{
    .name = .app,
    .dependencies = .{
        // the package cache holds this one
        .zap = .{ .url = "https://example.com/zap.tar.gz", .hash = "zap-0.1.0-ISc0DC0BAAD0X6wRO4jcg4yLywsgmBYSlOsNhFDSnwV8" },
        .local = .{ .path = "../shared" },
        .gone = .{ .url = "https://example.com/gone.tar.gz", .hash = "gone-1.0.0-BBBBBBBBBB" },
    },
}
"#,
        )
        .unwrap();
        let bin = root.join("tools");
        std::fs::create_dir(&bin).unwrap();
        let zig = bin.join("zig");
        std::fs::write(
            &zig,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  env) printf '%s\\n' '.{{\n    .zig_exe = \"{}\",\n    .std_dir = \"{}\",\n    .global_cache_dir = \"{}\",\n    .version = \"0.16.0\",\n}}' ;;\n  version) echo 0.16.0 ;;\nesac\n",
                zig.display(),
                stdlib.display(),
                cache.display(),
            ),
        )
        .unwrap();
        ide_core::script::make_executable(&zig);
        let mut settings = Settings::default();
        settings.languages.zig.zig = "tools".into();
        let groups = zig_groups(root, root, &settings, &CancellationToken::new());
        let summary: Vec<(&str, &str, Vec<&str>)> = groups
            .iter()
            .map(|g| (g.name.as_str(), g.kind.as_str(), g.roots.iter().map(|r| r.name.as_str()).collect()))
            .collect();
        assert_eq!(
            summary,
            [("Zig 0.16.0", "zig", vec!["stdlib"]), ("Zig packages", "zigPackages", vec!["zap 0.1.0"])]
        );
        let packages = groups.iter().find(|g| g.kind == "zigPackages").unwrap();
        assert_eq!(
            packages.roots[0].path.to_string_lossy(),
            format!("{}!/{hash}", cache.join("p").join(format!("{hash}.tar.gz")).display())
        );
    }
}
