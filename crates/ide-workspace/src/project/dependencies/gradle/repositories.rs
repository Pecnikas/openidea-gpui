//! The repositories of a `repositories { … }` block and what Gradle asks each of them for: `content { includeGroup(…) }`,
//! `mavenContent { … }` and `exclusiveContent { … }`. A filter that is not written out plainly is not guessed: nothing is
//! asked of its repository, which may be no business of it.
use super::{PLUGIN_PORTAL, blocks_in, strings, words};
use std::ops::Range;

type Code<'a> = &'a [(usize, char)];

/// The words that declare a repository, and where it is when that is fixed.
const DECLARATIONS: [(&str, Option<&str>); 8] = [
    ("gradlePluginPortal", Some(PLUGIN_PORTAL)),
    ("mavenCentral", Some(ide_core::addresses::MAVEN_CENTRAL)),
    ("google", Some("https://dl.google.com/dl/android/maven2")),
    ("maven", None),
    ("mavenLocal", None),
    ("ivy", None),
    ("flatDir", None),
    ("jcenter", None),
];

/// A Maven repository and the modules it is for.
#[derive(Clone, Debug)]
pub struct Repository {
    pub address: String,
    content: Content,
}

impl Repository {
    pub(super) fn unfiltered(address: &str) -> Self {
        Self { address: address.to_owned(), content: Content::default() }
    }

    /// Whether Gradle looks for `group:artifact` here. Not when that cannot be told.
    pub fn takes(&self, group: &str, artifact: &str) -> bool {
        let any = |rules: &[Rule]| {
            let found: Vec<Option<bool>> = rules.iter().map(|r| r.covers(group, artifact)).collect();
            if found.contains(&Some(true)) { Some(true) } else { (!found.contains(&None)).then_some(false) }
        };
        let Content { include, exclude, unknown } = &self.content;
        !unknown && any(exclude) == Some(false) && (include.is_empty() || any(include) == Some(true))
    }
}

#[derive(Clone, Debug, Default)]
struct Content {
    /// Everything when empty.
    include: Vec<Rule>,
    exclude: Vec<Rule>,
    /// It has a restriction that was not understood.
    unknown: bool,
}

/// The modules `includeGroup("…")` and the like name.
#[derive(Clone, Debug)]
struct Rule {
    group: Name,
    artifact: Option<Name>,
    /// Only some versions of them.
    versions: bool,
}

impl Rule {
    /// `None` when that depends on more than the module.
    fn covers(&self, group: &str, artifact: &str) -> Option<bool> {
        let covers = self.group.is(group) && self.artifact.as_ref().is_none_or(|a| a.is(artifact));
        if covers && self.versions { None } else { Some(covers) }
    }
}

#[derive(Clone, Debug)]
enum Name {
    Exact(String),
    /// A group and those below it.
    Within(String),
    Pattern(regex::Regex),
}

impl Name {
    /// A pattern has to match the whole name. None for one of Java's that is not known here.
    fn pattern(text: &str) -> Option<Self> {
        regex::Regex::new(&format!("^(?:{text})$")).ok().map(Name::Pattern)
    }

    fn is(&self, name: &str) -> bool {
        match self {
            Name::Exact(own) => own == name,
            Name::Within(own) => name.strip_prefix(own.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('.')),
            Name::Pattern(pattern) => pattern.is_match(name),
        }
    }
}

enum Token<'a> {
    Word(&'a str),
    /// A string as it is meant; `None` when a part of it is computed.
    Text(Option<String>),
    Sign(char),
}

/// What `range` is made of, without spaces and comments. Lines end with the sign `;`.
fn tokens<'a>(text: &'a str, code: Code, range: Range<usize>) -> Vec<Token<'a>> {
    let mut literals = strings(&text[range.clone()], false).into_iter().peekable();
    let mut out: Vec<Token> = Vec::new();
    let mut skip = range.start;
    for &(at, c) in code.iter().filter(|(at, _)| range.contains(at)) {
        if at < skip {
            continue;
        }
        if c == '"' || c == '\'' {
            let Some((from, to)) = literals.find(|(from, _)| range.start + from == at + 1) else { continue };
            let (from, to) = (range.start + from, range.start + to);
            // `"""…"""` reads as an empty string, the text and an empty string.
            let raw = text[..at].ends_with(&c.to_string().repeat(2));
            out.push(Token::Text(literal(&text[from..to], raw)));
            skip = to + 1;
        } else if c.is_alphanumeric() || c == '_' {
            let len = text[at..range.end].find(|c: char| !(c.is_alphanumeric() || c == '_'));
            skip = len.map_or(range.end, |len| at + len);
            out.push(Token::Word(&text[at..skip]));
        } else if c == '\n' {
            out.push(Token::Sign(';'));
        } else if !c.is_whitespace() {
            out.push(Token::Sign(c));
        }
    }
    // Raw strings as one.
    let mut joined: Vec<Token> = Vec::new();
    for token in out {
        joined.push(token);
        if let [.., Token::Text(Some(a)), Token::Text(middle), Token::Text(Some(b))] = &mut joined[..]
            && a.is_empty()
            && b.is_empty()
        {
            let middle = Token::Text(middle.take());
            joined.truncate(joined.len() - 3);
            joined.push(middle);
        }
    }
    joined
}

/// What a string literal says: `None` with a template or an escape that a name has no use for.
fn literal(text: &str, raw: bool) -> Option<String> {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '$' if chars.peek().is_some_and(|c| c.is_alphabetic() || matches!(c, '_' | '{' | '`')) => return None,
            '\\' if !raw => out.push(chars.next().filter(|c| matches!(c, '\\' | '.' | '"' | '\'' | '$' | '-'))?),
            c => out.push(c),
        }
    }
    Some(out)
}

impl Content {
    /// Adds the restrictions in the block `range`, which holds nothing but calls with plain names.
    fn read(&mut self, text: &str, code: Code, range: Range<usize>) {
        let tokens = tokens(text, code, range);
        for statement in statements(&tokens) {
            if self.add(statement).is_none() {
                self.unknown = true;
            }
        }
    }

    /// `includeGroup("a")`, in Groovy also `includeGroup "a"`.
    fn add(&mut self, statement: &[Token]) -> Option<()> {
        let [Token::Word(name), arguments @ ..] = statement else { return None };
        let arguments = match arguments {
            [Token::Sign('('), inner @ .., Token::Sign(')')] => inner,
            [Token::Text(_), ..] => arguments,
            _ => return None,
        };
        let mut given = Vec::new();
        for (at, token) in arguments.iter().filter(|t| !matches!(t, Token::Sign(';'))).enumerate() {
            match token {
                Token::Text(Some(name)) if at % 2 == 0 => given.push(name.as_str()),
                Token::Sign(',') if at % 2 == 1 => {}
                _ => return None,
            }
        }
        // The versions looked for are releases.
        if *name == "releasesOnly" && given.is_empty() {
            return Some(());
        }
        let (rules, rest) = match name.strip_prefix("include") {
            Some(rest) => (&mut self.include, rest),
            None => (&mut self.exclude, name.strip_prefix("exclude")?),
        };
        let exact = |name: &str| Some(Name::Exact(name.to_owned()));
        let (kind, name): (_, fn(&str) -> Option<Name>) = match rest.strip_suffix("ByRegex") {
            Some(kind) => (kind, Name::pattern),
            None => (rest, exact),
        };
        let rule = match (kind, &given[..]) {
            ("Group", [group]) => Rule { group: name(group)?, artifact: None, versions: false },
            ("GroupAndSubgroups", [group]) if kind == rest => {
                Rule { group: Name::Within((*group).to_owned()), artifact: None, versions: false }
            }
            ("Module", [group, module]) => Rule { group: name(group)?, artifact: Some(name(module)?), versions: false },
            ("Version", [group, module, _]) => {
                Rule { group: name(group)?, artifact: Some(name(module)?), versions: true }
            }
            _ => return None,
        };
        rules.push(rule);
        Some(())
    }
}

/// The parts between the `;` outside of brackets, without the empty ones.
fn statements<'t, 'a>(tokens: &'t [Token<'a>]) -> Vec<&'t [Token<'a>]> {
    let mut depth = 0;
    let parts = tokens.split(move |token| {
        match token {
            Token::Sign('(' | '{' | '[') => depth += 1,
            Token::Sign(')' | '}' | ']') => depth -= 1,
            _ => {}
        }
        depth == 0 && matches!(token, Token::Sign(';'))
    });
    parts.filter(|part| !part.is_empty()).collect()
}

/// A repository where it is declared: the word, and all that belongs to it.
struct Declaration {
    range: Range<usize>,
    address: Option<&'static str>,
    content: Content,
}

/// Where what follows the name of a call ends: `(…)`, `{ … }` and calls on the result, `.content { … }`.
fn end_of_call(code: Code, name_end: usize) -> usize {
    let mut end = name_end;
    let mut at = code.partition_point(|(i, _)| *i < name_end);
    while let Some(next) = code[at..].iter().position(|(_, c)| !c.is_whitespace()).map(|i| at + i) {
        match code[next].1 {
            '(' | '{' => {
                let mut depth = 0;
                let close = code[next..].iter().position(|(_, c)| {
                    match c {
                        '(' | '{' | '[' => depth += 1,
                        ')' | '}' | ']' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                });
                let Some(close) = close else { return code.last().map_or(end, |(i, c)| i + c.len_utf8()) };
                at = next + close + 1;
            }
            '.' | '?' => {
                let word = code[next + 1..].iter().position(|(_, c)| !(c.is_alphanumeric() || matches!(c, '_' | '.')));
                at = word.map_or(code.len(), |len| next + 1 + len);
            }
            _ => break,
        }
        end = code[at - 1].0 + code[at - 1].1.len_utf8();
    }
    end
}

/// The Maven repositories in the block `range`, as far as their addresses are written out.
pub(super) fn repositories(text: &str, code: Code, range: Range<usize>) -> Vec<Repository> {
    let mut declared: Vec<Declaration> = Vec::new();
    for (name, address) in DECLARATIONS {
        declared.extend(words(text, code, range.clone(), name).map(|at| {
            let range = at..end_of_call(code, at + name.len());
            Declaration { range, address, content: Content::default() }
        }));
    }
    // The innermost one that holds a place.
    let holder = |declared: &[Declaration], at: usize| {
        let holding = declared.iter().enumerate().filter(|(_, d)| d.range.contains(&at));
        holding.min_by_key(|(_, d)| d.range.len()).map(|(i, _)| i)
    };

    // What is said of a repository that is not one of those declared here may be about any of them.
    let mut unknown = false;
    for name in ["content", "mavenContent"] {
        let blocks: Vec<(usize, Range<usize>)> = blocks_in(text, code, range.clone(), name).collect();
        for at in words(text, code, range.clone(), name) {
            let block = blocks.iter().find(|(of, _)| *of == at).map(|(_, block)| block.clone());
            match (holder(&declared, at), block) {
                (Some(of), Some(block)) => declared[of].content.read(text, code, block),
                (Some(of), None) => declared[of].content.unknown = true,
                (None, _) => unknown = true,
            }
        }
    }

    // What a repository has exclusively is not looked for in the others.
    let exclusive: Vec<(usize, Range<usize>)> = blocks_in(text, code, range.clone(), "exclusiveContent").collect();
    unknown |= words(text, code, range.clone(), "exclusiveContent").count() != exclusive.len();
    for (_, block) in exclusive {
        let filters: Vec<(usize, Range<usize>)> = blocks_in(text, code, block.clone(), "filter").collect();
        let mut filter = Content::default();
        filters.iter().for_each(|(_, filter_block)| filter.read(text, code, filter_block.clone()));
        let inside = |d: &Declaration| block.contains(&d.range.start);
        // A repository that is declared elsewhere and only named here.
        let named = code.iter().filter(|(at, c)| block.contains(at) && c.is_alphabetic()).any(|(at, _)| {
            let covered = declared.iter().any(|d| inside(d) && d.range.contains(at))
                || filters.iter().any(|(of, filter)| (*of..filter.end).contains(at));
            let known = ["forRepository", "forRepositories"];
            !covered
                && !known.iter().any(|w| words(text, code, block.clone(), w).any(|i| (i..i + w.len()).contains(at)))
        });
        if named || filter.unknown || filter.include.is_empty() || !filter.exclude.is_empty() {
            unknown = true;
            break;
        }
        for declaration in &mut declared {
            let own = &mut declaration.content;
            let rules = if block.contains(&declaration.range.start) { &mut own.include } else { &mut own.exclude };
            rules.extend(filter.include.iter().cloned());
        }
    }
    if unknown {
        return Vec::new();
    }

    let mut found: Vec<(usize, Repository)> = Vec::new();
    for Declaration { range, address, content } in &declared {
        let repository = |address: &str| Repository { address: address.to_owned(), content: content.clone() };
        found.extend(address.map(|address| (range.start, repository(address))));
    }
    for (from, to) in strings(text, false) {
        let address = &text[from..to];
        if range.contains(&from) && address.starts_with("https://") && !address.contains('$') {
            let before = text[..from - 1].trim_end_matches([' ', '(', '=', '\t']);
            if ["maven", "url", "uri", "setUrl"].iter().any(|w| before.ends_with(w)) {
                let content = holder(&declared, from).map(|i| declared[i].content.clone()).unwrap_or_default();
                found.push((from, Repository { address: address.trim_end_matches('/').to_owned(), content }));
            }
        }
    }
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, repository)| repository).collect()
}

#[cfg(test)]
mod tests {
    use super::super::plugin_repositories;

    const PRIVATE: &str = "https://repo.example.com/m2";
    const PORTAL: &str = super::PLUGIN_PORTAL;
    const GOOGLE: &str = "https://dl.google.com/dl/android/maven2";

    /// The repositories asked for the plugin `id` with these in `pluginManagement`.
    fn asked(repositories: &str, id: &str) -> Vec<String> {
        let settings = format!("pluginManagement {{ repositories {{\n{repositories}\n}} }}");
        let all = plugin_repositories(&settings);
        all.into_iter().filter(|r| r.takes(id, &format!("{id}.gradle.plugin"))).map(|r| r.address).collect()
    }

    const ANDROID: &str = "com.android.application";
    const OWN: &str = "com.example.conventions";

    #[test]
    fn a_repository_is_asked_for_the_groups_it_is_for() {
        let google = |content: &str| format!("google {{ {content} }}\nmaven(\"{PRIVATE}\")");
        for (content, android, own) in [
            (r#"content { includeGroupByRegex("com\\.android.*") }"#, true, false),
            (r#"content { includeGroupByRegex("""com\.android.*""") }"#, true, false),
            (
                r#"content { includeGroupByRegex "com\\.android.*"; includeGroup 'com.example.conventions' }"#,
                true,
                true,
            ),
            (
                r#"mavenContent { releasesOnly()
                includeGroupAndSubgroups("com.android") }"#,
                true,
                false,
            ),
            (r#"content { includeGroup("com.android") }"#, false, false),
            // A pattern is for the whole group.
            (r#"content { includeGroupByRegex("android") }"#, false, false),
            (r#"content { excludeGroup("com.example.conventions") }"#, true, false),
            (r#"content { includeGroupAndSubgroups("com"); excludeGroupByRegex("com\\.example\\..*") }"#, true, false),
            (
                r#"content { includeModule("com.android.application", "com.android.application.gradle.plugin") }"#,
                true,
                false,
            ),
            (
                r#"content { includeModuleByRegex("com\\.android.*", ".*") /* includeGroup("com.example.conventions") */ }"#,
                true,
                false,
            ),
            (r#"content { /* includeGroup("none") */ }"#, true, true),
            (
                r#"content { excludeVersion("com.example.conventions", "com.example.conventions.gradle.plugin", "1") }"#,
                true,
                false,
            ),
        ] {
            let with = |is: bool| if is { vec![GOOGLE, PRIVATE] } else { vec![PRIVATE] };
            assert_eq!(asked(&google(content), ANDROID), with(android), "{content}");
            assert_eq!(asked(&google(content), OWN), with(own), "{content}");
        }
    }

    #[test]
    fn a_filter_that_is_not_plain_asks_nothing_of_its_repository() {
        for content in [
            "content { includeGroup(own) }",
            r#"content { includeGroup("$own") }"#,
            r#"content { includeGroup("com." + name) }"#,
            r#"content { if (ci) { includeGroup("com.android") } }"#,
            r#"content { groups.forEach { includeGroup(it) } }"#,
            r#"content { includeGroupByRegex("(?=com)com.*") }"#,
            r#"content { onlyForConfigurations("classpath") }"#,
            "mavenContent { snapshotsOnly() }",
            "content(filter)",
            r#"content { includeVersion("com.android.application", "com.android.application.gradle.plugin", "8.0") }"#,
        ] {
            let all = format!("google {{ {content} }}\nmaven(\"{PRIVATE}\")");
            assert_eq!(asked(&all, ANDROID), [PRIVATE], "{content}");
        }
        // It is not known which repository this is about.
        let all = format!("google()\nmaven(\"{PRIVATE}\")\nall {{ content {{ includeGroup(\"a\") }} }}");
        assert_eq!(asked(&all, ANDROID), [""; 0]);
    }

    #[test]
    fn each_repository_has_its_own_filter() {
        let all = format!(
            "maven {{\n url = uri(\"{PRIVATE}\")\n content {{ includeGroupAndSubgroups(\"com.example\") }}\n}}\n\
             google().content {{ includeGroupAndSubgroups(\"com.android\") }}\ngradlePluginPortal()"
        );
        assert_eq!(asked(&all, OWN), [PRIVATE, PORTAL]);
        assert_eq!(asked(&all, ANDROID), [GOOGLE, PORTAL]);
        assert_eq!(asked(&all, "org.other"), [PORTAL]);
        assert_eq!(asked(&all, "com.exampled"), [PORTAL]);
    }

    #[test]
    fn exclusive_content_is_for_one_repository_only() {
        let exclusive = |repository: &str, filter: &str| {
            format!("gradlePluginPortal()\nexclusiveContent {{\n {repository}\n filter {{ {filter} }}\n}}\ngoogle()")
        };
        let own = format!("forRepository {{ maven {{ url = uri(\"{PRIVATE}\") }} }}");
        let all = exclusive(&own, "includeGroupAndSubgroups(\"com.example\")");
        assert_eq!(asked(&all, OWN), [PRIVATE]);
        assert_eq!(asked(&all, ANDROID), [PORTAL, GOOGLE]);
        // Gradle would look in one of them, and it is not known in which.
        for (repository, filter) in [
            (own.as_str(), "includeGroup(own)"),
            ("forRepositories(private)", "includeGroup(\"com.example.conventions\")"),
        ] {
            assert_eq!(asked(&exclusive(repository, filter), OWN), [""; 0], "{repository} {filter}");
        }
    }
}
