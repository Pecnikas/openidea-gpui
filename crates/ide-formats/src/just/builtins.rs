//! What every justfile can name: functions, constants, settings and attributes of just 1.60.

/// A function, the fewest and most arguments it takes (`None` for any number), its parameters and what it returns.
pub struct Function {
    pub name: &'static str,
    pub min: usize,
    pub max: Option<usize>,
    pub parameters: &'static str,
    pub about: &'static str,
}

const fn function(
    name: &'static str,
    min: usize,
    max: Option<usize>,
    parameters: &'static str,
    about: &'static str,
) -> Function {
    Function { name, min, max, parameters, about }
}

pub const FUNCTIONS: &[Function] = &[
    function("absolute_path", 1, Some(1), "path", "Absolute path to `path` in the working directory."),
    function("append", 2, Some(2), "suffix, s", "Append `suffix` to each whitespace-separated string in `s`."),
    function("arch", 0, Some(0), "", "Instruction set architecture, such as `x86_64` or `aarch64`."),
    function("blake3", 1, Some(1), "string", "BLAKE3 hash of `string` as hexadecimal."),
    function("blake3_file", 1, Some(1), "path", "BLAKE3 hash of the file at `path` as hexadecimal."),
    function("bool", 1, Some(1), "value", "`value` as a boolean. Requires `set lists`."),
    function("cache_directory", 0, Some(0), "", "The user-specific cache directory."),
    function("canonicalize", 1, Some(1), "path", "`path` with symbolic links, `.` and `..` resolved."),
    function("capitalize", 1, Some(1), "s", "`s` with its first character in upper case and the rest in lower case."),
    function("choose", 2, Some(2), "n, alphabet", "A string of `n` randomly selected characters of `alphabet`."),
    function("clean", 1, Some(1), "path", "`path` without extra separators, `.` and `..`."),
    function("config_directory", 0, Some(0), "", "The user-specific configuration directory."),
    function("config_local_directory", 0, Some(0), "", "The local user-specific configuration directory."),
    function("data_directory", 0, Some(0), "", "The user-specific data directory."),
    function("data_local_directory", 0, Some(0), "", "The local user-specific data directory."),
    function("datetime", 1, Some(1), "format", "Local time in a strftime-style `format`."),
    function("datetime_utc", 1, Some(1), "format", "UTC time in a strftime-style `format`."),
    function("encode_uri_component", 1, Some(1), "s", "`s` percent-encoded for a URI component."),
    function("env", 1, Some(2), "key, default?", "The environment variable `key`, or `default` when it is not set."),
    function("env_var", 1, Some(1), "key", "The environment variable `key`. Use `env(key)` instead."),
    function(
        "env_var_or_default",
        2,
        Some(2),
        "key, default",
        "The environment variable `key`, or `default`. Use `env(key, default)` instead.",
    ),
    function("error", 1, Some(1), "message", "Abort execution and report `message`."),
    function("executable_directory", 0, Some(0), "", "The user-specific executable directory."),
    function("extension", 1, Some(1), "path", "Extension of `path`: `extension('/foo/bar.txt')` is `txt`."),
    function("file_name", 1, Some(1), "path", "File name of `path` without its folders."),
    function("file_stem", 1, Some(1), "path", "File name of `path` without its extension."),
    function("home_directory", 0, Some(0), "", "The user's home directory."),
    function("invocation_directory", 0, Some(0), "", "The directory `just` was invoked in."),
    function(
        "invocation_directory_native",
        0,
        Some(0),
        "",
        "The directory `just` was invoked in, not converted for Cygwin.",
    ),
    function("is_dependency", 0, Some(0), "", "`true` when the recipe runs as a dependency of another."),
    function("join", 2, None, "a, b…", "Join paths with `/`, or `\\` on Windows. Prefer the `/` operator."),
    function(
        "join_list",
        1,
        Some(2),
        "list, separator?",
        "The elements of `list` as one string. Requires `set lists`.",
    ),
    function("just_executable", 0, Some(0), "", "Absolute path to the `just` executable."),
    function("just_pid", 0, Some(0), "", "Process ID of the `just` executable."),
    function("just_version", 0, Some(0), "", "Version of `just`."),
    function("justfile", 0, Some(0), "", "Path to the current justfile."),
    function("justfile_directory", 0, Some(0), "", "Path to the parent directory of the current justfile."),
    function("kebabcase", 1, Some(1), "s", "`s` in `kebab-case`."),
    function("len", 1, Some(1), "value", "The number of elements of `value`."),
    function("lowercamelcase", 1, Some(1), "s", "`s` in `lowerCamelCase`."),
    function("lowercase", 1, Some(1), "s", "`s` in lower case."),
    function("module_directory", 0, Some(0), "", "Path to the directory of the current module's file."),
    function("module_file", 0, Some(0), "", "Path to the current module's file."),
    function("module_path", 0, Some(0), "", "Path of the current module, such as `foo::bar`."),
    function("num_cpus", 0, Some(0), "", "The number of logical CPUs."),
    function("num_jobs", 0, Some(0), "", "The number of jobs just runs at once. Requires `set lists`."),
    function("os", 0, Some(0), "", "Operating system: `linux`, `macos`, `windows`, `freebsd`…"),
    function("os_family", 0, Some(0), "", "Operating system family: `unix` or `windows`."),
    function("parent_directory", 1, Some(1), "path", "Parent directory of `path`."),
    function("path_exists", 1, Some(1), "path", "`true` when `path` exists, else `false`."),
    function("prepend", 2, Some(2), "prefix, s", "Prepend `prefix` to each whitespace-separated string in `s`."),
    function("quote", 1, Some(1), "s", "`s` in single quotes, as one argument of a shell command."),
    function("read", 1, Some(1), "path", "The content of the file at `path`."),
    function("recipe_name", 0, Some(0), "", "Name of the current recipe."),
    function("replace", 3, Some(3), "s, from, to", "`s` with every `from` replaced by `to`."),
    function("replace_regex", 3, Some(3), "s, regex, replacement", "`s` with every match of `regex` replaced."),
    function("require", 1, Some(1), "name", "Path of the executable `name` in `PATH`, or an error."),
    function("runtime_directory", 0, Some(0), "", "The user-specific runtime directory."),
    function(
        "semver_matches",
        2,
        Some(2),
        "version, requirement",
        "Whether the semantic `version` satisfies `requirement`.",
    ),
    function("sha256", 1, Some(1), "string", "SHA-256 hash of `string` as hexadecimal."),
    function("sha256_file", 1, Some(1), "path", "SHA-256 hash of the file at `path` as hexadecimal."),
    function("shell", 1, None, "command, args…", "The output of the shell `command` run with `args`."),
    function("shoutykebabcase", 1, Some(1), "s", "`s` in `SHOUTY-KEBAB-CASE`."),
    function("shoutysnakecase", 1, Some(1), "s", "`s` in `SHOUTY_SNAKE_CASE`."),
    function("show", 1, Some(1), "value", "`value` as an expression. Requires `set lists`."),
    function("snakecase", 1, Some(1), "s", "`s` in `snake_case`."),
    function("source_directory", 0, Some(0), "", "Path to the directory of the current source file."),
    function("source_file", 0, Some(0), "", "Path to the current source file."),
    function("split", 1, Some(2), "s, separator?", "`s` split into a list. Requires `set lists`."),
    function(
        "style",
        1,
        Some(2),
        "name, text?",
        "Terminal escape sequence of a style just uses: `command`, `error`, `warning`.",
    ),
    function("titlecase", 1, Some(1), "s", "`s` in `Title Case`."),
    function("trim", 1, Some(1), "s", "`s` without leading and trailing whitespace."),
    function("trim_end", 1, Some(1), "s", "`s` without trailing whitespace."),
    function("trim_end_match", 2, Some(2), "s, substring", "`s` without one trailing `substring`."),
    function("trim_end_matches", 2, Some(2), "s, substring", "`s` without any trailing `substring`."),
    function("trim_start", 1, Some(1), "s", "`s` without leading whitespace."),
    function("trim_start_match", 2, Some(2), "s, substring", "`s` without one leading `substring`."),
    function("trim_start_matches", 2, Some(2), "s, substring", "`s` without any leading `substring`."),
    function("uppercamelcase", 1, Some(1), "s", "`s` in `UpperCamelCase`."),
    function("uppercase", 1, Some(1), "s", "`s` in upper case."),
    function("uuid", 0, Some(0), "", "A random UUID."),
    function("which", 1, Some(1), "name", "Path of the executable `name` in `PATH`, or nothing. Requires `set lists`."),
    function("without_extension", 1, Some(1), "path", "`path` without its extension."),
];

/// The functions only a justfile with `set lists` can call.
pub const LIST_FUNCTIONS: &[&str] = &["bool", "join_list", "num_jobs", "show", "split", "which"];

/// A function by its name or an abbreviation: `home_dir`, `invocation_dir_native`.
pub fn builtin(name: &str) -> Option<&'static Function> {
    let full = if let Some(prefix) = name.strip_suffix("_dir") {
        format!("{prefix}_directory")
    } else if let Some(prefix) = name.strip_suffix("_dir_native") {
        format!("{prefix}_directory_native")
    } else {
        name.to_owned()
    };
    FUNCTIONS.iter().find(|f| f.name == full)
}

pub const CONSTANTS: &[(&str, &str)] = &[
    ("HEX", "`0123456789abcdef`"),
    ("HEXLOWER", "`0123456789abcdef`"),
    ("HEXUPPER", "`0123456789ABCDEF`"),
    ("PATH_SEP", "`/`, or `\\` on Windows"),
    ("PATH_VAR_SEP", "`:`, or `;` on Windows"),
    ("CLEAR", "Clears the terminal"),
    ("NORMAL", "Resets the terminal style"),
    ("BOLD", "Bold text"),
    ("ITALIC", "Italic text"),
    ("UNDERLINE", "Underlined text"),
    ("INVERT", "Inverted colours"),
    ("HIDE", "Hidden text"),
    ("STRIKETHROUGH", "Struck-through text"),
    ("BLACK", "Black text"),
    ("RED", "Red text"),
    ("GREEN", "Green text"),
    ("YELLOW", "Yellow text"),
    ("BLUE", "Blue text"),
    ("MAGENTA", "Magenta text"),
    ("CYAN", "Cyan text"),
    ("WHITE", "White text"),
    ("BG_BLACK", "Black background"),
    ("BG_RED", "Red background"),
    ("BG_GREEN", "Green background"),
    ("BG_YELLOW", "Yellow background"),
    ("BG_BLUE", "Blue background"),
    ("BG_MAGENTA", "Magenta background"),
    ("BG_CYAN", "Cyan background"),
    ("BG_WHITE", "White background"),
];

/// What a setting takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takes {
    /// `true`, `false`, or nothing for `true`.
    Bool,
    Expression,
    /// A string without interpolation.
    Literal,
    /// `['sh', '-cu']`.
    Command,
}

pub struct Setting {
    pub name: &'static str,
    pub takes: Takes,
    pub about: &'static str,
}

const fn setting(name: &'static str, takes: Takes, about: &'static str) -> Setting {
    Setting { name, takes, about }
}

pub const SETTINGS: &[Setting] = &[
    setting("allow-duplicate-recipes", Takes::Bool, "Allow recipes with the same name: the last one wins."),
    setting("allow-duplicate-variables", Takes::Bool, "Allow variables with the same name: the last one wins."),
    setting("default-list", Takes::Bool, "List the recipes when `just` runs without arguments."),
    setting("default-script", Takes::Bool, "Run recipes as scripts by default."),
    setting("dotenv-command", Takes::Expression, "Load the environment from the output of a command."),
    setting("dotenv-filename", Takes::Expression, "Load an environment file with another name than `.env`."),
    setting("dotenv-load", Takes::Bool, "Load the `.env` file, if there is one."),
    setting("dotenv-override", Takes::Bool, "Values of the `.env` file replace environment variables."),
    setting("dotenv-path", Takes::Expression, "Load an environment file from a path."),
    setting("dotenv-required", Takes::Bool, "Fail when there is no `.env` file."),
    setting("dry-run", Takes::Literal, "What a dry run evaluates."),
    setting("export", Takes::Bool, "Export all variables as environment variables."),
    setting("fallback", Takes::Bool, "Look for a recipe in the folders above when it isn't here."),
    setting("guards", Takes::Bool, "A `?` before a recipe line stops the recipe quietly when the line fails."),
    setting("ignore-comments", Takes::Bool, "Don't pass recipe lines that begin with `#` to the shell."),
    setting("indentation", Takes::Literal, "The indentation `just --fmt` writes."),
    setting("lazy", Takes::Bool, "Don't evaluate variables that are not used."),
    setting("lists", Takes::Bool, "Values are lists of strings. Unstable."),
    setting("minimum-version", Takes::Literal, "The oldest version of just that can run this justfile."),
    setting("no-cd", Takes::Bool, "Don't change to the folder of the justfile before running recipes."),
    setting("no-exit-message", Takes::Bool, "Don't print a message when a recipe fails."),
    setting("positional-arguments", Takes::Bool, "Pass recipe arguments to its commands as `$1`, `$2`…"),
    setting("quiet", Takes::Bool, "Don't echo recipe lines before running them."),
    setting("script-interpreter", Takes::Command, "The command that runs recipes with an empty `[script]`."),
    setting("shell", Takes::Command, "The command that runs recipe lines and evaluates backticks."),
    setting("tempdir", Takes::Expression, "Create temporary directories here."),
    setting("unstable", Takes::Bool, "Enable unstable features."),
    setting("windows-powershell", Takes::Bool, "Use PowerShell on Windows. Use `windows-shell` instead."),
    setting("windows-shell", Takes::Command, "The command that runs recipe lines on Windows."),
    setting("working-directory", Takes::Expression, "The folder recipes run in."),
];

/// Pairs of settings that can't be used together.
pub const CONFLICTS: &[(&str, &str)] = &[
    ("dotenv-command", "dotenv-filename"),
    ("dotenv-command", "dotenv-load"),
    ("dotenv-command", "dotenv-path"),
    ("dotenv-command", "dotenv-required"),
    ("no-cd", "working-directory"),
];

pub struct Attribute {
    pub name: &'static str,
    pub min: usize,
    pub max: Option<usize>,
    /// The keys it takes: `[arg('x', long='xx')]`.
    pub keys: &'static [&'static str],
    /// Whether its arguments are any expressions, not only string literals.
    pub expressions: bool,
    pub about: &'static str,
}

const fn attribute(name: &'static str, min: usize, max: Option<usize>, about: &'static str) -> Attribute {
    Attribute { name, min, max, keys: &[], expressions: false, about }
}

const fn expressions(name: &'static str, min: usize, max: usize, about: &'static str) -> Attribute {
    Attribute { name, min, max: Some(max), keys: &[], expressions: true, about }
}

const fn keyed(name: &'static str, count: usize, keys: &'static [&'static str], about: &'static str) -> Attribute {
    Attribute { name, min: count, max: Some(count), keys, expressions: false, about }
}

pub const ATTRIBUTES: &[Attribute] = &[
    attribute("android", 0, Some(0), "Enable on Android."),
    keyed(
        "arg",
        1,
        &["flag", "help", "long", "max", "min", "multiple", "pattern", "short", "value"],
        "Describe a parameter: its option names, help, and the values it accepts.",
    ),
    keyed("cache", 0, &["environment", "extra", "inputs", "outputs"], "Run only when the inputs changed. Unstable."),
    expressions("confirm", 0, 1, "Ask before running the recipe."),
    attribute("continue", 0, None, "Keep running after these signals."),
    attribute("default", 0, Some(0), "Run this recipe when `just` is called without one."),
    expressions("doc", 0, 1, "The documentation comment of the recipe or module."),
    keyed("dotenv", 0, &["path"], "Load an environment file for this recipe."),
    attribute("dragonfly", 0, Some(0), "Enable on DragonFly BSD."),
    expressions("env", 2, 2, "Set an environment variable for the recipe."),
    attribute("exit-message", 0, Some(0), "Print a message when the recipe fails."),
    attribute("extension", 1, Some(1), "The file extension of the recipe's script."),
    attribute("freebsd", 0, Some(0), "Enable on FreeBSD."),
    attribute("group", 1, Some(1), "Put the recipe or module in a group of `just --list`."),
    attribute("linux", 0, Some(0), "Enable on Linux."),
    attribute("macos", 0, Some(0), "Enable on macOS."),
    attribute("metadata", 1, None, "Attach strings to the recipe."),
    attribute("netbsd", 0, Some(0), "Enable on NetBSD."),
    attribute("no-cd", 0, Some(0), "Don't change to the folder of the justfile before running the recipe."),
    attribute("no-exit-message", 0, Some(0), "Don't print a message when the recipe fails."),
    attribute("no-quiet", 0, Some(0), "Echo the recipe's lines even with `set quiet`."),
    attribute("openbsd", 0, Some(0), "Enable on OpenBSD."),
    attribute("parallel", 0, Some(0), "Run the dependencies in parallel."),
    attribute("positional-arguments", 0, Some(0), "Pass the arguments as `$1`, `$2`…"),
    attribute("private", 0, Some(0), "Leave it out of `just --list`."),
    attribute("script", 0, None, "Run the recipe as a script, with the given command."),
    attribute("shell", 0, Some(0), "Run the recipe line by line even with `set default-script`."),
    expressions("timestamp", 0, 1, "Print the time before each line."),
    attribute("unix", 0, Some(0), "Enable on Unix, macOS included."),
    attribute("windows", 0, Some(0), "Enable on Windows."),
    expressions("working-directory", 1, 1, "The folder the recipe runs in."),
];

/// The systems an attribute enables an item on, one bit each; 0 for the other attributes.
pub fn system(attribute: &str) -> u8 {
    match attribute {
        "android" => 1,
        "dragonfly" => 1 << 1,
        "freebsd" => 1 << 2,
        "linux" => 1 << 3,
        "macos" => 1 << 4,
        "netbsd" => 1 << 5,
        "openbsd" => 1 << 6,
        "windows" => 1 << 7,
        "unix" => !(1 << 7),
        _ => 0,
    }
}
