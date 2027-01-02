//! The versions of the npm packages in `registry::TOOLS`. The IDE installs these and not `@latest`, so that a release
//! of a server cannot break an IDE that is already out; the update check offers them to whoever has an older one.
//! A package that must not be another version at all has it in `registry.rs` instead (`MDX_LANGUAGE_SERVER`).
//!
//! The suites of `testenv` test with their own list (`testenv/versions.env`, `testenv/install/web.sh`): raise both.

const NPM: &[(&str, &str)] = &[
    ("@angular/language-server", "22.3.4"),
    ("@astrojs/language-server", "2.17.5"),
    ("@biomejs/biome", "2.6.12"),
    ("@devcontainers/cli", "0.93.0"),
    ("@prisma/language-server", "31.13.0"),
    ("@stylelint/language-server", "1.2.0"),
    ("@tailwindcss/language-server", "0.16.0"),
    ("@vtsls/language-server", "0.3.0"),
    ("@vue/language-server", "3.4.5"),
    ("bash-language-server", "5.8.1"),
    ("dockerfile-language-server-nodejs", "0.15.0"),
    ("dprint", "0.67.2"),
    ("fish-lsp", "1.1.5"),
    ("graphql-language-service-cli", "5.0.0"),
    ("intelephense", "1.18.5"),
    ("oxfmt", "0.85.0"),
    ("oxlint", "1.100.0"),
    ("prettier", "3.10.3"),
    ("pyright", "1.1.414"),
    ("some-sass-language-server", "2.3.10"),
    ("svelte-language-server", "0.19.3"),
    ("typescript-language-server", "6.1.0"),
    ("typescript-svelte-plugin", "0.3.56"),
    ("vscode-langservers-extracted", "4.10.0"),
    ("yaml-language-server", "2.0.0"),
];

/// The version to install of an npm package that `registry.rs` names without one.
pub(crate) fn npm(package: &str) -> Option<&'static str> {
    NPM.iter().find(|(name, _)| *name == package).map(|(_, version)| *version)
}

/// What to hand to npm for an entry of `Method::Npm`.
pub(crate) fn npm_spec(package: &str) -> String {
    npm(package).map_or_else(|| package.to_owned(), |version| format!("{package}@{version}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Method, TOOLS};
    use crate::{npm_exact_version, npm_name, registry};

    #[test]
    fn every_npm_package_and_go_module_has_a_version() {
        let mut used = Vec::new();
        for method in TOOLS.iter().flat_map(|tool| [Some(tool.method), tool.fallback]).flatten() {
            match method {
                Method::Npm { packages } => {
                    for package in packages {
                        let spec = npm_spec(package);
                        // Any TypeScript 6 has the API that the servers load.
                        assert!(*package == registry::TYPESCRIPT || npm_exact_version(&spec).is_some(), "{spec}");
                        used.push(npm_name(package));
                    }
                }
                Method::Go { module } => {
                    assert!(registry::go_version(module).is_some_and(|v| v.split('.').count() == 3), "{module}");
                }
                _ => {}
            }
        }
        for (name, _) in NPM {
            assert!(used.contains(name), "no tool installs {name}");
        }
    }
}
