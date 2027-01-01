//! The body of a template: its segments, and the expressions that fill its variables.

use super::*;

#[derive(Debug, PartialEq)]
pub enum Seg {
    Text(String),
    Var(String),
    End,
    Selection,
}

pub fn parse_body(body: &str) -> Vec<Seg> {
    let chars: Vec<char> = body.chars().collect();
    let (mut out, mut text, mut i) = (Vec::new(), String::new(), 0);
    while i < chars.len() {
        let c = chars[i];
        if c != '$' {
            text.push(c);
            i += 1;
            continue;
        }
        if chars.get(i + 1) == Some(&'$') {
            text.push('$');
            i += 2;
            continue;
        }
        let close = chars[i + 1..].iter().position(|&c| c == '$').map(|p| p + i + 1);
        let name: String = close.map(|c| chars[i + 1..c].iter().collect()).unwrap_or_default();
        let valid = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            text.push(c);
            i += 1;
            continue;
        }
        if !text.is_empty() {
            out.push(Seg::Text(std::mem::take(&mut text)));
        }
        out.push(match name.as_str() {
            "END" => Seg::End,
            "SELECTION" => Seg::Selection,
            _ => Seg::Var(name),
        });
        i = close.unwrap_or(i) + 1;
    }
    if !text.is_empty() {
        out.push(Seg::Text(text));
    }
    out
}

pub fn uses_selection(body: &str) -> bool {
    parse_body(body).contains(&Seg::Selection)
}

#[derive(Debug)]
enum Expr {
    Str(String),
    Ref(String),
    Call(String, Vec<Expr>),
}

pub(super) struct P<'a> {
    s: &'a [char],
    i: usize,
}

impl P<'_> {
    pub(super) fn ws(&mut self) {
        while self.s.get(self.i).is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
    }

    pub(super) fn expr(&mut self) -> Option<Expr> {
        self.ws();
        let c = *self.s.get(self.i)?;
        if c == '"' || c == '\'' {
            let mut v = String::new();
            self.i += 1;
            while self.i < self.s.len() && self.s[self.i] != c {
                if self.s[self.i] == '\\' && self.i + 1 < self.s.len() {
                    self.i += 1;
                }
                v.push(self.s[self.i]);
                self.i += 1;
            }
            if self.s.get(self.i) != Some(&c) {
                return None;
            }
            self.i += 1;
            return Some(Expr::Str(v));
        }
        let start = self.i;
        if !(c.is_ascii_alphabetic() || c == '_') {
            return None;
        }
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_') {
            self.i += 1;
        }
        let name: String = self.s[start..self.i].iter().collect();
        self.ws();
        if self.s.get(self.i) != Some(&'(') {
            return Some(Expr::Ref(name));
        }
        self.i += 1;
        let mut args = Vec::new();
        self.ws();
        if self.s.get(self.i) == Some(&')') {
            self.i += 1;
            return Some(Expr::Call(name, args));
        }
        loop {
            args.push(self.expr()?);
            self.ws();
            match self.s.get(self.i) {
                Some(',') => self.i += 1,
                Some(')') => {
                    self.i += 1;
                    return Some(Expr::Call(name, args));
                }
                _ => return None,
            }
        }
    }
}

fn parse_expression(src: &str) -> Option<Expr> {
    let chars: Vec<char> = src.trim().chars().collect();
    let mut p = P { s: &chars, i: 0 };
    let e = p.expr()?;
    p.ws();
    (p.i == chars.len()).then_some(e)
}

pub(super) fn words(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let prev = i.checked_sub(1).map(|p| chars[p]);
        let next = chars.get(i + 1);
        let split = c.is_ascii_uppercase()
            && prev.is_some_and(|p| {
                p.is_ascii_lowercase()
                    || p.is_ascii_digit()
                    || (p.is_ascii_uppercase() && next.is_some_and(|n| n.is_ascii_lowercase()))
            });
        if split {
            out.push(' ');
        }
        out.push(c);
    }
    out.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

pub fn decapitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_lowercase().chain(c).collect())
}

pub fn camel_case(s: &str) -> String {
    words(s)
        .iter()
        .enumerate()
        .map(|(i, w)| if i > 0 { capitalize(&w.to_lowercase()) } else { w.to_lowercase() })
        .collect()
}

fn pascal_case(s: &str) -> String {
    capitalize(&camel_case(s))
}

fn component_name(s: &str) -> String {
    let pascal =
        s.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && s.chars().all(|c| c.is_ascii_alphanumeric());
    let name = if pascal { s.to_owned() } else { pascal_case(s) };
    if name.starts_with(|c: char| c.is_ascii_digit()) { format!("Component{name}") } else { name }
}

pub fn snake_case(s: &str) -> String {
    words(s).iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join("_")
}

fn kebab_case(s: &str) -> String {
    words(s).iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join("-")
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// `SimpleDateFormat`-style subset of the web's `formatDate`, in local time.
fn format_date(format: &str) -> String {
    format_tm(format, &local_time())
}

pub(crate) fn local_time() -> libc::tm {
    let mut now: libc::time_t = 0;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::time(&mut now);
        #[cfg(unix)]
        libc::localtime_r(&now, &mut tm);
        #[cfg(windows)]
        libc::localtime_s(&mut tm, &now);
    }
    tm
}

pub(crate) fn format_tm(format: &str, tm: &libc::tm) -> String {
    static TOKENS: OnceLock<Regex> = OnceLock::new();
    let re = TOKENS.get_or_init(|| {
        Regex::new(r"yyyy|yy|MMMM|MMM|MM|M|dd|d|HH|H|mm|ss|EEEE|EEE|'[^']*'").expect("a valid pattern")
    });
    let (year, month, day) = (tm.tm_year + 1900, tm.tm_mon as usize, tm.tm_mday);
    re.replace_all(format, |c: &regex::Captures| {
        let t = &c[0];
        match t {
            "yyyy" => year.to_string(),
            "yy" => format!("{:02}", year % 100),
            "MMMM" => MONTHS[month].to_owned(),
            "MMM" => MONTHS[month][..3].to_owned(),
            "MM" => format!("{:02}", month + 1),
            "M" => (month + 1).to_string(),
            "dd" => format!("{day:02}"),
            "d" => day.to_string(),
            "HH" => format!("{:02}", tm.tm_hour),
            "H" => tm.tm_hour.to_string(),
            "mm" => format!("{:02}", tm.tm_min),
            "ss" => format!("{:02}", tm.tm_sec),
            "EEEE" => DAYS[tm.tm_wday as usize].to_owned(),
            "EEE" => DAYS[tm.tm_wday as usize][..3].to_owned(),
            q => q[1..q.len() - 1].to_owned(),
        }
    })
    .into_owned()
}

/// What the editor knows at the caret (the web's `templateFunctions`).
#[derive(Default, Clone)]
pub struct Env {
    pub path: String,
    pub language: String,
    /// The text before the caret (class and function names are scanned back from it).
    pub before: String,
    pub clipboard: String,
    pub user: String,
    /// The postfix expression.
    pub expression: String,
}

fn scan_back(text: &str, re: &Regex) -> String {
    re.captures_iter(text).last().and_then(|c| c.get(1)).map(|m| m.as_str().to_owned()).unwrap_or_default()
}

fn enclosing(env: &Env, class: bool) -> String {
    static CLASS: OnceLock<Regex> = OnceLock::new();
    static FUNC: OnceLock<Regex> = OnceLock::new();
    let re = if class {
        CLASS.get_or_init(|| {
            Regex::new(r"\b(?:class|interface|struct|enum|trait|object|record|impl(?:<[^>\n]*>)?(?:\s+[\w:<>]+\s+for)?)\s+([A-Za-z_$][\w$]*)").expect("a valid pattern")
        })
    } else {
        FUNC.get_or_init(|| {
            Regex::new(r"\b(?:fn|def|func|function|fun)\s+(?:\([^)\n]*\)\s*)?([A-Za-z_$][\w$]*)\s*[(<]")
                .expect("a valid pattern")
        })
    };
    scan_back(&env.before, re)
}

fn comment_tokens(language: &str) -> (Option<&'static str>, Option<(&'static str, &'static str)>) {
    match language {
        "python" | "ruby" | "shellscript" | "bash" | "sh" | "yaml" | "toml" | "makefile" | "dockerfile" | "perl"
        | "r" => (Some("#"), None),
        "sql" | "lua" | "haskell" => (Some("--"), None),
        "html" | "xml" | "markdown" | "mdx" | "vue" => (None, Some(("<!--", "-->"))),
        "css" => (None, Some(("/*", "*/"))),
        _ => (Some("//"), None),
    }
}

/// Java's `String.replaceAll` (IDEA's `regularExpression()`): in the replacement `$n` and `${name}` insert groups and
/// `\` quotes the next character. `None` for an invalid pattern or replacement.
fn replace_all(text: &str, pattern: &str, replacement: &str) -> Option<String> {
    let re = Regex::new(pattern).ok()?;
    let r: Vec<char> = replacement.chars().collect();
    let (mut out, mut last) = (String::new(), 0);
    for c in re.captures_iter(text) {
        let whole = c.get(0)?;
        out.push_str(&text[last..whole.start()]);
        last = whole.end();
        let group = |n: usize| c.get(n).map_or("", |m| m.as_str());
        let mut i = 0;
        while i < r.len() {
            match (r[i], r.get(i + 1)) {
                ('\\', next) => {
                    out.push(*next?);
                    i += 2;
                }
                ('$', Some('{')) => {
                    let end = i + 2 + r[i + 2..].iter().position(|c| *c == '}')?;
                    let name: String = r[i + 2..end].iter().collect();
                    re.capture_names().flatten().find(|n| *n == name)?;
                    out.push_str(c.name(&name).map_or("", |m| m.as_str()));
                    i = end + 1;
                }
                ('$', next) => {
                    let mut n = next?.to_digit(10)? as usize;
                    if n >= c.len() {
                        return None;
                    }
                    i += 2;
                    // Java takes further digits only while they still name an existing group.
                    while let Some(d) =
                        r.get(i).and_then(|d| d.to_digit(10)).filter(|d| n * 10 + (*d as usize) < c.len())
                    {
                        n = n * 10 + d as usize;
                        i += 1;
                    }
                    out.push_str(group(n));
                }
                (other, _) => {
                    out.push(other);
                    i += 1;
                }
            }
        }
    }
    out.push_str(&text[last..]);
    Some(out)
}

/// The words of a name with a space between them, for any script; their case is kept.
fn space_separated(s: &str) -> String {
    static CASES: OnceLock<[Regex; 3]> = OnceLock::new();
    let [camel, acronym, other] = CASES.get_or_init(|| {
        [r"([\p{Ll}\p{Nd}])(\p{Lu})", r"(\p{Lu}+)(\p{Lu}\p{Ll})", r"[^\p{L}\p{Nd}]+"]
            .map(|r| Regex::new(r).expect("a valid pattern"))
    });
    let split = camel.replace_all(s, "$1 $2");
    let split = acronym.replace_all(&split, "$1 $2");
    other.replace_all(&split, " ").trim().to_owned()
}

/// The text as the body of a Java string literal: what IntelliJ does not consider printable becomes `\uXXXX`.
fn escape_string(s: &str) -> String {
    static HIDDEN: OnceLock<Regex> = OnceLock::new();
    let hidden = HIDDEN.get_or_init(|| {
        Regex::new(r"^[\p{Cn}\p{Cc}\p{Cf}\p{Co}\p{Zl}\p{Zp}\x{FE00}-\x{FE0F}\x{10000}-\x{10FFFF}]$")
            .expect("a valid pattern")
    });
    let mut out = String::new();
    for c in s.chars() {
        let short = match c {
            '\u{8}' => Some('b'),
            '\t' => Some('t'),
            '\n' => Some('n'),
            '\u{c}' => Some('f'),
            '\r' => Some('r'),
            '\\' | '"' => Some(c),
            _ => None,
        };
        match short {
            Some(c) => out.extend(['\\', c]),
            None if hidden.is_match(c.encode_utf8(&mut [0; 4])) => {
                c.encode_utf16(&mut [0; 2]).iter().for_each(|u| out.push_str(&format!("\\u{u:04X}")))
            }
            None => out.push(c),
        }
    }
    out
}

pub(super) fn call(f: &str, a: &[String], env: &Env) -> String {
    let s = |i: usize| a.get(i).map(String::as_str).unwrap_or("");
    let file = env.path.rsplit('/').next().unwrap_or("");
    match f {
        "capitalize" => capitalize(s(0)),
        "decapitalize" => decapitalize(s(0)),
        "camelCase" => camel_case(s(0)),
        "pascalCase" => pascal_case(s(0)),
        "componentName" => component_name(s(0)),
        "snakeCase" => snake_case(s(0)),
        "lowercaseAndDash" | "kebabCase" => kebab_case(s(0)),
        "capitalizeAndUnderscore" => snake_case(s(0)).to_uppercase(),
        "upperCase" => s(0).to_uppercase(),
        "lowerCase" => s(0).to_lowercase(),
        "concat" => a.concat(),
        "substringBefore" => match s(1) {
            d if !d.is_empty() && s(0).contains(d) => s(0)[..s(0).find(d).unwrap_or(0)].to_owned(),
            _ => s(0).to_owned(),
        },
        "date" => format_date(if s(0).is_empty() { "yyyy-MM-dd" } else { s(0) }),
        "time" => format_date(if s(0).is_empty() { "HH:mm" } else { s(0) }),
        "enum" => s(0).to_owned(),
        "regularExpression" => match a {
            [text, pattern, replacement] => replace_all(text, pattern, replacement).unwrap_or_default(),
            _ => String::new(),
        },
        "underscoresToCamelCase" => s(0)
            .split('_')
            .enumerate()
            .map(|(i, w)| match i {
                0 => w.to_lowercase(),
                // IDEA drops a part that does not start with a letter or digit.
                _ if w.starts_with(|c: char| c.is_alphabetic() || c.is_ascii_digit()) => capitalize(&w.to_lowercase()),
                _ => String::new(),
            })
            .collect(),
        "spaceSeparated" => space_separated(s(0)),
        "spacesToUnderscores" => s(0).replace(' ', "_"),
        "underscoresToSpaces" => s(0).replace('_', " "),
        "firstWord" => s(0).split(' ').next().unwrap_or("").to_owned(),
        "escapeString" => escape_string(s(0)),
        "className" => enclosing(env, true),
        "methodName" | "functionName" => enclosing(env, false),
        "fileName" => file.to_owned(),
        "fileNameWithoutExtension" => {
            file.rsplit_once('.').filter(|(n, _)| !n.is_empty()).map_or(file, |(n, _)| n).to_owned()
        }
        "filePath" => env.path.clone(),
        "user" => env.user.clone(),
        "clipboard" => env.clipboard.clone(),
        "suggestVariableName" => suggest_variable_name(&env.expression, &env.language, ""),
        "unusedVariable" => crate::lang::php::phppostfix::unused_variable(&env.before, &env.expression, a),
        "expressionText" => env.expression.clone(),
        "commentStart" => {
            let (line, block) = comment_tokens(&env.language);
            line.map(|l| format!("{l} ")).or(block.map(|b| format!("{} ", b.0))).unwrap_or_else(|| "// ".into())
        }
        "commentEnd" => match comment_tokens(&env.language) {
            (None, Some((_, close))) => format!(" {close}"),
            _ => String::new(),
        },
        "lineCommentStart" => comment_tokens(&env.language).0.unwrap_or("//").to_owned(),
        // complete(), completeSmart(), db* and showParameterInfo need an editor round trip: a plain tab stop.
        _ => String::new(),
    }
}

pub(super) fn eval(src: &str, env: &Env, values: &HashMap<String, String>) -> String {
    fn ev(e: &Expr, env: &Env, values: &HashMap<String, String>) -> String {
        match e {
            Expr::Str(v) => v.clone(),
            Expr::Ref(n) => values.get(n).cloned().unwrap_or_default(),
            Expr::Call(f, args) => call(f, &args.iter().map(|a| ev(a, env, values)).collect::<Vec<_>>(), env),
        }
    }
    parse_expression(src).map(|e| ev(&e, env, values)).unwrap_or_default()
}
