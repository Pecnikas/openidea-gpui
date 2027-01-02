//! Inspection profiles. Every diagnostic producer is an inspection:
//! a language server (`lsp:<server>`), refined per diagnostic code (`lsp:<server>:<code>`), or a
//! check the IDE runs itself. The profile in effect drops disabled inspections and remaps severities
//! before the editor and the Problems view show them.

use ide_core::Diagnostic;
use ide_core::settings::{InspectionLevel, Settings};

pub use ide_host::inspections::{Profile, severity};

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
    builtin(
        "builtin:dockerfile-advice",
        ide_host::formats::DOCKERFILE_ADVICE,
        "Advice on Dockerfiles",
        "Docker",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin("builtin:build", "build", "Build problems", "General", None),
    builtin("builtin:spelling", "spelling", "Typo", "Proofreading", Some(InspectionLevel::Typo)),
    builtin(
        "builtin:cpp-unimplemented",
        crate::lang::native::cppcode::PRODUCER,
        "Function declared but never defined",
        "C/C++",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:pydantic-fields",
        crate::lang::py::pydantic::PRODUCER,
        "Undeclared field in a Pydantic validator",
        "Python",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:csharp-unused-types",
        crate::lang::dotnet::csharpunused::PRODUCER,
        "Type is never used",
        "C#",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:http-json-body",
        crate::http::httpjson::PRODUCER,
        "Invalid JSON request body",
        "HTTP Client",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:github-workflow-undefined-needs",
        crate::lang::config::workflowneeds::UNDEFINED,
        "Undefined job dependency",
        "GitHub Actions",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:github-workflow-cyclic-needs",
        crate::lang::config::workflowneeds::CYCLIC,
        "Cyclic job dependency",
        "GitHub Actions",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:github-workflow-missing-uses",
        ide_formats::ci::github::MISSING_USES,
        "Missing local action or workflow",
        "GitHub Actions",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:github-workflow-undefined-property",
        ide_formats::ci::github::UNDEFINED_PROPERTY,
        "Undefined context property",
        "GitHub Actions",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:gitlab-ci-undefined-stage",
        ide_formats::ci::gitlab::UNDEFINED_STAGE,
        "Undefined stage",
        "GitLab CI",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:gitlab-ci-undefined-job",
        ide_formats::ci::gitlab::UNDEFINED_JOB,
        "Undefined job",
        "GitLab CI",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:gitlab-ci-undefined-reference",
        ide_formats::ci::gitlab::UNDEFINED_REFERENCE,
        "Unresolved '!reference'",
        "GitLab CI",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:gitlab-ci-cyclic-jobs",
        ide_formats::ci::gitlab::CYCLIC,
        "Cyclic job dependency",
        "GitLab CI",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:editorconfig-invalid-value",
        crate::lang::config::editorconfig::INVALID_VALUE,
        "Invalid property value",
        "EditorConfig",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:editorconfig-duplicate-property",
        crate::lang::config::editorconfig::DUPLICATE_PROPERTY,
        "Duplicate property",
        "EditorConfig",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:editorconfig-misplaced-root",
        crate::lang::config::editorconfig::MISPLACED_ROOT,
        "'root' inside a section",
        "EditorConfig",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:markdown-outdated-toc",
        crate::lang::markup::mdproblems::OUTDATED_TOC,
        "Outdated table of contents",
        "Markdown",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:markdown-header-space",
        crate::lang::markup::mdproblems::HEADER_SPACE,
        "Missing space after header marker",
        "Markdown",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:markdown-unused-link-definition",
        crate::lang::markup::mdproblems::UNUSED_DEFINITION,
        "Unused link definition",
        "Markdown",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:markdown-duplicate-link-definition",
        crate::lang::markup::mdproblems::DUPLICATE_DEFINITION,
        "Duplicate link definition",
        "Markdown",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:markdown-missing-file",
        ide_host::formats::markdown::MISSING_FILE,
        "Link to a missing file",
        "Markdown",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:markdown-missing-heading",
        ide_host::formats::markdown::MISSING_HEADING,
        "Link to a missing heading",
        "Markdown",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:markdown-undefined-label",
        ide_host::formats::markdown::UNDEFINED_LABEL,
        "Undefined link label",
        "Markdown",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:markdown-missing-note",
        ide_host::formats::markdown::MISSING_NOTE,
        "Link to a missing note",
        "Markdown",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:maven-duplicate-dependencies",
        crate::lang::jvm::build::pomdup::PRODUCER,
        "Duplicate dependencies",
        "Maven",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:maven-undefined-property",
        crate::lang::jvm::build::pommodel::PROPERTY,
        "Undefined Maven property",
        "Maven",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:maven-missing-coordinate",
        crate::lang::jvm::build::pommodel::COORDINATE,
        "Missing Maven coordinate",
        "Maven",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:maven-missing-version",
        crate::lang::jvm::build::pommodel::VERSION,
        "Missing dependency version",
        "Maven",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:maven-invalid-model-value",
        crate::lang::jvm::build::pommodel::VALUE,
        "Invalid Maven model value",
        "Maven",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:maven-duplicate-definition",
        crate::lang::jvm::build::pommodel::DEFINITION,
        "Duplicate Maven definition",
        "Maven",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:maven-unknown-element",
        crate::lang::jvm::build::pommodel::ELEMENT,
        "Unknown Maven element",
        "Maven",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:java-unnecessary-label-on-break-statement",
        crate::lang::jvm::java::javainspect::BREAK_LABEL,
        "Unnecessary label on 'break' statement",
        "Java",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:java-for-loop-replaceable-by-while",
        crate::lang::jvm::java::javainspect::FOR_AS_WHILE,
        "'for' loop may be replaced by 'while' loop",
        "Java",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:java-unnecessary-block-statement",
        crate::lang::jvm::java::javainspect::CODE_BLOCK,
        "Unnecessary code block",
        "Java",
        Some(InspectionLevel::None),
    ),
    builtin(
        "builtin:java-multiple-variables-in-declaration",
        crate::lang::jvm::java::javainspect::MULTIPLE_VARIABLES,
        "Multiple variables in one declaration",
        "Java",
        Some(InspectionLevel::None),
    ),
    builtin(
        "builtin:java-default-not-last-case-in-switch",
        crate::lang::jvm::java::javainspect::DEFAULT_NOT_LAST,
        "'default' not last case in 'switch'",
        "Java",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:java-text-label-in-switch-statement",
        crate::lang::jvm::java::javainspect::TEXT_LABEL,
        "Text label in 'switch' statement",
        "Java",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:java-missorted-modifiers",
        crate::lang::jvm::java::javainspect::MODIFIERS,
        "Missorted modifiers",
        "Java",
        Some(InspectionLevel::None),
    ),
    builtin(
        "builtin:properties-trailing-spaces",
        crate::code::analysis::configinspect::TRAILING_SPACES,
        "Trailing spaces in property",
        "Properties files",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:xml-empty-tag-body",
        crate::code::analysis::configinspect::EMPTY_ELEMENT,
        "Empty element content",
        "XML",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:diesel-schema",
        crate::lang::rust::diesel::SCHEMA,
        "Diesel schema that differs from the database",
        "Rust",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:diesel-models",
        crate::lang::rust::diesel::MODEL,
        "Diesel struct field without a column",
        "Rust",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:sqlx-rows",
        crate::lang::rust::diesel::ROWS,
        "sqlx query without a column its struct needs",
        "Rust",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:rust-blocking-in-async",
        "rust-blocking-in-async",
        "Blocking call in async code",
        "Rust",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:rust-blocking-files-in-async",
        "rust-blocking-files-in-async",
        "Blocking file access in async code",
        "Rust",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:axum-routes",
        crate::lang::rust::axumroutes::PRODUCER,
        "Axum route that panics at startup",
        "Rust",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:koin-missing-definition",
        crate::lang::jvm::kotlin::koinmissing::PRODUCER,
        "Missing Koin definition",
        "Kotlin",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:gradle-catalog-unresolved-reference",
        crate::code::analysis::configinspect::CATALOG_REFERENCE,
        "Unresolved reference in version catalog",
        "Gradle",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:cucumber-undefined-step",
        crate::testing::cucumber::PRODUCER,
        "Undefined step",
        "Gherkin",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:js-shorthand-object-property",
        "js-shorthand-object-property",
        "Property can be replaced with shorthand",
        "JavaScript and TypeScript",
        Some(InspectionLevel::None),
    ),
    Builtin {
        enabled: false,
        ..builtin(
            "builtin:js-operator-assignment",
            "js-operator-assignment",
            "Assignment can be replaced with operator assignment",
            "JavaScript and TypeScript",
            Some(InspectionLevel::Warning),
        )
    },
    builtin(
        "builtin:js-arrow-function-braces",
        "js-arrow-function-braces",
        "Redundant braces around arrow function body",
        "JavaScript and TypeScript",
        Some(InspectionLevel::None),
    ),
    builtin(
        "builtin:js-string-concatenation-template",
        "js-string-concatenation-template",
        "String concatenation is used instead of template literal",
        "JavaScript and TypeScript",
        Some(InspectionLevel::None),
    ),
    builtin(
        "builtin:regexp-duplicate-alternation-branch",
        "regexp-duplicate-alternation-branch",
        "Duplicate branch in alternation",
        "RegExp",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:php-unnecessary-stop-statement",
        "php-unnecessary-stop-statement",
        "Unnecessary 'return/continue' statement",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    Builtin {
        enabled: false,
        ..builtin(
            "builtin:php-traditional-array-literal",
            "php-traditional-array-literal",
            "Traditional syntax array literal detected",
            "PHP",
            Some(InspectionLevel::WeakWarning),
        )
    },
    Builtin {
        enabled: false,
        ..builtin(
            "builtin:php-unnecessary-double-quotes",
            "php-unnecessary-double-quotes",
            "Double quotes are unnecessary",
            "PHP",
            Some(InspectionLevel::WeakWarning),
        )
    },
    builtin(
        "builtin:php-isset-nested-access",
        "php-isset-nested-access",
        "'isset' can check nested array access and sub properties directly",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:php-array-push-single-element",
        "php-array-push-single-element",
        "'array_push()' with single element",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:php-unnecessary-else-branch",
        "php-unnecessary-else-branch",
        "Unnecessary 'else'",
        "PHP",
        Some(InspectionLevel::None),
    ),
    // Intelephense reports the same error; the fixes are offered on it, too.
    Builtin {
        enabled: false,
        ..builtin(
            "builtin:php-void-return-value",
            "php-void-return-value",
            "Value returned from a 'void' function",
            "PHP",
            Some(InspectionLevel::Error),
        )
    },
    builtin(
        "builtin:php-switch-match",
        "php-switch-match",
        "'switch' can be replaced with 'match' expression",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:php-str-functions",
        "php-str-functions",
        "'strpos()' or 'substr()' can be replaced with 'str_*()'",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:php-dirname-file",
        "php-dirname-file",
        "'dirname(__FILE__)' can be replaced with '__DIR__'",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:php-isset-coalesce",
        "php-isset-coalesce",
        "'isset' can be replaced with '??'",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    Builtin {
        enabled: false,
        ..builtin(
            "builtin:php-is-null",
            "php-is-null",
            "'is_null()' can be replaced with a comparison",
            "PHP",
            Some(InspectionLevel::WeakWarning),
        )
    },
    builtin(
        "builtin:php-get-class",
        "php-get-class",
        "'get_class()' can be replaced with '::class'",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:php-type-cast",
        "php-type-cast",
        "Function call can be replaced with a type cast",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:php-combined-assignment",
        "php-combined-assignment",
        "Assignment can be replaced with a combined assignment",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:php-alias-function",
        "php-alias-function",
        "Function alias usage",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:php-short-ternary",
        "php-short-ternary",
        "Ternary can be replaced with '?:'",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:php-redundant-cast",
        "php-redundant-cast",
        "Redundant cast",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    // Pest and Laravel bind closures to an object, which a static one refuses.
    Builtin {
        enabled: false,
        ..builtin(
            "builtin:php-static-closure",
            "php-static-closure",
            "Closure can be static",
            "PHP",
            Some(InspectionLevel::WeakWarning),
        )
    },
    builtin(
        "builtin:php-nullsafe",
        "php-nullsafe",
        "Ternary can be replaced with '?->'",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:php-first-class-callable",
        "php-first-class-callable",
        "'Closure::fromCallable()' can be replaced with a first-class callable",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:php-implode-order",
        "php-implode-order",
        "Legacy 'implode()' argument order",
        "PHP",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:html-required-alt-attribute",
        "html-required-alt-attribute",
        "Missing required 'alt' attribute",
        "HTML",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:html-extra-closing-tag",
        "html-extra-closing-tag",
        "Redundant closing tag",
        "HTML",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:html-required-title-element",
        "html-required-title-element",
        "Missing required 'title' element",
        "HTML",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:html-empty-self-closing-tag",
        "html-empty-self-closing-tag",
        "Empty tag",
        "HTML",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:kotlin-throw-in-raise",
        "kotlin-throw-in-raise",
        "Exception thrown in an Arrow Raise scope",
        "Kotlin",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:kotlin-unused-either",
        "kotlin-unused-either",
        "Unused Either in an Arrow Raise scope",
        "Kotlin",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:kotlin-blocking-in-coroutine",
        "kotlin-blocking-in-coroutine",
        "Blocking call in a coroutine",
        "Kotlin",
        Some(InspectionLevel::WeakWarning),
    ),
    builtin(
        "builtin:ktor-path-parameter",
        "ktor-path-parameter",
        "Ktor path parameter that the route does not have",
        "Kotlin",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:kotlin-hardcoded-secret",
        crate::code::analysis::textinspect::KOTLIN_SECRET,
        "Secret in a string literal",
        "Kotlin",
        Some(InspectionLevel::None),
    ),
    builtin(
        "builtin:yaml-recursive-alias",
        "yaml-recursive-alias",
        "Recursive alias",
        "YAML",
        Some(InspectionLevel::Error),
    ),
    builtin(
        "builtin:yaml-incompatible-types",
        "yaml-incompatible-types",
        "Suspicious type mismatch",
        "YAML",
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
    python(
        "builtin:python-set-function-to-literal",
        "python-set-function-to-literal",
        "Function call can be replaced with set literal",
        InspectionLevel::WeakWarning,
    ),
    python(
        "builtin:python-broad-exception",
        "python-broad-exception",
        "Overly broad 'except' clause",
        InspectionLevel::WeakWarning,
    ),
    python(
        "builtin:python-property-definition",
        "python-property-definition",
        "Incorrect property definition",
        InspectionLevel::Warning,
    ),
    python(
        "builtin:python-duplicate-dict-keys",
        "python-duplicate-dict-keys",
        "Dictionary contains duplicate keys",
        InspectionLevel::Warning,
    ),
    python(
        "builtin:python-fastapi-path-parameter",
        "python-fastapi-path-parameter",
        "Path parameter missing from a FastAPI function",
        InspectionLevel::Warning,
    ),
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
        "builtin:go-jet-alias",
        "go-jet-alias",
        "go-jet column name without a field in the result struct",
        "Go",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:go-jet-stale",
        "go-jet-stale",
        "go-jet code does not fit the database",
        "Go",
        Some(InspectionLevel::Warning),
    ),
    builtin(
        "builtin:sql-unresolved",
        "sql-unresolved",
        "Unresolved table or column in a string",
        "SQL",
        Some(InspectionLevel::Warning),
    ),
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

/// The group of a built-in check, as the source of its problems.
pub fn producer_name(producer: &str) -> Option<&'static str> {
    by_producer(producer).map(|b| b.group)
}

/// Whether the built-in check `producer` marks what it finds: at the level None it only offers its fixes.
pub fn is_shown(profile: &Profile, producer: &str) -> bool {
    let level = profile.get(&producer_id(producer)).and_then(|o| o.severity);
    level.or(by_producer(producer).and_then(|b| b.level)) != Some(InspectionLevel::None)
}

/// Inspection id of everything `producer` reports.
pub fn producer_id(producer: &str) -> String {
    by_producer(producer).map_or_else(|| format!("lsp:{producer}"), |b| b.id.to_owned())
}

/// Whether the project's profile keeps what `producer` reports.
pub fn is_on_in(backend: &crate::backend::Backend, producer: &str) -> bool {
    let profile = backend.read_effective(profile_of);
    is_on(&profile, producer)
}

/// The level of what `producer` reports when the profile sets none.
pub fn default_level(producer: &str) -> Option<InspectionLevel> {
    by_producer(producer).and_then(|b| b.level)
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

/// The overrides of the profile in effect.
pub fn profile_of(settings: &Settings) -> Profile {
    settings.inspections.active().clone()
}

/// Whether `profile` shows what `producer` reports: a check whose problems nobody sees need not run.
pub fn is_on(profile: &Profile, producer: &str) -> bool {
    let base = producer_id(producer);
    profile.get(&base).and_then(|o| o.enabled).unwrap_or_else(|| enabled_by_default(&base))
}

/// `items` of `producer` under `profile`: disabled inspections dropped, severity overrides applied
/// (a code's own override wins over its producer's, which wins over a built-in check's level).
pub fn apply(profile: &Profile, producer: &str, items: &[Diagnostic]) -> Vec<Diagnostic> {
    if !is_on(profile, producer) {
        return Vec::new();
    }
    ide_host::inspections::apply(profile, &producer_id(producer), default_level(producer), items.iter().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_knows_its_inspections_as_they_are_listed_here() {
        for (producer, id, level) in ide_host::formats::INSPECTIONS {
            let listed = by_producer(producer).unwrap();
            assert_eq!((listed.id, listed.level, listed.enabled), (id, Some(level), true));
        }
    }
}
