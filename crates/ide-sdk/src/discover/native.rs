//! Rust, Go, Zig, .NET and Xcode.

use super::*;

fn rust_sdk(bin: &Path, name: String, source: &str, home: Option<PathBuf>) -> Option<Sdk> {
    let rustc = bin.join(exe("rustc"));
    if !rustc.is_file() {
        return None;
    }
    let version = query(&rustc, &["--version"], VERSION_TIMEOUT)
        .map(|v| v.trim_start_matches("rustc ").split_whitespace().next().unwrap_or_default().to_owned());
    let stdlib = home
        .as_ref()
        .map(|h| h.join("lib/rustlib/src/rust/library"))
        .or_else(|| {
            let sysroot = query(&rustc, &["--print", "sysroot"], VERSION_TIMEOUT)?;
            Some(PathBuf::from(sysroot).join("lib/rustlib/src/rust/library"))
        })
        .filter(|p| p.is_dir());
    Some(Sdk {
        path: bin.into(),
        name,
        version,
        source: source.to_owned(),
        home: home.map(Into::into),
        extra: stdlib.map(Into::into),
    })
}

pub(crate) fn rust() -> Vec<Sdk> {
    let rustup_home =
        std::env::var_os("RUSTUP_HOME").map(PathBuf::from).or_else(|| home_dir().map(|h| h.join(".rustup")));
    let toolchains = rustup_home.map(|h| subdirs(&h.join("toolchains"))).unwrap_or_default();
    let mut out = par_map(&toolchains, |dir| {
        let name = dir.file_name()?.to_string_lossy().into_owned();
        rust_sdk(&dir.join("bin"), name, "rustup", Some(dir.clone()))
    });
    // A rustc not managed by rustup (Homebrew, distro packages).
    if let Some(cargo) = which("cargo") {
        let bin = cargo.parent().map(Path::to_path_buf).unwrap_or_default();
        let is_proxy = bin.ends_with(".cargo/bin");
        if !is_proxy && !out.iter().any(|s| s.path == bin) {
            out.extend(rust_sdk(&bin, format!("{}", bin.display()), "path", None));
        }
    }
    out
}

fn go_version(goroot: &Path) -> Option<String> {
    let text = std::fs::read_to_string(goroot.join("VERSION")).ok();
    let first = text.as_deref().and_then(|t| t.lines().next()).map(str::to_owned);
    first
        .or_else(|| {
            query(&goroot.join("bin").join(exe("go")), &["version"], VERSION_TIMEOUT)?
                .split_whitespace()
                .nth(2)
                .map(str::to_owned)
        })
        .map(|v| v.trim_start_matches("go").to_owned())
}

pub(crate) fn go() -> Vec<Sdk> {
    let mut roots: Vec<(PathBuf, &'static str)> = Vec::new();
    let path_go = which("go");
    let default_gopath =
        path_go.as_ref().and_then(|go| query(go, &["env", "GOPATH"], VERSION_TIMEOUT)).map(PathBuf::from);
    if let Some(go) = path_go.as_ref().filter(|p| !version_managers::is_shim(p))
        && let Some(root) = query(go, &["env", "GOROOT"], VERSION_TIMEOUT)
    {
        roots.push((PathBuf::from(root), "path"));
    }
    for p in ["/usr/local/go", "/opt/homebrew/opt/go/libexec", "/usr/local/opt/go/libexec", "/usr/lib/go"] {
        roots.push((PathBuf::from(p), "system"));
    }
    if let Some(home) = home_dir() {
        for d in subdirs(&home.join("sdk")) {
            roots.push((d, "sdk"));
        }
        for d in subdirs(&home.join("go/pkg/mod/golang.org")) {
            if d.file_name().is_some_and(|n| n.to_string_lossy().starts_with("toolchain@")) {
                roots.push((d, "toolchain"));
            }
        }
    }
    for (d, manager) in version_managers::installs(Tool::Go) {
        roots.extend(pinned::goroot_in_install(&d).map(|r| (r, manager)));
    }
    let mut seen = HashSet::new();
    roots.retain(|(r, _)| {
        r.join("bin").join(exe("go")).is_file() && seen.insert(r.canonicalize().unwrap_or_else(|_| r.clone()))
    });
    par_map(&roots, |(root, source)| {
        let version = go_version(root);
        Some(Sdk {
            path: root.clone().into(),
            name: format!("Go {}", version.clone().unwrap_or_default()).trim().to_owned(),
            version,
            source: (*source).to_owned(),
            home: Some(root.clone().into()),
            extra: default_gopath.clone().map(Into::into),
        })
    })
}

/// The directory holding the `zig` executable of the install rooted at `base`,
/// the way the common distributions lay it out: `zig` at the root (official
/// tarballs, mise / asdf installs), `<base>/bin/zig` (Homebrew) or one
/// directory down (zvm's nested version folders).
fn zig_dir(base: &Path) -> Option<PathBuf> {
    if base.join(exe("zig")).is_file() {
        return Some(base.to_path_buf());
    }
    let bin = base.join(bin_dir());
    if bin.join(exe("zig")).is_file() {
        return Some(bin);
    }
    subdirs(base).into_iter().find(|d| d.join(exe("zig")).is_file())
}

/// Zig toolchains: PATH, Homebrew, zvm and mise / asdf installs. `path` is the
/// directory holding `zig`, which is what `languages.zig.zig` stores.
pub(crate) fn zig() -> Vec<Sdk> {
    let mut roots: Vec<(PathBuf, &'static str)> = Vec::new();
    if let Some(bin) = which("zig").filter(|p| !version_managers::is_shim(p))
        && let Some(dir) = bin.parent()
    {
        roots.push((dir.to_path_buf(), "path"));
    }
    for p in ["/opt/homebrew/opt/zig", "/usr/local/opt/zig"] {
        roots.push((PathBuf::from(p), "system"));
    }
    if let Some(home) = home_dir() {
        for d in subdirs(&home.join(".zvm")) {
            roots.push((d, "zvm"));
        }
    }
    for (d, manager) in version_managers::installs(Tool::Zig) {
        roots.push((d, manager));
    }
    let mut dirs: Vec<(PathBuf, &'static str)> =
        roots.into_iter().filter_map(|(base, source)| zig_dir(&base).map(|dir| (dir, source))).collect();
    let mut seen = HashSet::new();
    dirs.retain(|(dir, _)| seen.insert(dir.canonicalize().unwrap_or_else(|_| dir.clone())));
    par_map(&dirs, |(dir, source)| {
        let version = query(&dir.join(exe("zig")), &["version"], VERSION_TIMEOUT).map(|v| v.trim().to_owned());
        Some(Sdk {
            path: dir.clone().into(),
            name: format!("Zig {}", version.as_deref().unwrap_or_default()).trim().to_owned(),
            version,
            source: (*source).to_owned(),
            home: Some(dir.clone().into()),
            extra: None,
        })
    })
}

/// Xcodes in `/Applications` and `~/Applications` (any name: `Xcode-beta.app`, `Xcode_16.4.app`),
/// for `languages.swift.xcode`; `path` is the `.app`.
pub(crate) fn xcode() -> Vec<Sdk> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let dirs = [Some(PathBuf::from("/Applications")), home_dir().map(|h| h.join("Applications"))];
    let mut apps: Vec<PathBuf> = dirs
        .into_iter()
        .flatten()
        .flat_map(|d| subdirs(&d))
        .filter(|app| app.extension() == Some(OsStr::new("app")))
        .filter(|app| app.join("Contents/Developer/usr/bin/xcodebuild").is_file())
        .collect();
    apps.sort();
    apps.into_iter()
        .map(|app| {
            let version = std::fs::read_to_string(app.join("Contents/version.plist"))
                .ok()
                .and_then(|plist| plist_string(&plist, "CFBundleShortVersionString"));
            let stem = app.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            Sdk {
                name: match &version {
                    Some(v) => format!("{stem} {v}"),
                    None => stem,
                },
                path: app.clone().into(),
                version,
                source: "system".to_owned(),
                home: Some(app.join("Contents/Developer").into()),
                extra: None,
            }
        })
        .collect()
}

/// The `<string>` after `<key>key</key>` of an XML property list.
fn plist_string(plist: &str, key: &str) -> Option<String> {
    let rest = &plist[plist.find(&format!("<key>{key}</key>"))?..];
    let value = &rest[rest.find("<string>")? + "<string>".len()..];
    Some(value[..value.find("</string>")?].trim().to_owned()).filter(|v| !v.is_empty())
}

#[test]
fn reads_xcodes_version_plist() {
    let plist = "<dict>\n\t<key>BuildVersion</key>\n\t<string>7</string>\n\t<key>CFBundleShortVersionString</key>\n\t<string>26.1</string>\n</dict>";
    assert_eq!(plist_string(plist, "CFBundleShortVersionString").as_deref(), Some("26.1"));
    assert_eq!(plist_string(plist, "CFBundleVersion"), None);
}

/// The SDKs `dotnet --list-sdks` reports, newest first: only the `dotnet` that runs
/// `dotnet new` can use them.
pub(crate) fn dotnet() -> Vec<Sdk> {
    let Some(dotnet) = which("dotnet") else { return Vec::new() };
    dotnet_sdks(&query(&dotnet, &["--list-sdks"], VERSION_TIMEOUT).unwrap_or_default())
}

/// `10.0.401 [/usr/local/share/dotnet/sdk]` lines, oldest first, as SDKs newest first.
pub(crate) fn dotnet_sdks(list: &str) -> Vec<Sdk> {
    list.lines()
        .filter_map(|line| {
            let (version, root) = line.trim().split_once(" [")?;
            let dir = Path::new(root.strip_suffix(']')?).join(version);
            let channel: Vec<&str> = version.split(['.', '-']).take(2).collect();
            Some(Sdk {
                path: dir.into(),
                name: format!(".NET {}", channel.join(".")),
                version: Some(version.to_owned()),
                source: "dotnet".into(),
                home: None,
                extra: None,
            })
        })
        .rev()
        .collect()
}

#[cfg(test)]
mod dotnet_tests {
    #[test]
    fn lists_sdks_newest_first() {
        let sdks = super::dotnet_sdks(
            "8.0.404 [/usr/local/share/dotnet/sdk]\n10.0.100-rc.2.25502.107 [/usr/local/share/dotnet/sdk]\n\nnot an sdk\n",
        );
        let shown: Vec<_> = sdks.iter().map(|s| (s.name.as_str(), s.version.as_deref().unwrap())).collect();
        assert_eq!(shown, [(".NET 10.0", "10.0.100-rc.2.25502.107"), (".NET 8.0", "8.0.404")]);
        assert!(sdks[1].path.ends_with("sdk/8.0.404"));
        assert!(super::dotnet_sdks("").is_empty());
    }
}

#[cfg(test)]
mod zig_tests {
    use super::*;

    #[test]
    fn finds_the_zig_directory_of_each_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let install = |rel: &str| {
            let dir = tmp.path().join(rel);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(exe("zig")), "").unwrap();
            dir
        };
        // Official tarballs and mise / asdf installs: `zig` at the root.
        let root = install("0.14.1");
        assert_eq!(zig_dir(&root), Some(root));
        // Homebrew: <opt>/bin/zig.
        let brew = install("brew/bin");
        assert_eq!(zig_dir(brew.parent().unwrap()), Some(brew));
        // zvm: one directory down.
        let zvm = install("zvm/x");
        assert_eq!(zig_dir(&tmp.path().join("zvm")), Some(zvm));
        assert_eq!(zig_dir(&tmp.path().join("missing")), None);
    }
}
