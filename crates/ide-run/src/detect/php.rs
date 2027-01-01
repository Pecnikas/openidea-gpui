//! PHP projects.

use super::{ConfigExt, config, first_existing, read_json};
use crate::RunConfig;
use serde_json::Value as Json;
use std::path::Path;

// ---------------------------------------------------------------- php

/// Composer script names that are lifecycle events Composer fires itself, not commands to run.
fn is_composer_event(name: &str) -> bool {
    name.starts_with("pre-") || name.starts_with("post-") || name == "command"
}

/// The PHPUnit entry point: the project's `vendor/bin/pest` or `vendor/bin/phpunit`, else a global `phpunit`.
fn phpunit_command(root: &Path) -> (String, &'static str) {
    for (runner, label) in [("pest", "Pest"), ("phpunit", "PHPUnit")] {
        let bin = format!("vendor/bin/{runner}{}", if cfg!(windows) { ".bat" } else { "" });
        if root.join(&bin).is_file() {
            return (bin, label);
        }
    }
    ("phpunit".to_owned(), "PHPUnit")
}

/// Composer projects (`composer.json`) and PHPUnit suites (`phpunit.xml`, `phpunit.xml.dist`).
pub(super) fn detect_php(root: &Path, out: &mut Vec<RunConfig>) {
    let composer = read_json(&root.join("composer.json"));
    let phpunit_xml = first_existing(root, &["phpunit.xml", "phpunit.xml.dist", "phpunit.dist.xml"]);
    if composer.is_none() && phpunit_xml.is_none() {
        return;
    }
    let requires = |name: &str| {
        composer.as_ref().is_some_and(|c| {
            ["require", "require-dev"]
                .iter()
                .any(|k| c.get(k).and_then(Json::as_object).is_some_and(|m| m.contains_key(name)))
        })
    };
    if root.join("artisan").is_file() {
        out.push(config("php:artisan-serve", "artisan serve", "php", "php", &["artisan", "serve"]).debug("php-debug"));
    }
    // A Symfony application: PHP's own web server on the front controller's folder. The
    // Symfony CLI's `symfony serve` is not required, and cannot be given Xdebug's options.
    if requires("symfony/framework-bundle")
        && root.join("bin/console").is_file()
        && root.join("public/index.php").is_file()
    {
        out.push(
            config("php:symfony-serve", "Symfony server", "php", "php", &["-S", "127.0.0.1:8000", "-t", "public"])
                .debug("php-debug"),
        );
    }
    let scripts = composer.as_ref().and_then(|c| c.get("scripts")).and_then(Json::as_object);
    // serde_json's map order depends on feature unification with the front end.
    let mut names: Vec<_> = scripts.into_iter().flat_map(|m| m.keys()).collect();
    names.sort_unstable();
    for name in names {
        if is_composer_event(name) {
            continue;
        }
        let c = config(
            format!("composer:{name}"),
            format!("composer {name}"),
            "composer",
            "composer",
            &["run-script", name],
        );
        out.push(if name == "test" { c.test() } else { c });
    }
    if phpunit_xml.is_some()
        || requires("phpunit/phpunit")
        || requires("pestphp/pest")
        || root.join("vendor/bin/phpunit").is_file()
        || root.join("vendor/bin/pest").is_file()
    {
        let (command, label) = phpunit_command(root);
        let mut c = config("phpunit", label, "phpunit", &command, &[]).test().debug("php-debug");
        // A configuration file with a non-default name must be passed explicitly.
        let named = phpunit_xml.as_deref().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned());
        if let Some(file) = named.filter(|f| f == "phpunit.dist.xml") {
            c.args = vec!["--configuration".into(), file];
        }
        // First test configuration is the default for context runs; PHPUnit beats a generic `composer test`.
        let at = out.iter().position(|o| o.is_test).unwrap_or(out.len());
        out.insert(at, c);
    }
}
