//! The items of a justfile and the names they define and use. An item that can't be read is reported once and the next
//! one is read as usual; what is known of it stays, so that its name is still found from elsewhere.

use super::builtins::{ATTRIBUTES, LIST_FUNCTIONS, SETTINGS, Takes, system};
use super::lexer::{CODE, End, Kind, Quote, Token, lex};
use crate::{Problem, Span};

/// Brackets and operators nested deeper than this are not read, as in just.
const MAX_DEPTH: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub text: String,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum Reference {
    Variable(Name),
    Call { name: Name, arguments: usize },
    Backtick(Span),
}

/// An expression: what it names, and its text when it is a plain string.
#[derive(Clone, Debug, Default)]
pub struct Expr {
    pub span: Span,
    pub references: Vec<Reference>,
    pub literal: Option<String>,
    /// Which part of it counts depends on a condition.
    pub conditional: bool,
}

#[derive(Clone, Debug)]
pub struct Attribute {
    pub name: Name,
    pub values: Vec<Expr>,
    pub keys: Vec<(Name, Option<Expr>)>,
}

/// What comes before an item: its attributes and the comment that documents it.
#[derive(Clone, Debug, Default)]
pub struct Prelude {
    pub attributes: Vec<Attribute>,
    pub doc: Option<String>,
}

impl Prelude {
    pub fn get(&self, name: &str) -> Option<&Attribute> {
        self.attributes.iter().find(|a| a.name.text == name)
    }

    /// The systems the item is enabled on, one bit each.
    pub fn systems(&self) -> u8 {
        match self.attributes.iter().fold(0, |all, a| all | system(&a.name.text)) {
            0 => u8::MAX,
            some => some,
        }
    }

    pub fn doc(&self) -> Option<String> {
        match self.get("doc") {
            Some(doc) => doc.values.first().and_then(|v| v.literal.clone()),
            None => self.doc.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Setting {
    pub name: Name,
    /// The value of one that is on or off.
    pub on: bool,
    pub values: Vec<Expr>,
    pub prelude: Prelude,
}

#[derive(Clone, Debug)]
pub struct Assignment {
    pub name: Name,
    pub value: Expr,
    pub prelude: Prelude,
}

#[derive(Clone, Debug)]
pub struct Function {
    pub name: Name,
    pub parameters: Vec<Name>,
    pub body: Expr,
    pub prelude: Prelude,
}

#[derive(Clone, Debug)]
pub struct Alias {
    pub name: Name,
    pub target: Vec<Name>,
    pub prelude: Prelude,
}

#[derive(Clone, Debug)]
pub struct Import {
    /// The path and where its string is; `None` for one that depends on the environment (`x'$HOME/a.just'`).
    pub path: Option<String>,
    pub span: Span,
    pub optional: bool,
    pub glob: bool,
}

#[derive(Clone, Debug)]
pub struct Module {
    pub name: Name,
    /// The string that names its file, and the path in it when it is known.
    pub path: Option<(Span, Option<String>)>,
    pub optional: bool,
    pub prelude: Prelude,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arity {
    One,
    /// `+name`: one or more.
    Plus,
    /// `*name`: any number.
    Star,
}

#[derive(Clone, Debug)]
pub struct Parameter {
    pub name: Name,
    pub arity: Arity,
    pub default: Option<Expr>,
    /// `[arg('name', long)]` makes it an option: `--name value`.
    pub option: bool,
    pub flag: bool,
}

impl Parameter {
    pub fn required(&self) -> bool {
        self.default.is_none() && !self.flag && self.arity != Arity::Star
    }
}

#[derive(Clone, Debug)]
pub struct Dependency {
    pub path: Vec<Name>,
    pub arguments: Vec<Expr>,
    pub starred: bool,
}

/// A line of a recipe body.
#[derive(Clone, Debug, Default)]
pub struct Line {
    /// The text it starts with.
    pub first: Option<Span>,
    pub interpolations: Vec<Expr>,
    /// It ends in a `\\`: the next line is a part of it.
    pub continues: bool,
}

#[derive(Clone, Debug)]
pub struct Recipe {
    pub name: Name,
    pub parameters: Vec<Parameter>,
    pub dependencies: Vec<Dependency>,
    pub body: Vec<Line>,
    pub prelude: Prelude,
    /// The header as written, without its dependencies and comment.
    pub signature: String,
    /// Its header can't be read: what it needs and which parameters it has isn't known.
    pub broken: bool,
}

/// What only a justfile with `set lists` can say.
#[derive(Clone, Debug)]
pub struct ListFeature {
    pub span: Span,
    pub message: &'static str,
    /// The function, which a justfile may define itself.
    pub function: Option<String>,
}

#[derive(Default, Debug)]
pub struct File {
    pub settings: Vec<Setting>,
    pub assignments: Vec<Assignment>,
    pub functions: Vec<Function>,
    pub aliases: Vec<Alias>,
    pub unexports: Vec<Name>,
    pub imports: Vec<Import>,
    pub modules: Vec<Module>,
    pub recipes: Vec<Recipe>,
    pub lists: Vec<ListFeature>,
    pub problems: Vec<Problem>,
}

impl File {
    pub fn has(&self, setting: &str) -> bool {
        self.settings.iter().any(|s| s.name.text == setting && s.on)
    }
}

pub fn parse(text: &str) -> File {
    let lexed = lex(text);
    let known = lexed.problems.len();
    let file = File { problems: lexed.problems, ..File::default() };
    let mut parser = Parser { text, tokens: &lexed.tokens, at: 0, item: 0, depth: 0, known, doc: None, file };
    while parser.kind() != Kind::Eof {
        parser.item();
    }
    parser.file.problems.sort_by_key(|p| p.span.start);
    parser.file
}

/// The tokens before the cursor and where it is, for completion.
pub fn before(text: &str) -> (Vec<Token>, End) {
    let lexed = lex(text);
    (lexed.tokens, lexed.end)
}

struct Parser<'a> {
    text: &'a str,
    tokens: &'a [Token],
    at: usize,
    /// Where the item being read starts.
    item: usize,
    depth: usize,
    /// How many of the problems are the lexer's.
    known: usize,
    doc: Option<String>,
    file: File,
}

/// `None` once a problem is reported: the item can't be read further.
type Parsed<T> = Option<T>;

impl<'a> Parser<'a> {
    fn token(&self) -> &'a Token {
        &self.tokens[self.at.min(self.tokens.len() - 1)]
    }

    fn kind(&self) -> Kind {
        self.token().kind
    }

    fn lexeme(&self) -> &'a str {
        &self.text[self.token().span.clone()]
    }

    fn next(&mut self) -> &'a Token {
        let token = self.token();
        self.at += 1;
        token
    }

    fn accept(&mut self, kind: Kind) -> bool {
        let found = self.kind() == kind;
        self.at += usize::from(found);
        found
    }

    /// Whether the next tokens are of these kinds.
    fn are(&self, kinds: &[Kind]) -> bool {
        self.tokens[self.at.min(self.tokens.len())..].iter().map(|t| t.kind).take(kinds.len()).eq(kinds.iter().copied())
    }

    /// The same for a whole line.
    fn line_is(&self, kinds: &[Kind]) -> bool {
        self.are(kinds)
            && self
                .tokens
                .get(self.at + kinds.len())
                .is_none_or(|t| matches!(t.kind, Kind::Comment | Kind::Eof | Kind::Eol))
    }

    fn report(&mut self, span: Span, message: impl Into<String>) {
        self.file.problems.push(Problem::error(span, message, CODE));
    }

    /// Reports what stops the item, unless the lexer already found something wrong in it.
    fn fail<T>(&mut self, span: Span, message: impl Into<String>) -> Parsed<T> {
        let rest = &self.tokens[self.at.min(self.tokens.len() - 1)..];
        let end = rest.iter().find(|t| matches!(t.kind, Kind::Eol | Kind::Eof | Kind::InterpolationEnd));
        let end = end.map_or(self.text.len(), |t| t.span.end);
        let explained = self.file.problems[..self.known].iter().any(|p| (self.item..=end).contains(&p.span.start));
        if !explained {
            // What is missing at the end of a line is shown on its last token.
            let empty = matches!(self.text.get(span.clone()), None | Some("" | "\n" | "\r\n"));
            let last = self.at.checked_sub(1).map(|i| self.tokens[i].span.clone()).filter(|_| empty);
            self.report(last.unwrap_or(span), message);
        }
        None
    }

    fn unexpected<T>(&mut self, expected: &str) -> Parsed<T> {
        let token = self.token();
        self.fail(token.span.clone(), format!("expected {expected}, but found {}", token.kind.describe()))
    }

    fn expect(&mut self, kind: Kind) -> Parsed<&'a Token> {
        if self.kind() == kind { Some(self.next()) } else { self.unexpected(kind.describe()) }
    }

    fn name(&mut self) -> Parsed<Name> {
        let text = self.lexeme();
        let token = self.expect(Kind::Identifier)?;
        Some(Name { text: text.to_owned(), span: token.span.clone() })
    }

    fn path(&mut self) -> Parsed<Vec<Name>> {
        let mut path = vec![self.name()?];
        while self.accept(Kind::ColonColon) {
            path.push(self.name()?);
        }
        Some(path)
    }

    fn end_of_item(&mut self) -> Parsed<()> {
        self.accept(Kind::Comment);
        if self.kind() == Kind::Eof || self.accept(Kind::Eol) {
            return Some(());
        }
        self.unexpected("end of line")
    }

    fn skip_line(&mut self) {
        while !matches!(self.kind(), Kind::Eof | Kind::Eol) {
            self.at += 1;
        }
        self.accept(Kind::Eol);
    }

    fn item(&mut self) {
        self.item = self.token().span.start;
        match self.kind() {
            Kind::Eol => {
                self.at += 1;
                self.doc = None;
                return;
            }
            Kind::Comment => {
                let comment = self.lexeme();
                self.at += 1;
                self.accept(Kind::Eol);
                let text = comment[1..].trim();
                let shebang = self.item == 0 && comment.starts_with("#!");
                self.doc = (!shebang && !text.is_empty()).then(|| text.to_owned());
                return;
            }
            Kind::Indent => {
                // Lines indented below something other than a header.
                let from = self.token().span.clone();
                let blank = self.at >= 2 && self.tokens[self.at - 1].kind == Kind::Eol;
                self.at += 1;
                let line = self.token().span.clone();
                let message = if blank && self.file.recipes.last().is_some_and(|r| r.body.is_empty()) {
                    "unexpected indentation: the body of a recipe starts on the line below its header"
                } else {
                    "unexpected indentation"
                };
                let _: Parsed<()> = self.fail(if from.is_empty() { line } else { from }, message);
                self.body();
                return;
            }
            Kind::Dedent => {
                self.at += 1;
                return;
            }
            _ => {}
        }
        let mut prelude = Prelude { attributes: Vec::new(), doc: self.doc.take() };
        let start = self.token().span.clone();
        let parsed = self.attributes(&mut prelude.attributes).and_then(|()| {
            if !prelude.attributes.is_empty() && matches!(self.kind(), Kind::Eof | Kind::Eol | Kind::Comment) {
                return self.fail(start, "extraneous attributes: nothing to apply them to");
            }
            self.definition(prelude)
        });
        if parsed.is_none() {
            self.skip_line();
            if self.accept(Kind::Indent) {
                let body = self.body();
                // The body of the recipe whose header is broken.
                if let Some(recipe) =
                    self.file.recipes.last_mut().filter(|r| r.broken && r.name.span.start >= self.item)
                {
                    recipe.body = body;
                }
            }
        }
    }

    fn definition(&mut self, prelude: Prelude) -> Parsed<()> {
        use Kind::{ColonEquals, Identifier, ParenL, Question, String};
        const ID: Kind = Identifier;
        if self.kind() == Kind::At {
            self.at += 1;
            return self.recipe(prelude);
        }
        if self.kind() != Identifier {
            return self.unexpected("the name of a recipe, variable or setting");
        }
        let assigns = self.are(&[ID, ID, ColonEquals]);
        match self.lexeme() {
            "alias" if assigns => {
                self.at += 1;
                let name = self.name()?;
                self.at += 1;
                let target = self.path()?;
                self.valid(&prelude, "alias", &name, &["private"]);
                self.file.aliases.push(Alias { name, target, prelude });
                self.end_of_item()
            }
            "eager" | "export" if assigns => {
                self.at += 1;
                self.assignment(prelude)
            }
            "unexport" if self.line_is(&[ID, ID]) => {
                self.at += 1;
                let name = self.name()?;
                self.valid(&prelude, "unexport", &name, &[]);
                self.file.unexports.push(name);
                self.end_of_item()
            }
            "import"
                if self.are(&[ID, ID, ID, String])
                    || self.are(&[ID, ID, String])
                    || self.are(&[ID, Question])
                    || self.are(&[ID, String]) =>
            {
                self.at += 1;
                self.import(prelude)
            }
            "mod"
                if self.line_is(&[ID, ID])
                    || self.are(&[ID, ID, ID, String])
                    || self.are(&[ID, ID, String])
                    || self.are(&[ID, Question]) =>
            {
                self.at += 1;
                self.module(prelude)
            }
            "set" if assigns || self.line_is(&[ID, ID]) => {
                self.at += 1;
                self.setting(prelude)
            }
            _ if self.are(&[ID, ParenL]) => self.function(prelude),
            _ if self.are(&[ID, ColonEquals]) => self.assignment(prelude),
            _ => self.recipe(prelude),
        }
    }

    /// Reports the attributes that mean nothing for this kind of item.
    fn valid(&mut self, prelude: &Prelude, item: &str, name: &Name, allowed: &[&str]) {
        for attribute in &prelude.attributes {
            let text = &attribute.name.text;
            if system(text) == 0 && !allowed.contains(&text.as_str()) {
                let message = format!("{item} `{}` has invalid attribute `{text}`", name.text);
                self.report(attribute.name.span.clone(), message);
            }
        }
    }

    fn assignment(&mut self, prelude: Prelude) -> Parsed<()> {
        let name = self.name()?;
        self.expect(Kind::ColonEquals)?;
        let value = self.expression();
        let read = value.is_some();
        self.valid(&prelude, "assignment", &name, &["private"]);
        self.file.assignments.push(Assignment { name, value: value.unwrap_or_default(), prelude });
        if read { self.end_of_item() } else { None }
    }

    fn function(&mut self, prelude: Prelude) -> Parsed<()> {
        let name = self.name()?;
        self.expect(Kind::ParenL)?;
        let mut parameters = Vec::new();
        while self.kind() != Kind::ParenR {
            parameters.push(self.name()?);
            if !self.accept(Kind::Comma) {
                break;
            }
        }
        self.expect(Kind::ParenR)?;
        self.expect(Kind::ColonEquals)?;
        let body = self.expression()?;
        self.valid(&prelude, "function", &name, &[]);
        self.file.functions.push(Function { name, parameters, body, prelude });
        self.end_of_item()
    }

    fn import(&mut self, prelude: Prelude) -> Parsed<()> {
        let optional = self.accept(Kind::Question);
        let glob = self.kind() == Kind::Identifier && self.lexeme() == "glob";
        self.at += usize::from(glob);
        let (span, path) = self.string()?;
        if glob && path.is_none() {
            self.report(span.clone(), "glob patterns cannot be shell-expanded strings");
        }
        self.valid(&prelude, "import", &Name { text: path.clone().unwrap_or_default(), span: span.clone() }, &[]);
        self.file.imports.push(Import { path, span, optional, glob });
        self.end_of_item()
    }

    fn module(&mut self, prelude: Prelude) -> Parsed<()> {
        let optional = self.accept(Kind::Question);
        let name = self.name()?;
        let named = self.kind() == Kind::String || self.are(&[Kind::Identifier, Kind::String]);
        let path = if named { Some(self.string()?) } else { None };
        self.valid(&prelude, "module", &name, &["doc", "group", "private"]);
        self.file.modules.push(Module { name, path, optional, prelude });
        self.end_of_item()
    }

    /// A string that is not part of an expression, and its text unless it is expanded (`x'~/a'`).
    fn string(&mut self) -> Parsed<(Span, Option<String>)> {
        let expand = self.kind() == Kind::Identifier && self.lexeme() == "x";
        self.at += usize::from(expand);
        let token = self.expect(Kind::String)?;
        let text = (!expand).then(|| cooked(&self.text[token.span.clone()]));
        Some((token.span.clone(), text))
    }

    fn setting(&mut self, prelude: Prelude) -> Parsed<()> {
        let name = self.name()?;
        let Some(known) = SETTINGS.iter().find(|s| s.name == name.text) else {
            return self.fail(name.span, format!("unknown setting `{}`", name.text));
        };
        self.valid(&prelude, "setting", &name, &[]);
        let mut setting = Setting { name, on: true, values: Vec::new(), prelude };
        if known.takes != Takes::Bool {
            self.expect(Kind::ColonEquals)?;
        } else if self.accept(Kind::ColonEquals) {
            match (self.kind(), self.lexeme()) {
                (Kind::Identifier, "true") => {}
                (Kind::Identifier, "false") => setting.on = false,
                _ => return self.unexpected("`true` or `false`"),
            }
            self.at += 1;
        }
        match known.takes {
            Takes::Bool => {}
            Takes::Expression => setting.values.push(self.expression()?),
            Takes::Literal => {
                let value = self.expression()?;
                let plain = value.literal.filter(|_| {
                    let written = &self.text[value.span.clone()];
                    !written.starts_with("'''") && !written.starts_with("\"\"\"")
                });
                let problem = match (known.name, plain.as_deref()) {
                    (name, None) => Some(format!("`{name}` setting must be a plain string literal")),
                    ("dry-run", Some(text)) if !matches!(text, "all" | "recipes") => {
                        Some(format!("invalid `dry-run` setting `{text}`: expected `all` or `recipes`"))
                    }
                    ("minimum-version", Some(text)) if !version(text) => Some(format!(
                        "`minimum-version` setting has invalid version `{text}`: expected `MAJOR.MINOR.PATCH`"
                    )),
                    _ => None,
                };
                if let Some(message) = problem {
                    self.report(value.span, message);
                }
            }
            Takes::Command => {
                self.expect(Kind::BracketL)?;
                loop {
                    setting.values.push(self.expression()?);
                    if !self.accept(Kind::Comma) || self.kind() == Kind::BracketR {
                        break;
                    }
                }
                self.expect(Kind::BracketR)?;
            }
        }
        self.file.settings.push(setting);
        self.end_of_item()
    }

    fn attributes(&mut self, out: &mut Vec<Attribute>) -> Parsed<()> {
        while self.accept(Kind::BracketL) {
            loop {
                let name = self.name()?;
                let mut attribute = Attribute { name, values: Vec::new(), keys: Vec::new() };
                if self.accept(Kind::Colon) {
                    attribute.values.push(self.expression()?);
                } else if self.accept(Kind::ParenL) {
                    while self.kind() != Kind::ParenR {
                        self.attribute_argument(&mut attribute)?;
                        if !self.accept(Kind::Comma) {
                            break;
                        }
                    }
                    self.expect(Kind::ParenR)?;
                }
                self.check_attribute(&attribute, out);
                out.push(attribute);
                if !self.accept(Kind::Comma) {
                    break;
                }
            }
            self.expect(Kind::BracketR)?;
            self.accept(Kind::Comment);
            if self.kind() != Kind::Eof {
                self.expect(Kind::Eol)?;
            }
            // Empty lines and comments may follow, as before any item.
            while self.kind() == Kind::Eol
                && self.tokens[self.at..].iter().find(|t| t.kind != Kind::Eol).is_some_and(|t| t.kind == Kind::BracketL)
            {
                self.at += 1;
            }
        }
        Some(())
    }

    fn attribute_argument(&mut self, attribute: &mut Attribute) -> Parsed<()> {
        let keyed = ATTRIBUTES.iter().any(|a| a.name == attribute.name.text && !a.keys.is_empty());
        let prefixed = self.are(&[Kind::Identifier, Kind::String]) && matches!(self.lexeme(), "x" | "f");
        if keyed && self.kind() == Kind::Identifier && !prefixed {
            let key = self.name()?;
            let value = if self.accept(Kind::Equals) { Some(self.expression()?) } else { None };
            attribute.keys.push((key, value));
        } else {
            let value = self.expression()?;
            if !attribute.keys.is_empty() {
                self.report(
                    value.span.clone(),
                    "positional attribute arguments cannot follow keyword attribute arguments",
                );
            }
            attribute.values.push(value);
        }
        Some(())
    }

    fn check_attribute(&mut self, attribute: &Attribute, before: &[Attribute]) {
        let (name, span) = (attribute.name.text.as_str(), attribute.name.span.clone());
        let Some(known) = ATTRIBUTES.iter().find(|a| a.name == name) else {
            return self.report(span, format!("unknown attribute `{name}`"));
        };
        let found = attribute.values.len();
        if found < known.min || known.max.is_some_and(|max| found > max) {
            self.report(span.clone(), format!("attribute `{name}` got {}", takes(found, known.min, known.max)));
        }
        if !known.expressions {
            for value in attribute.values.iter().filter(|v| v.literal.is_none()) {
                self.report(value.span.clone(), format!("attribute `{name}` arguments must be string literals"));
            }
        }
        for (i, (key, _)) in attribute.keys.iter().enumerate() {
            if !known.keys.contains(&key.text.as_str()) {
                self.report(key.span.clone(), format!("unknown key `{}` for `{name}` attribute", key.text));
            } else if attribute.keys[..i].iter().any(|(k, _)| k.text == key.text) {
                self.report(key.span.clone(), format!("duplicate key `{}` for `{name}` attribute", key.text));
            }
        }
        // These may be repeated with other arguments.
        let argument = |a: &Attribute| a.values.first().and_then(|v| v.literal.clone());
        let repeatable = matches!(name, "arg" | "group" | "metadata" | "env" | "dotenv");
        let same = |a: &&Attribute| a.name.text == name && (!repeatable || argument(a) == argument(attribute));
        if !matches!(name, "metadata" | "env" | "dotenv")
            && let Some(first) = before.iter().find(same)
        {
            let line = self.line(first.name.span.start);
            self.report(span, format!("attribute `{name}` first used on line {line} is duplicated"));
        }
    }

    fn line(&self, at: usize) -> usize {
        self.text[..at].matches('\n').count() + 1
    }

    fn recipe(&mut self, prelude: Prelude) -> Parsed<()> {
        let from = self.token().span.start;
        let name = self.name()?;
        let (signature, broken) = (String::new(), true);
        let recipe = Recipe {
            name,
            parameters: Vec::new(),
            dependencies: Vec::new(),
            body: Vec::new(),
            prelude,
            signature,
            broken,
        };
        // Only a line with a `:` is known to be a recipe.
        let line = &self.tokens[self.at..];
        if line.iter().take_while(|t| t.kind != Kind::Eol).any(|t| t.kind == Kind::Colon) {
            self.file.recipes.push(recipe);
        } else {
            let found = self.token();
            let known =
                ["alias", "eager", "export", "import", "mod", "set", "unexport"].contains(&recipe.name.text.as_str());
            if self.kind() == Kind::Equals && self.tokens.get(self.at + 1).is_some_and(|t| t.kind != Kind::Colon) {
                return self.fail(found.span.clone(), "expected `:=` to assign a variable, but found `=`");
            }
            if known {
                return self.fail(found.span.clone(), format!("`{}` can't be read here", recipe.name.text));
            }
            while matches!(self.kind(), Kind::Identifier | Kind::Dollar) {
                self.at += 1;
            }
            return self.unexpected("`:` after a recipe or `:=` after a variable");
        }
        let index = self.file.recipes.len() - 1;
        let colon = self.header(index)?;
        let recipe = &mut self.file.recipes[index];
        recipe.signature = self.text[from..colon].trim_end().to_owned();
        recipe.broken = false;
        if self.accept(Kind::Indent) {
            let body = self.body();
            self.file.recipes[index].body = body;
        }
        Some(())
    }

    /// The parameters and dependencies of a recipe; where its `:` is.
    fn header(&mut self, index: usize) -> Parsed<usize> {
        loop {
            let arity = match self.kind() {
                Kind::Identifier | Kind::Dollar => Arity::One,
                Kind::Plus => Arity::Plus,
                Kind::Asterisk => Arity::Star,
                _ => break,
            };
            self.at += usize::from(arity != Arity::One);
            self.accept(Kind::Dollar);
            let name = self.name()?;
            let default = if self.accept(Kind::Equals) { Some(self.value()?) } else { None };
            let recipe = &self.file.recipes[index];
            let argument = recipe.prelude.attributes.iter().find(|a| {
                a.name.text == "arg" && a.values.first().and_then(|v| v.literal.as_deref()) == Some(name.text.as_str())
            });
            let key = |k: &str| argument.is_some_and(|a| a.keys.iter().any(|(key, _)| key.text == k));
            let parameter = Parameter { arity, default, option: key("long") || key("short"), flag: key("flag"), name };
            self.file.recipes[index].parameters.push(parameter);
            if arity != Arity::One && self.kind() == Kind::Identifier {
                let message = format!("parameter `{}` follows variadic parameter", self.lexeme());
                return self.fail(self.token().span.clone(), message);
            }
            if arity != Arity::One {
                break;
            }
        }
        let colon = self.expect(Kind::Colon)?.span.start;
        self.dependencies(index)?;
        if self.accept(Kind::AmpAmp) && self.dependencies(index)? == 0 {
            return self.unexpected("a dependency after `&&`");
        }
        self.end_of_item()?;
        Some(colon)
    }

    fn dependencies(&mut self, index: usize) -> Parsed<usize> {
        let mut count = 0;
        loop {
            let dependency = match self.kind() {
                Kind::Identifier => Dependency { path: self.path()?, arguments: Vec::new(), starred: false },
                Kind::Asterisk | Kind::ParenL => {
                    let star = self.accept(Kind::Asterisk).then(|| self.tokens[self.at - 1].span.clone());
                    self.expect(Kind::ParenL)?;
                    let path = self.path()?;
                    let (mut arguments, mut stars) = (Vec::new(), Vec::new());
                    while !self.accept(Kind::ParenR) {
                        if self.accept(Kind::Asterisk) {
                            stars.push(self.tokens[self.at - 1].span.clone());
                            arguments.push(self.value()?);
                        } else {
                            arguments.push(self.expression()?);
                        }
                    }
                    match (&star, stars.as_slice()) {
                        (_, [_, second, ..]) => {
                            self.report(second.clone(), "mapped dependencies may not have multiple starred arguments");
                        }
                        (Some(star), []) => {
                            self.report(star.clone(), "mapped dependencies must have starred argument");
                        }
                        (None, [one]) => {
                            self.report(one.clone(), "starred arguments may not be used outside mapped dependencies");
                        }
                        _ => {}
                    }
                    Dependency { path, arguments, starred: star.is_some() }
                }
                _ => return Some(count),
            };
            self.file.recipes[index].dependencies.push(dependency);
            count += 1;
        }
    }

    /// The lines of a recipe body, up to its end.
    fn body(&mut self) -> Vec<Line> {
        let mut out = Vec::new();
        let mut line = Line::default();
        let mut empty = true;
        loop {
            let token = self.next();
            match token.kind {
                Kind::Dedent | Kind::Eof => {
                    self.at -= usize::from(token.kind == Kind::Eof);
                    if !empty {
                        out.push(line);
                    }
                    return out;
                }
                Kind::Eol => {
                    out.push(std::mem::take(&mut line));
                    empty = true;
                    continue;
                }
                Kind::Text => {
                    if empty {
                        line.first = Some(token.span.clone());
                    }
                    line.continues = self.text[token.span.clone()].ends_with('\\');
                }
                Kind::InterpolationStart => {
                    self.item = self.tokens[self.at - 1].span.start;
                    let read = self.expression().and_then(|e| {
                        self.expect(Kind::InterpolationEnd)?;
                        Some(e)
                    });
                    if read.is_none() {
                        while !matches!(self.kind(), Kind::InterpolationEnd | Kind::Dedent | Kind::Eof) {
                            self.at += 1;
                        }
                    }
                    line.interpolations.extend(read);
                    line.continues = false;
                }
                _ => {}
            }
            empty = false;
        }
    }

    fn lists(&mut self, span: Span, message: &'static str) {
        self.file.lists.push(ListFeature { span, message, function: None });
    }

    fn deeper<T>(&mut self, read: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.depth >= MAX_DEPTH {
            return self.fail(self.token().span.clone(), "expression is nested too deeply");
        }
        self.depth += 1;
        let out = read(self);
        self.depth -= 1;
        out
    }

    fn expression(&mut self) -> Parsed<Expr> {
        self.expression_in(false)
    }

    fn expression_in(&mut self, condition: bool) -> Parsed<Expr> {
        self.deeper(|p| {
            let mut left = p.conjunction(condition)?;
            if p.kind() == Kind::BarBar {
                let operator = p.next().span.clone();
                p.lists(operator, "logical operators require `set lists`");
                join(&mut left, p.expression_in(false)?);
            }
            Some(left)
        })
    }

    fn conjunction(&mut self, condition: bool) -> Parsed<Expr> {
        self.deeper(|p| {
            let mut left = p.comparison(condition)?;
            if p.kind() == Kind::AmpAmp {
                let operator = p.next().span.clone();
                p.lists(operator, "logical operators require `set lists`");
                join(&mut left, p.conjunction(false)?);
            }
            Some(left)
        })
    }

    fn comparison(&mut self, condition: bool) -> Parsed<Expr> {
        let mut left = self.operand()?;
        if matches!(self.kind(), Kind::EqualsEquals | Kind::BangEquals | Kind::EqualsTilde | Kind::BangTilde) {
            let operator = self.next().span.clone();
            if !condition {
                self.lists(operator, "comparison operators require `set lists`");
            }
            join(&mut left, self.operand()?);
        } else if condition && !matches!(self.kind(), Kind::BarBar | Kind::AmpAmp) {
            self.lists(left.span.clone(), "conditions without a comparison require `set lists`");
        }
        Some(left)
    }

    fn operand(&mut self) -> Parsed<Expr> {
        self.deeper(|p| {
            if p.kind() == Kind::Identifier && p.lexeme() == "if" {
                return p.conditional();
            }
            if p.kind() == Kind::Slash {
                let span = p.next().span.clone();
                let mut out = Expr { span, ..Expr::default() };
                join(&mut out, p.operand()?);
                return Some(out);
            }
            let mut left = p.value()?;
            if matches!(p.kind(), Kind::Slash | Kind::Plus | Kind::PlusPlus) {
                let operator = p.next();
                if operator.kind == Kind::PlusPlus {
                    p.lists(operator.span.clone(), "list concatenation operator `++` requires `set lists`");
                }
                join(&mut left, p.operand()?);
            }
            Some(left)
        })
    }

    fn conditional(&mut self) -> Parsed<Expr> {
        let word = self.next().span.clone();
        let mut out = Expr { span: word.clone(), conditional: true, ..Expr::default() };
        join(&mut out, self.expression_in(true)?);
        join(&mut out, self.braces()?);
        if self.kind() == Kind::Identifier && self.lexeme() == "else" {
            self.at += 1;
            let other = self.kind() == Kind::Identifier && self.lexeme() == "if";
            let other = if other { self.deeper(Self::conditional)? } else { self.braces()? };
            join(&mut out, other);
        } else {
            self.lists(word, "`if` without `else` requires `set lists`");
        }
        Some(out)
    }

    fn braces(&mut self) -> Parsed<Expr> {
        self.expect(Kind::BraceL)?;
        let out = self.expression()?;
        self.expect(Kind::BraceR)?;
        Some(out)
    }

    fn sequence(&mut self, close: Kind) -> Parsed<(Vec<Expr>, usize)> {
        let mut out = Vec::new();
        while self.kind() != close {
            out.push(self.expression()?);
            if !self.accept(Kind::Comma) {
                break;
            }
        }
        let end = self.expect(close)?.span.end;
        Some((out, end))
    }

    fn value(&mut self) -> Parsed<Expr> {
        self.deeper(Self::value_here)
    }

    fn value_here(&mut self) -> Parsed<Expr> {
        let token = self.token();
        let span = token.span.clone();
        let mut out = Expr { span: span.clone(), ..Expr::default() };
        // `x"…"` and `f"…"`, with nothing between.
        let prefixed = self.tokens.get(self.at + 1).filter(|n| n.span.start == span.end).map(|n| n.kind);
        match token.kind {
            Kind::Bang => {
                self.at += 1;
                self.lists(span, "the negation operator `!` requires `set lists`");
                join(&mut out, self.value()?);
            }
            Kind::String => {
                self.at += 1;
                out.literal = Some(cooked(&self.text[span]));
            }
            Kind::Backtick => {
                self.at += 1;
                if self.text[span.clone()].trim_start_matches('`').trim_start().starts_with("#!") {
                    self.report(span.clone(), "backticks may not start with `#!`");
                }
                out.references.push(Reference::Backtick(span));
            }
            Kind::Identifier if prefixed == Some(Kind::String) && matches!(self.lexeme(), "x" | "f") => {
                self.at += 2;
                out.span.end = self.tokens[self.at - 1].span.end;
            }
            Kind::Identifier if prefixed == Some(Kind::FormatStart) => {
                self.at += 2;
                loop {
                    join(&mut out, self.expression()?);
                    match self.kind() {
                        Kind::FormatContinue => self.at += 1,
                        Kind::FormatEnd => {
                            out.span.end = self.next().span.end;
                            break;
                        }
                        _ => return self.unexpected("`}}`"),
                    }
                }
            }
            Kind::Identifier if self.lexeme() == "assert" => {
                self.at += 1;
                self.expect(Kind::ParenL)?;
                join(&mut out, self.expression_in(true)?);
                if self.accept(Kind::Comma) {
                    join(&mut out, self.expression()?);
                }
                out.span.end = self.expect(Kind::ParenR)?.span.end;
            }
            Kind::Identifier => {
                let name = self.name()?;
                if !self.accept(Kind::ParenL) {
                    out.references.push(Reference::Variable(name));
                    return Some(out);
                }
                let (arguments, end) = self.sequence(Kind::ParenR)?;
                if LIST_FUNCTIONS.contains(&name.text.as_str()) {
                    let message = "this function requires `set lists`";
                    let function = Some(name.text.clone());
                    self.file.lists.push(ListFeature { span: name.span.clone(), message, function });
                }
                out.references.push(Reference::Call { name, arguments: arguments.len() });
                arguments.into_iter().for_each(|a| join(&mut out, a));
                out.span.end = end;
            }
            Kind::ParenL => {
                self.at += 1;
                join(&mut out, self.expression()?);
                out.span.end = self.expect(Kind::ParenR)?.span.end;
            }
            Kind::BracketL => {
                self.at += 1;
                self.lists(span, "list literals require `set lists`");
                let (elements, end) = self.sequence(Kind::BracketR)?;
                elements.into_iter().for_each(|e| join(&mut out, e));
                out.span.end = end;
            }
            _ => return self.unexpected("a value"),
        }
        Some(out)
    }
}

/// Adds what `other` names to the expression it is a part of.
fn join(expr: &mut Expr, other: Expr) {
    expr.span.end = expr.span.end.max(other.span.end);
    expr.references.extend(other.references);
    expr.literal = None;
    expr.conditional |= other.conditional;
}

fn version(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// `3 arguments but takes at most 2`.
pub fn takes(found: usize, min: usize, max: Option<usize>) -> String {
    let count = |n: usize| if n == 1 { "1 argument".to_owned() } else { format!("{n} arguments") };
    let wanted = match max {
        Some(max) if max == min => count(min),
        Some(max) if found > max => format!("at most {}", count(max)),
        _ => format!("at least {}", count(min)),
    };
    format!("{} but takes {wanted}", count(found))
}

/// The text of a string literal. Escapes that can't be read stay as they are: the lexer reports them.
fn cooked(literal: &str) -> String {
    let mark = literal.chars().next().unwrap_or('\'');
    let quote = Quote { mark, triple: literal.len() >= 6 && literal.chars().take(3).all(|c| c == mark) };
    let inner = &literal[quote.len()..literal.len() - quote.len()];
    if !quote.escapes() || !inner.contains('\\') {
        return inner.to_owned();
    }
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\n') | None => {}
            Some('u') => {
                let rest = chars.as_str();
                let hex = rest.strip_prefix('{').and_then(|r| r.split_once('}'));
                if let Some((hex, after)) = hex {
                    out.extend(u32::from_str_radix(hex, 16).ok().and_then(char::from_u32));
                    chars = after.chars();
                }
            }
            Some(c) => out.push(c),
        }
    }
    out
}
