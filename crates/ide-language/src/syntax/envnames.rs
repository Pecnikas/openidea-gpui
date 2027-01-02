//! Names of environment variables in code (`process.env.API_URL`, `import.meta.env.VITE_API_URL`, `os.getenv("API_URL")`)
//! and in the `.env` files that set them. Read from the text. Only names are read: a value can be a secret.

use regex_lite::Regex;
use std::ops::Range;
use std::sync::LazyLock;

/// Longer texts are generated.
const MAX_TEXT: usize = 1_000_000;

/// The language of `.env` files.
pub const DOTENV: &str = "dotenv";

/// The languages whose code reads variables in a way that is known here.
pub const ENV_LANGUAGES: &[&str] = &[
    "astro",
    "csharp",
    "go",
    "java",
    "javascript",
    "javascriptreact",
    "kotlin",
    "php",
    "python",
    "ruby",
    "rust",
    "svelte",
    "typescript",
    "typescriptreact",
    "vue",
];

/// The name of a variable in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvName {
    pub name: String,
    pub range: Range<usize>,
}

/// Each pattern has the name as its first group, which may be empty: the place of a name that is not written yet.
fn patterns(language: &str) -> &'static [Regex] {
    fn read(list: &[&str]) -> Vec<Regex> {
        list.iter().map(|p| Regex::new(p).expect("a valid pattern")).collect()
    }
    static SCRIPT: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        read(&[
            r#"\b(?:process|Bun|import\.meta)\.env(?:\?)?\.([A-Za-z_]\w*|)"#,
            r#"\b(?:process|Bun|import\.meta)\.env\[\s*["'`](\w*)["'`]"#,
            r#"\bDeno\.env\.(?:get|has)\(\s*["'`](\w*)["'`]"#,
        ])
    });
    static PYTHON: LazyLock<Vec<Regex>> =
        LazyLock::new(|| read(&[r#"\b(?:environ\[|environ\.(?:get|pop|setdefault)\(|getenv\()\s*["'](\w*)["']"#]));
    static GO: LazyLock<Vec<Regex>> =
        LazyLock::new(|| read(&[r#"\b(?:os|syscall)\.(?:Getenv|LookupEnv|Setenv|Unsetenv)\(\s*["`](\w*)["`]"#]));
    static RUST: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        read(&[r#"\b(?:env|dotenvy?)::(?:var|var_os|set_var)\(\s*"(\w*)""#, r#"\b(?:option_)?env!\(\s*"(\w*)""#])
    });
    static JVM: LazyLock<Vec<Regex>> =
        LazyLock::new(|| read(&[r#"\bSystem\.getenv\(\s*"(\w*)""#, r#"\bgetenv\(\)\[\s*"(\w*)""#]));
    static PHP: LazyLock<Vec<Regex>> =
        LazyLock::new(|| read(&[r#"(?:\b(?:env|getenv)\(|\$_(?:ENV|SERVER)\[)\s*["'](\w*)["']"#]));
    static RUBY: LazyLock<Vec<Regex>> =
        LazyLock::new(|| read(&[r#"\bENV(?:\[|\.(?:fetch|key\?)\(?)\s*["'](\w*)["']"#]));
    static CSHARP: LazyLock<Vec<Regex>> =
        LazyLock::new(|| read(&[r#"\bEnvironment\.(?:Get|Set)EnvironmentVariable\(\s*"(\w*)""#]));
    static FILE: LazyLock<Vec<Regex>> = LazyLock::new(|| read(&[r"(?m)^[ \t]*(?:export[ \t]+)?([A-Za-z_]\w*)[ \t]*="]));
    match language {
        "javascript" | "javascriptreact" | "typescript" | "typescriptreact" | "vue" | "svelte" | "astro" => &SCRIPT,
        "python" => &PYTHON,
        "go" => &GO,
        "rust" => &RUST,
        "java" | "kotlin" => &JVM,
        "php" => &PHP,
        "ruby" => &RUBY,
        "csharp" => &CSHARP,
        DOTENV => &FILE,
        _ => &[],
    }
}

/// The names in `text`, in order.
pub fn env_names(language: &str, text: &str) -> Vec<EnvName> {
    if text.len() > MAX_TEXT {
        return Vec::new();
    }
    let found = patterns(language).iter().flat_map(|pattern| pattern.captures_iter(text));
    let mut names: Vec<EnvName> = found
        .filter_map(|m| m.get(1))
        .map(|name| EnvName { name: name.as_str().to_owned(), range: name.range() })
        .collect();
    names.sort_by_key(|n| n.range.start);
    names
}

/// The name at the byte `at` of `text`, empty where one can be written.
pub fn env_name_at(language: &str, text: &str, at: usize) -> Option<EnvName> {
    let line = text.get(..at)?.rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    let found = env_names(language, &text[line..end]);
    let found = found.into_iter().find(|n| line + n.range.start <= at && at <= line + n.range.end)?;
    Some(EnvName { range: line + found.range.start..line + found.range.end, ..found })
}

/// Whether `name` is that of a file with variables: `.env`, `.env.local`, `prod.env`. Examples and templates count.
pub fn is_env_file(name: &str) -> bool {
    name == ".env" || name.starts_with(".env.") || name.ends_with(".env")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(language: &str, text: &str) -> Vec<String> {
        env_names(language, text).into_iter().map(|n| n.name).collect()
    }

    #[test]
    fn code_reads_variables_in_the_way_of_its_language() {
        let script =
            "process.env.API_URL; process.env['TOKEN']; import.meta.env.VITE_KEY; Deno.env.get(\"HOME\"); env.NO";
        assert_eq!(names("typescript", script), ["API_URL", "TOKEN", "VITE_KEY", "HOME"]);
        let python = "os.environ['A']\nos.environ.get(\"B\", '')\ngetenv('C')\nos.environ[key]";
        assert_eq!(names("python", python), ["A", "B", "C"]);
        assert_eq!(names("go", "os.Getenv(\"A\"); os.LookupEnv(`B`)"), ["A", "B"]);
        assert_eq!(names("rust", "std::env::var(\"A\")?; env!(\"B\"); option_env!(\"C\")"), ["A", "B", "C"]);
        assert_eq!(names("kotlin", "System.getenv(\"A\")"), ["A"]);
        assert_eq!(names("php", "env('A', 1); $_ENV['B']; getenv(\"C\")"), ["A", "B", "C"]);
        assert_eq!(names("ruby", "ENV['A']; ENV.fetch('B') { 1 }"), ["A", "B"]);
        assert_eq!(names("csharp", "Environment.GetEnvironmentVariable(\"A\")"), ["A"]);
        assert_eq!(names(DOTENV, "# NO=1\nA=1\nexport B = two\n  C=\n"), ["A", "B", "C"]);
        assert!(names("css", "process.env.A").is_empty());
    }

    #[test]
    fn the_name_at_the_caret_may_not_be_written_yet() {
        let text = "const a = 1;\nfetch(import.meta.env.);";
        let at = text.find(");").unwrap();
        assert_eq!(env_name_at("typescript", text, at), Some(EnvName { name: String::new(), range: at..at }));
        let text = "x\nos.getenv('API_')";
        let found = env_name_at("python", text, text.len() - 2).unwrap();
        assert_eq!((found.name.as_str(), &text[found.range]), ("API_", "API_"));
        assert!(env_name_at("python", text, 3).is_none());
        assert!(is_env_file(".env.local") && is_env_file("prod.env") && !is_env_file("env.ts"));
    }
}
