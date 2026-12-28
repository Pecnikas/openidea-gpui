//! Inspection profiles (web: `platform/inspections.ts`). Every diagnostic producer is an inspection:
//! a language server (`lsp:<server>`), refined per diagnostic code (`lsp:<server>:<code>`), or a
//! check the IDE runs itself. The profile in effect drops disabled inspections and remaps severities
//! before the editor and the Problems view show them.

use ide_core::settings::{InspectionLevel, InspectionOverride, Settings};
use ide_core::{Diagnostic, Severity};
use std::collections::BTreeMap;

pub type Profile = BTreeMap<String, InspectionOverride>;

/// A check the IDE runs itself: id, the producer its diagnostics arrive under, name, group, the
/// level when the profile sets none, whether it is on when the profile does not say.
pub struct Builtin {
    pub id: &'static str,
    pub producer: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    pub level: Option<InspectionLevel>,
    pub enabled: bool,
    /// Its own options: key, label, whether it is on when the profile does not say.
    pub options: &'static [(&'static str, &'static str, bool)],
}

const fn builtin(
    id: &'static str,
    producer: &'static str,
    name: &'static str,
    group: &'static str,
    level: Option<InspectionLevel>,
) -> Builtin {
    Builtin { id, producer, name, group, level, enabled: true, options: &[] }
}

const fn python(id: &'static str, producer: &'static str, name: &'static str, level: InspectionLevel) -> Builtin {
    builtin(id, producer, name, "Python", Some(level))
}

const fn django(id: &'static str, producer: &'static str, name: &'static str) -> Builtin {
    builtin(id, producer, name, "Django", Some(InspectionLevel::Warning))
}

pub const BUILTINS: &[Builtin] = &[
    builtin(
        "builtin:merge-conflict-markers",
        "merge-conflict-markers",
        "Unresolved merge conflict markers",
        "Version control",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:dependency-versions",
        "dependency-versions",
        "Newer dependency version available",
        "Cargo",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin("builtin:syntax", "syntax", "Syntax errors", "General", Some(InspectionLevel::Error)),
    builtin("builtin:file-references", "file-references", "Unresolved file references", "General", None),
    builtin("builtin:build", "build", "Build problems", "General", None),
    builtin("builtin:spelling", "spelling", "Typo", "Proofreading", Some(InspectionLevel::Typo)),
    builtin(
        "builtin:cpp-unimplemented",
        crate::cppcode::PRODUCER,
        "Function declared but never defined",
        "C/C++",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:pydantic-fields",
        crate::pydantic::PRODUCER,
        "Undeclared field in a Pydantic validator",
        "Python",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:csharp-unused-types",
        crate::csharpunused::PRODUCER,
        "Type is never used",
        "C#",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:http-json-body",
        crate::httpjson::PRODUCER,
        "Invalid JSON request body",
        "HTTP Client",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:github-workflow-undefined-needs",
        crate::workflowneeds::UNDEFINED,
        "Undefined job dependency",
        "GitHub Actions",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:github-workflow-cyclic-needs",
        crate::workflowneeds::CYCLIC,
        "Cyclic job dependency",
        "GitHub Actions",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:editorconfig-invalid-value",
        crate::editorconfig::INVALID_VALUE,
        "Invalid property value",
        "EditorConfig",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:editorconfig-duplicate-property",
        crate::editorconfig::DUPLICATE_PROPERTY,
        "Duplicate property",
        "EditorConfig",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:editorconfig-misplaced-root",
        crate::editorconfig::MISPLACED_ROOT,
        "'root' inside a section",
        "EditorConfig",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:maven-duplicate-dependencies",
        crate::pomdup::PRODUCER,
        "Duplicate dependencies",
        "Maven",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:cucumber-undefined-step",
        crate::cucumber::PRODUCER,
        "Undefined step",
        "Gherkin",
        Some(InspectionLevel::Warning),
    ),
    Builtin {
        options: &[("ignoreComparisonToZero", "Ignore comparison to zero", true)],
        ..python(
            "builtin:python-simplify-boolean-check",
            "python-simplify-boolean-check",
            "Redundant boolean variable check",
            InspectionLevel::WeakWarning,
        )
    },
    python(
        "builtin:python-assignment-to-loop-or-with-parameter",
        "python-assignment-to-loop-or-with-parameter",
        "Assignments to 'for' loop or 'with' statement parameter",
        InspectionLevel::WeakWarning,
    ),
    python(
        "builtin:python-single-quoted-docstring",
        "python-single-quoted-docstring",
        "Single quoted docstring",
        InspectionLevel::WeakWarning,
    ),
    python(
        "builtin:python-shadowing-names",
        "python-shadowing-names",
        "Shadowing names from outer scopes",
        InspectionLevel::WeakWarning,
    ),
    python(
        "builtin:python-unnecessary-backslash",
        "python-unnecessary-backslash",
        "Redundant backslash",
        InspectionLevel::Warning,
    ),
    python(
        "builtin:python-method-first-arg-assignment",
        "python-method-first-arg-assignment",
        "Reassigning the first argument of a method",
        InspectionLevel::Warning,
    ),
    Builtin {
        options: &[("ignoreConstantInTheMiddle", "Ignore statements with a constant in the middle", false)],
        ..python(
            "builtin:python-chained-comparisons",
            "python-chained-comparisons",
            "Too complex chained comparisons",
            InspectionLevel::WeakWarning,
        )
    },
    Builtin {
        options: &[
            ("myIgnorePercOperator", "Ignore argument of % operator", false),
            ("myIgnoreTupleInReturn", "Ignore tuples", false),
            ("myIgnoreEmptyBaseClasses", "Ignore empty lists of base classes", false),
        ],
        ..python(
            "builtin:python-redundant-parentheses",
            "python-redundant-parentheses",
            "Redundant parentheses",
            InspectionLevel::WeakWarning,
        )
    },
    python(
        "builtin:python-comparison-with-none",
        "python-comparison-with-none",
        "Using equality operators to compare with None",
        InspectionLevel::WeakWarning,
    ),
    python(
        "builtin:python-list-creation",
        "python-list-creation",
        "List initialization can be replaced with a literal",
        InspectionLevel::WeakWarning,
    ),
    python(
        "builtin:python-incorrect-docstring",
        "python-incorrect-docstring",
        "Incorrect docstring",
        InspectionLevel::WeakWarning,
    ),
    python(
        "builtin:python-nested-decorators",
        "python-nested-decorators",
        "Problematic nesting of decorators",
        InspectionLevel::WeakWarning,
    ),
    python(
        "builtin:python-dict-creation",
        "python-dict-creation",
        "Dictionary initialization can be replaced with a literal",
        InspectionLevel::WeakWarning,
    ),
    python(
        "builtin:python-shadowing-builtins",
        "python-shadowing-builtins",
        "Shadowing built-in names",
        InspectionLevel::WeakWarning,
    ),
    Builtin {
        enabled: false,
        ..python(
            "builtin:python-augment-assignment",
            "python-augment-assignment",
            "Assignment can be replaced with augmented assignment",
            InspectionLevel::WeakWarning,
        )
    },
    python(
        "builtin:python-decorator-outside-class",
        "python-decorator-outside-class",
        "Class-specific decorator is used outside the class",
        InspectionLevel::Warning,
    ),
    python(
        "builtin:python-default-argument",
        "python-default-argument",
        "The default argument is mutable",
        InspectionLevel::Warning,
    ),
    python("builtin:python-division-by-zero", "python-division-by-zero", "Division by zero", InspectionLevel::Warning),
    django("builtin:django-close-tag", "django-close-tag", "Mismatched opening and closing tags"),
    django("builtin:django-broken-line-comment", "django-broken-line-comment", "Broken line comment"),
    django("builtin:django-duplicated-block-names", "django-duplicated-block-names", "Duplicated block names"),
    django(
        "builtin:django-end-block-names",
        "django-end-block-names",
        "Django endblock name doesn't match the block name",
    ),
    django("builtin:django-extends-tag-position", "django-extends-tag-position", "Misplaced {% extends %} tag"),
    django(
        "builtin:django-comparison-whitespace",
        "django-comparison-whitespace",
        "Invalid comparison expression in Django template",
    ),
    django("builtin:django-missing-template", "django-missing-template", "Unresolved Django template reference"),
    django("builtin:django-unresolved-url", "django-unresolved-url", "Unresolved Django URL reference"),
    django("builtin:django-url-arguments", "django-url-arguments", "Incorrect arguments in the {% url %} tag"),
    django(
        "builtin:django-unresolved-static-reference",
        "django-unresolved-static-reference",
        "Unresolved static reference",
    ),
    django("builtin:django-unresolved-partial", "django-unresolved-partial", "Unresolved Django partial name"),
    django("builtin:django-unloaded-tag", "django-unloaded-tag", "Unresolved Django template tag"),
    django("builtin:django-unloaded-filter", "django-unloaded-filter", "Unresolved Django template filter"),
    builtin(
        "builtin:jinja-missing-template",
        "jinja-missing-template",
        "Unresolved Jinja2 template reference",
        "Jinja2",
        Some(InspectionLevel::Warning),
    ),
];

fn by_producer(producer: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.producer == producer)
}

/// Inspection id of everything `producer` reports.
pub fn producer_id(producer: &str) -> String {
    by_producer(producer).map_or_else(|| format!("lsp:{producer}"), |b| b.id.to_owned())
}

/// Whether inspection `id` is on when the profile does not say.
pub fn enabled_by_default(id: &str) -> bool {
    BUILTINS.iter().find(|b| b.id == id).is_none_or(|b| b.enabled)
}

/// Whether the option `key` of what `producer` reports is on.
pub fn option(profile: &Profile, producer: &str, key: &str) -> bool {
    let Some(builtin) = by_producer(producer) else { return false };
    let own = profile.get(builtin.id).and_then(|o| o.options.as_ref()?.get(key).copied());
    own.unwrap_or_else(|| builtin.options.iter().any(|(k, _, on)| *k == key && *on))
}

/// The editor severity a highlighting level is shown with.
pub fn severity(level: InspectionLevel) -> Severity {
    match level {
        InspectionLevel::Error => Severity::Error,
        InspectionLevel::Warning | InspectionLevel::ServerProblem => Severity::Warning,
        InspectionLevel::WeakWarning | InspectionLevel::Typo => Severity::Info,
        InspectionLevel::None => Severity::Hint,
    }
}

/// The overrides of the profile in effect.
pub fn profile_of(settings: &Settings) -> Profile {
    settings.inspections.active().clone()
}

/// `items` of `producer` under `profile`: disabled inspections dropped, severity overrides applied
/// (a code's own override wins over its producer's, which wins over a built-in check's level).
/// Whether `profile` shows what `producer` reports: a check whose problems nobody sees need not run.
pub fn is_on(profile: &Profile, producer: &str) -> bool {
    let base = producer_id(producer);
    profile.get(&base).and_then(|o| o.enabled).unwrap_or_else(|| enabled_by_default(&base))
}

pub fn apply(profile: &Profile, producer: &str, items: &[Diagnostic]) -> Vec<Diagnostic> {
    let base = producer_id(producer);
    let own = profile.get(&base);
    if !is_on(profile, producer) {
        return Vec::new();
    }
    let fallback = by_producer(producer).and_then(|b| b.level);
    items
        .iter()
        .filter_map(|d| {
            let code = d.code.as_ref().and_then(|c| profile.get(&format!("{base}:{c}")));
            if code.and_then(|c| c.enabled) == Some(false) {
                return None;
            }
            let level = code.and_then(|c| c.severity).or(own.and_then(|o| o.severity)).or(fallback);
            let mut d = d.clone();
            if let Some(level) = level {
                d.severity = severity(level);
            }
            Some(d)
        })
        .collect()
}
