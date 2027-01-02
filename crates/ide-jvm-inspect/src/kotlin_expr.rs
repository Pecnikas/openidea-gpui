//! The Kotlin expressions the debugger evaluates by reading the stopped JVM: names, properties,
//! indexing, operators, string templates, and calls of the standard library's pure functions
//! with lambdas (`list.map { it * 2 }`). Assignments, statements and other calls are refused.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Lit {
    Null,
    Bool(bool),
    Int(i64),
    Long(i64),
    Double(f64),
    Char(char),
}

#[derive(Debug, Clone, PartialEq)]
pub enum StrPart {
    Text(String),
    Expr(Expr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Mul,
    Div,
    Rem,
    Add,
    Sub,
    Range,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    Same,
    NotSame,
    And,
    Or,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lambda {
    /// Empty: the one parameter is `it`.
    pub params: Vec<String>,
    pub body: Box<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Lit(Lit),
    Str(Vec<StrPart>),
    Name(String),
    This,
    Member { target: Box<Expr>, name: String, safe: bool },
    Call { target: Option<Box<Expr>>, name: String, args: Vec<Expr>, lambda: Option<Lambda>, safe: bool },
    Index { target: Box<Expr>, index: Box<Expr> },
    Neg(Box<Expr>),
    Not(Box<Expr>),
    NotNull(Box<Expr>),
    Binary { op: BinOp, left: Box<Expr>, right: Box<Expr> },
    Elvis(Box<Expr>, Box<Expr>),
    In { item: Box<Expr>, range: Box<Expr>, negated: bool },
    Is { expr: Box<Expr>, type_name: String, negated: bool },
    If { cond: Box<Expr>, then: Box<Expr>, otherwise: Box<Expr> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(Lit),
    Str(Vec<StrPart>),
    Ident(String),
    Op(&'static str),
}

const OPS: &[&str] = &[
    "===", "!==", "!in", "!is", "?.", "?:", "!!", "..", "==", "!=", "<=", ">=", "&&", "||", "->", "+", "-", "*", "/",
    "%", "<", ">", "!", "(", ")", "[", "]", "{", "}", ",", ".",
];

const KEYWORDS: &[&str] =
    &["val", "var", "fun", "return", "while", "for", "do", "throw", "try", "when", "object", "class"];

fn tokens(text: &str) -> Result<Vec<Tok>, ParseError> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() {
            let start = i;
            let mut float = false;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric()
                    || chars[i] == '_'
                    || (chars[i] == '.' && !float && chars.get(i + 1).is_some_and(char::is_ascii_digit)))
            {
                float |= chars[i] == '.';
                i += 1;
            }
            out.push(Tok::Num(number(&chars[start..i].iter().collect::<String>())?));
        } else if c == '"' {
            let (parts, end) = string(&chars, i + 1)?;
            out.push(Tok::Str(parts));
            i = end;
        } else if c == '\'' {
            let (ch, end) = char_literal(&chars, i + 1)?;
            out.push(Tok::Num(Lit::Char(ch)));
            i = end;
        } else if c == '`' {
            let end = chars[i + 1..].iter().position(|c| *c == '`').ok_or_else(|| err("unclosed `"))? + i + 1;
            out.push(Tok::Ident(chars[i + 1..end].iter().collect()));
            i = end + 1;
        } else if c.is_alphabetic() || c == '_' || c == '$' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if KEYWORDS.contains(&word.as_str()) {
                return Err(err(format!(
                    "`{word}` is not an expression the debugger can evaluate without running code"
                )));
            }
            out.push(Tok::Ident(word));
        } else if c == '=' && chars.get(i + 1) != Some(&'=') {
            return Err(err("assignments are not evaluated"));
        } else {
            let rest: String = chars[i..chars.len().min(i + 3)].iter().collect();
            let op = OPS.iter().find(|op| rest.starts_with(**op)).ok_or_else(|| err(format!("unexpected `{c}`")))?;
            // `!in x` / `!is T`: only when a word boundary follows.
            if (*op == "!in" || *op == "!is") && chars.get(i + 3).is_some_and(|c| c.is_alphanumeric() || *c == '_') {
                out.push(Tok::Op("!"));
                i += 1;
                continue;
            }
            out.push(Tok::Op(op));
            i += op.len();
        }
    }
    Ok(out)
}

fn err(text: impl Into<String>) -> ParseError {
    ParseError(text.into())
}

fn number(text: &str) -> Result<Lit, ParseError> {
    let clean = text.replace('_', "");
    let bad = || err(format!("bad number `{text}`"));
    if let Some(hex) = clean.strip_prefix("0x").or_else(|| clean.strip_prefix("0X")) {
        let (digits, long) = hex.strip_suffix('L').map_or((hex, false), |d| (d, true));
        let v = i64::from_str_radix(digits, 16).map_err(|_| bad())?;
        return Ok(if long { Lit::Long(v) } else { int(v) });
    }
    if let Some(digits) = clean.strip_suffix('L') {
        return digits.parse().map(Lit::Long).map_err(|_| bad());
    }
    if let Some(digits) = clean.strip_suffix(['f', 'F']) {
        return digits.parse().map(Lit::Double).map_err(|_| bad());
    }
    if clean.contains('.') || clean.contains(['e', 'E']) {
        return clean.parse().map(Lit::Double).map_err(|_| bad());
    }
    clean.parse().map(int).map_err(|_| bad())
}

/// A whole number without a suffix is a Long where an Int cannot hold it.
fn int(v: i64) -> Lit {
    if i32::try_from(v).is_ok() { Lit::Int(v) } else { Lit::Long(v) }
}

fn escape(chars: &[char], i: usize) -> Result<(char, usize), ParseError> {
    let c = *chars.get(i).ok_or_else(|| err("unfinished escape"))?;
    Ok(match c {
        'n' => ('\n', i + 1),
        't' => ('\t', i + 1),
        'r' => ('\r', i + 1),
        'b' => ('\u{8}', i + 1),
        'u' => {
            let hex: String = chars.get(i + 1..i + 5).ok_or_else(|| err("bad \\u escape"))?.iter().collect();
            let code = u32::from_str_radix(&hex, 16).map_err(|_| err("bad \\u escape"))?;
            (char::from_u32(code).ok_or_else(|| err("bad \\u escape"))?, i + 5)
        }
        other => (other, i + 1),
    })
}

fn char_literal(chars: &[char], i: usize) -> Result<(char, usize), ParseError> {
    let (c, next) = match chars.get(i) {
        Some('\\') => escape(chars, i + 1)?,
        Some(c) => (*c, i + 1),
        None => return Err(err("unclosed character literal")),
    };
    if chars.get(next) != Some(&'\'') {
        return Err(err("unclosed character literal"));
    }
    Ok((c, next + 1))
}

/// The parts of a string literal starting after its `"`, and the index after its closing `"`.
fn string(chars: &[char], mut i: usize) -> Result<(Vec<StrPart>, usize), ParseError> {
    let mut parts = Vec::new();
    let mut text = String::new();
    loop {
        let c = *chars.get(i).ok_or_else(|| err("unclosed string"))?;
        match c {
            '"' => break,
            '\\' => {
                let (c, next) = escape(chars, i + 1)?;
                text.push(c);
                i = next;
            }
            '$' if chars.get(i + 1) == Some(&'{') => {
                let mut depth = 0;
                let mut j = i + 1;
                loop {
                    match chars.get(j) {
                        Some('{') => depth += 1,
                        Some('}') => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        None => return Err(err("unclosed ${ in a string")),
                        _ => {}
                    }
                    j += 1;
                }
                if !text.is_empty() {
                    parts.push(StrPart::Text(std::mem::take(&mut text)));
                }
                parts.push(StrPart::Expr(parse(&chars[i + 2..j].iter().collect::<String>())?));
                i = j + 1;
            }
            '$' if chars.get(i + 1).is_some_and(|c| c.is_alphabetic() || *c == '_') => {
                let start = i + 1;
                let mut j = start;
                while chars.get(j).is_some_and(|c| c.is_alphanumeric() || *c == '_') {
                    j += 1;
                }
                if !text.is_empty() {
                    parts.push(StrPart::Text(std::mem::take(&mut text)));
                }
                parts.push(StrPart::Expr(Expr::Name(chars[start..j].iter().collect())));
                i = j;
            }
            _ => {
                text.push(c);
                i += 1;
            }
        }
    }
    if !text.is_empty() || parts.is_empty() {
        parts.push(StrPart::Text(text));
    }
    Ok((parts, i + 1))
}

struct Parser {
    toks: Vec<Tok>,
    at: usize,
}

/// Parses one expression.
pub fn parse(text: &str) -> Result<Expr, ParseError> {
    let mut p = Parser { toks: tokens(text)?, at: 0 };
    if p.toks.is_empty() {
        return Err(err("empty expression"));
    }
    let e = p.expr()?;
    match p.toks.get(p.at) {
        None => Ok(e),
        Some(t) => Err(err(format!("unexpected {}", describe(t)))),
    }
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Op(op) => format!("`{op}`"),
        Tok::Ident(name) => format!("`{name}`"),
        Tok::Num(_) => "number".into(),
        Tok::Str(_) => "string".into(),
    }
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at)
    }

    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(o)) if *o == op)
    }

    fn eat(&mut self, op: &str) -> bool {
        let found = self.is_op(op);
        if found {
            self.at += 1;
        }
        found
    }

    fn expect(&mut self, op: &str) -> Result<(), ParseError> {
        if self.eat(op) { Ok(()) } else { Err(err(format!("expected `{op}`"))) }
    }

    fn ident(&mut self) -> Result<String, ParseError> {
        match self.toks.get(self.at) {
            Some(Tok::Ident(name)) => {
                self.at += 1;
                Ok(name.clone())
            }
            Some(t) => Err(err(format!("expected a name, found {}", describe(t)))),
            None => Err(err("expected a name")),
        }
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(w)) if w == word)
    }

    fn expr(&mut self) -> Result<Expr, ParseError> {
        if self.is_word("if") {
            self.at += 1;
            self.expect("(")?;
            let cond = self.expr()?;
            self.expect(")")?;
            let then = self.expr()?;
            if !self.is_word("else") {
                return Err(err("`if` needs an `else` to be a value"));
            }
            self.at += 1;
            let otherwise = self.expr()?;
            return Ok(Expr::If { cond: Box::new(cond), then: Box::new(then), otherwise: Box::new(otherwise) });
        }
        self.or()
    }

    fn binary(
        &mut self,
        ops: &[(&str, BinOp)],
        next: fn(&mut Self) -> Result<Expr, ParseError>,
    ) -> Result<Expr, ParseError> {
        let mut left = next(self)?;
        'outer: loop {
            for (text, op) in ops {
                if self.eat(text) {
                    let right = next(self)?;
                    left = Expr::Binary { op: *op, left: Box::new(left), right: Box::new(right) };
                    continue 'outer;
                }
            }
            return Ok(left);
        }
    }

    fn or(&mut self) -> Result<Expr, ParseError> {
        self.binary(&[("||", BinOp::Or)], Self::and)
    }

    fn and(&mut self) -> Result<Expr, ParseError> {
        self.binary(&[("&&", BinOp::And)], Self::equality)
    }

    fn equality(&mut self) -> Result<Expr, ParseError> {
        self.binary(
            &[("===", BinOp::Same), ("!==", BinOp::NotSame), ("==", BinOp::Eq), ("!=", BinOp::Ne)],
            Self::comparison,
        )
    }

    fn comparison(&mut self) -> Result<Expr, ParseError> {
        self.binary(&[("<=", BinOp::Le), (">=", BinOp::Ge), ("<", BinOp::Lt), (">", BinOp::Gt)], Self::checks)
    }

    fn checks(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.elvis()?;
        loop {
            let negated = self.is_op("!in") || self.is_op("!is");
            if self.is_word("in") || self.is_op("!in") {
                self.at += 1;
                let range = self.elvis()?;
                left = Expr::In { item: Box::new(left), range: Box::new(range), negated };
            } else if self.is_word("is") || self.is_op("!is") {
                self.at += 1;
                let mut type_name = self.ident()?;
                while self.is_op(".") {
                    self.at += 1;
                    type_name = format!("{type_name}.{}", self.ident()?);
                }
                self.eat("?");
                left = Expr::Is { expr: Box::new(left), type_name, negated };
            } else {
                return Ok(left);
            }
        }
    }

    fn elvis(&mut self) -> Result<Expr, ParseError> {
        let left = self.range()?;
        if self.eat("?:") {
            let right = self.elvis()?;
            return Ok(Expr::Elvis(Box::new(left), Box::new(right)));
        }
        Ok(left)
    }

    fn range(&mut self) -> Result<Expr, ParseError> {
        let left = self.additive()?;
        if self.eat("..") {
            let right = self.additive()?;
            return Ok(Expr::Binary { op: BinOp::Range, left: Box::new(left), right: Box::new(right) });
        }
        if self.is_word("until") || self.is_word("downTo") || self.is_word("step") {
            return Err(err("infix functions are not evaluated: use `..`"));
        }
        Ok(left)
    }

    fn additive(&mut self) -> Result<Expr, ParseError> {
        self.binary(&[("+", BinOp::Add), ("-", BinOp::Sub)], Self::multiplicative)
    }

    fn multiplicative(&mut self) -> Result<Expr, ParseError> {
        self.binary(&[("*", BinOp::Mul), ("/", BinOp::Div), ("%", BinOp::Rem)], Self::prefix)
    }

    fn prefix(&mut self) -> Result<Expr, ParseError> {
        if self.eat("-") {
            return Ok(Expr::Neg(Box::new(self.prefix()?)));
        }
        if self.eat("+") {
            return self.prefix();
        }
        if self.eat("!") {
            return Ok(Expr::Not(Box::new(self.prefix()?)));
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.primary()?;
        loop {
            if self.is_op(".") || self.is_op("?.") {
                let safe = self.is_op("?.");
                self.at += 1;
                let name = self.ident()?;
                if self.is_op("(") || self.is_op("{") {
                    let (args, lambda) = self.call_args()?;
                    e = Expr::Call { target: Some(Box::new(e)), name, args, lambda, safe };
                } else {
                    e = Expr::Member { target: Box::new(e), name, safe };
                }
            } else if self.eat("[") {
                let index = self.expr()?;
                self.expect("]")?;
                e = Expr::Index { target: Box::new(e), index: Box::new(index) };
            } else if self.eat("!!") {
                e = Expr::NotNull(Box::new(e));
            } else {
                return Ok(e);
            }
        }
    }

    fn call_args(&mut self) -> Result<(Vec<Expr>, Option<Lambda>), ParseError> {
        let mut args = Vec::new();
        if self.eat("(") && !self.eat(")") {
            loop {
                if self.is_op("{") {
                    let lambda = self.lambda()?;
                    self.expect(")")?;
                    return Ok((args, Some(lambda)));
                }
                args.push(self.expr()?);
                if self.eat(")") {
                    break;
                }
                self.expect(",")?;
            }
        }
        let lambda = if self.is_op("{") { Some(self.lambda()?) } else { None };
        Ok((args, lambda))
    }

    fn lambda(&mut self) -> Result<Lambda, ParseError> {
        self.expect("{")?;
        let start = self.at;
        let mut params = Vec::new();
        // `{ a, b -> ... }`: names and commas up to an arrow; otherwise the body starts here.
        loop {
            match self.peek() {
                Some(Tok::Ident(name)) if name != "if" => {
                    params.push(name.clone());
                    self.at += 1;
                    if self.eat(",") {
                        continue;
                    }
                    if self.eat("->") {
                        break;
                    }
                }
                _ => {}
            }
            params.clear();
            self.at = start;
            break;
        }
        let body = self.expr()?;
        self.expect("}")?;
        Ok(Lambda { params, body: Box::new(body) })
    }

    fn primary(&mut self) -> Result<Expr, ParseError> {
        let tok = self.toks.get(self.at).cloned().ok_or_else(|| err("unexpected end of the expression"))?;
        self.at += 1;
        match tok {
            Tok::Num(lit) => Ok(Expr::Lit(lit)),
            Tok::Str(parts) => Ok(Expr::Str(parts)),
            Tok::Op("(") => {
                let e = self.expr()?;
                self.expect(")")?;
                Ok(e)
            }
            Tok::Ident(word) => match word.as_str() {
                "null" => Ok(Expr::Lit(Lit::Null)),
                "true" => Ok(Expr::Lit(Lit::Bool(true))),
                "false" => Ok(Expr::Lit(Lit::Bool(false))),
                "this" => Ok(Expr::This),
                _ if self.is_op("(") || (self.is_op("{") && is_lambda_function(&word)) => {
                    let (args, lambda) = self.call_args()?;
                    Ok(Expr::Call { target: None, name: word, args, lambda, safe: false })
                }
                _ => Ok(Expr::Name(word)),
            },
            Tok::Op(op) => Err(err(format!("unexpected `{op}`"))),
        }
    }
}

/// Top-level functions that take a trailing lambda: `run { }`, `with(x) { }`.
fn is_lambda_function(name: &str) -> bool {
    matches!(name, "run" | "with")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(n: &str) -> Box<Expr> {
        Box::new(Expr::Name(n.into()))
    }

    fn int(v: i64) -> Box<Expr> {
        Box::new(Expr::Lit(Lit::Int(v)))
    }

    #[test]
    fn a_lambda_call_on_a_collection() {
        let e = parse("list.map { it * 2 }").unwrap();
        let Expr::Call { target, name: f, args, lambda: Some(lambda), safe: false } = e else { panic!("{e:?}") };
        assert_eq!((target, f.as_str(), args.len()), (Some(name("list")), "map", 0));
        assert!(lambda.params.is_empty());
        assert_eq!(*lambda.body, Expr::Binary { op: BinOp::Mul, left: name("it"), right: int(2) });

        let e = parse("items.filter { x -> x.price > 10 }.sumOf { it.price }").unwrap();
        let Expr::Call { target: Some(inner), name: f, .. } = e else { panic!() };
        assert_eq!(f, "sumOf");
        let Expr::Call { lambda: Some(l), .. } = *inner else { panic!() };
        assert_eq!(l.params, ["x"]);
        assert!(parse("map.mapValues { (k, v) -> v }").is_err());
        assert!(matches!(parse("list.joinToString(\", \")").unwrap(), Expr::Call { args, .. } if args.len() == 1));
        assert!(
            matches!(parse("list.fold(0) { acc, x -> acc + x }").unwrap(), Expr::Call { args, lambda: Some(l), .. } if args.len() == 1 && l.params == ["acc", "x"])
        );
    }

    #[test]
    fn precedence_follows_kotlin() {
        assert_eq!(
            parse("a + b * c").unwrap(),
            Expr::Binary {
                op: BinOp::Add,
                left: name("a"),
                right: Box::new(Expr::Binary { op: BinOp::Mul, left: name("b"), right: name("c") }),
            }
        );
        let Expr::Binary { op: BinOp::Or, .. } = parse("a && b || !c").unwrap() else { panic!() };
        let Expr::Elvis(left, _) = parse("user?.name ?: \"none\"").unwrap() else { panic!() };
        assert_eq!(*left, Expr::Member { target: name("user"), name: "name".into(), safe: true });
        assert!(matches!(parse("x in 1..10").unwrap(), Expr::In { negated: false, .. }));
        assert!(matches!(parse("x !in list").unwrap(), Expr::In { negated: true, .. }));
        assert!(matches!(parse("x is String").unwrap(), Expr::Is { negated: false, .. }));
        assert!(matches!(parse("-a.size").unwrap(), Expr::Neg(_)));
        assert!(matches!(parse("map[\"k\"]!!.size").unwrap(), Expr::Member { .. }));
        assert!(matches!(parse("if (a > 1) a else 0").unwrap(), Expr::If { .. }));
    }

    #[test]
    fn literals_and_templates() {
        assert_eq!(parse("1_000L").unwrap(), Expr::Lit(Lit::Long(1000)));
        assert_eq!(parse("0xFF").unwrap(), Expr::Lit(Lit::Int(255)));
        assert_eq!(parse("0xFFFFFFFF").unwrap(), Expr::Lit(Lit::Long(0xFFFF_FFFF)), "does not fit an Int");
        assert_eq!(parse("2147483647").unwrap(), Expr::Lit(Lit::Int(i64::from(i32::MAX))));
        assert_eq!(parse("2147483648").unwrap(), Expr::Lit(Lit::Long(2_147_483_648)));
        assert_eq!(parse("2.5").unwrap(), Expr::Lit(Lit::Double(2.5)));
        assert_eq!(parse("'\\n'").unwrap(), Expr::Lit(Lit::Char('\n')));
        assert_eq!(
            parse("\"total $sum of ${items.size}\\n\"").unwrap(),
            Expr::Str(vec![
                StrPart::Text("total ".into()),
                StrPart::Expr(Expr::Name("sum".into())),
                StrPart::Text(" of ".into()),
                StrPart::Expr(Expr::Member { target: name("items"), name: "size".into(), safe: false }),
                StrPart::Text("\n".into()),
            ])
        );
        assert_eq!(parse("\"\"").unwrap(), Expr::Str(vec![StrPart::Text(String::new())]));
        assert!(matches!(parse("1.rangeTo(3)").unwrap(), Expr::Call { .. }), "a method on an int literal");
    }

    #[test]
    fn statements_and_assignments_are_refused() {
        for text in
            ["x = 1", "val y = 2", "a.b = c", "return 1", "", "a +", "(a", "x.", "while (true) 1", "'", "'a", "'\\"]
        {
            assert!(parse(text).is_err(), "{text:?}");
        }
        assert!(parse("a == b").is_ok() && parse("a != b").is_ok() && parse("a <= b").is_ok());
        assert!(parse("\"a = b\"").is_ok(), "an equals sign inside a string");
        assert!(parse("list.filter { it >= 2 }").is_ok());
    }
}
