//! Names that SQLAlchemy and SQLModel read from strings: the table and column of `ForeignKey("users.id")`, the class
//! of `relationship("User")`, and where the models declare them. Read from the text: for a server they are strings.

use regex_lite::Regex;
use std::ops::Range;
use std::sync::LazyLock;

/// What a string names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlchemyName {
    /// `users.id`; a schema before the table is left out.
    Column {
        table: String,
        column: String,
    },
    Class(String),
}

impl AlchemyName {
    /// The word a file that declares it has.
    pub fn word(&self) -> &str {
        match self {
            Self::Column { table, .. } => table,
            Self::Class(name) => name,
        }
    }
}

/// The name in the string at the byte `at` of `text`, and the bytes of the string without its quotes.
pub fn alchemy_name_at(text: &str, at: usize) -> Option<(AlchemyName, Range<usize>)> {
    static COLUMN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\b(?:ForeignKey\(\s*(?:column\s*=\s*)?|foreign_key\s*=\s*)["']([\w.]+)["']"#)
            .expect("a valid pattern")
    });
    static CLASS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\b(?:relationship|Relationship|backref)\(\s*(?:argument\s*=\s*)?["']([\w.]+)["']"#)
            .expect("a valid pattern")
    });
    if !["ForeignKey(", "foreign_key", "elationship("].iter().any(|word| text.contains(word)) {
        return None;
    }
    // The string may stand on the line below the call.
    let start = text.get(..at)?.rmatch_indices('\n').nth(2).map_or(0, |(i, _)| i);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    let near = &text[start..end];
    let here = |regex: &Regex| {
        let found = regex.captures_iter(near).filter_map(|m| m.get(1));
        found.map(|m| start + m.start()..start + m.end()).find(|r| r.start <= at && at <= r.end)
    };
    if let Some(range) = here(&COLUMN) {
        let mut parts = text[range.clone()].rsplit('.');
        let (column, table) = (parts.next()?.to_owned(), parts.next()?.to_owned());
        return Some((AlchemyName::Column { table, column }, range));
    }
    let range = here(&CLASS)?;
    let name = text[range.clone()].rsplit('.').next()?.to_owned();
    Some((AlchemyName::Class(name), range))
}

/// The body of the class whose `class` is at `at`: the lines below it that are deeper.
fn body(text: &str, at: usize) -> Range<usize> {
    let indent = |line: &str| line.len() - line.trim_start().len();
    let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let own = indent(&text[line..]);
    let start = text[at..].find('\n').map_or(text.len(), |i| at + i + 1);
    let mut end = start;
    for line in text[start..].split_inclusive('\n') {
        if !line.trim().is_empty() && indent(line) <= own {
            break;
        }
        end += line.len();
    }
    start..end
}

/// Where `text` declares `name`: the column of the model or the `Table` of that name, or the class.
pub fn alchemy_declarations(text: &str, name: &AlchemyName) -> Vec<Range<usize>> {
    static CLASS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^[ \t]*class[ \t]+(\w+)[ \t]*[(:]").expect("a valid pattern"));
    static TABLE_NAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?m)^[ \t]+__tablename__(?:\s*:[^=\n]+)?\s*=\s*["'](\w+)["']"#).expect("a valid pattern")
    });
    static TABLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\bTable\(\s*["'](\w+)["']"#).expect("a valid pattern"));
    static FIELD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^[ \t]+(\w+)[ \t]*[:=]").expect("a valid pattern"));
    static COLUMN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\b(?:Column|mapped_column)\(\s*["'](\w+)["']"#).expect("a valid pattern"));
    let shifted = |range: Range<usize>, by: usize| range.start + by..range.end + by;
    let classes = CLASS.captures_iter(text).filter_map(|m| m.get(1));
    let mut found = Vec::new();
    match name {
        AlchemyName::Class(name) => found.extend(classes.filter(|m| m.as_str() == name).map(|m| m.range())),
        AlchemyName::Column { table, column } => {
            for class in classes {
                let body = body(text, class.start());
                let inside = &text[body.clone()];
                let declared = TABLE_NAME.captures(inside).and_then(|m| m.get(1));
                // SQLModel names a table after its class.
                let of_model = || class.as_str().eq_ignore_ascii_case(table) && text.contains("table=True");
                if declared.as_ref().map_or_else(of_model, |m| m.as_str() == table) {
                    let named = COLUMN.captures_iter(inside).filter_map(|m| m.get(1)).find(|m| m.as_str() == column);
                    let field = FIELD.captures_iter(inside).filter_map(|m| m.get(1)).find(|m| m.as_str() == column);
                    let place = named.or(field).or(declared).map(|m| shifted(m.range(), body.start));
                    found.push(place.unwrap_or_else(|| class.range()));
                }
            }
            for own in TABLE.captures_iter(text).filter_map(|m| m.get(1)).filter(|m| m.as_str() == table) {
                let inside = &text[own.end()..];
                let columns = COLUMN.captures_iter(inside).filter_map(|m| m.get(1));
                // The columns up to the next table.
                let next = TABLE.find(inside).map_or(inside.len(), |m| m.start());
                let column = columns.take_while(|m| m.start() < next).find(|m| m.as_str() == column);
                found.push(column.map_or_else(|| own.range(), |m| shifted(m.range(), own.end())));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODELS: &str = r#"from sqlalchemy import Column, ForeignKey, Table

class User(Base):
    __tablename__ = "users"

    id: Mapped[int] = mapped_column(primary_key=True)
    mail = mapped_column("email", String)
    posts: Mapped[list["Post"]] = relationship(back_populates="author")


class Post(Base):
    __tablename__ = "posts"
    author_id = Column(ForeignKey("users.id"))
    author = relationship(
        "User", back_populates="posts")


tags = Table("tags", metadata, Column("id", Integer), Column("name", String))
links = Table("links", metadata, Column("tag_id", ForeignKey("app.tags.name")))
"#;

    fn leads(mark: &str) -> Vec<&'static str> {
        let at = MODELS.find(mark).expect(mark) + mark.len();
        let (name, _) = alchemy_name_at(MODELS, at).expect(mark);
        let line = |r: Range<usize>| {
            let start = MODELS[..r.start].rfind('\n').map_or(0, |i| i + 1);
            MODELS[start..].lines().next().unwrap_or_default().trim()
        };
        alchemy_declarations(MODELS, &name).into_iter().map(line).collect()
    }

    #[test]
    fn strings_lead_to_the_columns_and_classes_they_name() {
        assert_eq!(leads("ForeignKey(\"users."), ["id: Mapped[int] = mapped_column(primary_key=True)"]);
        assert_eq!(leads("relationship(\n        \"Us"), ["class User(Base):"]);
        assert_eq!(
            leads("ForeignKey(\"app.tags.na"),
            ["tags = Table(\"tags\", metadata, Column(\"id\", Integer), Column(\"name\", String))"]
        );
        let renamed = AlchemyName::Column { table: "users".into(), column: "email".into() };
        let found = alchemy_declarations(MODELS, &renamed);
        assert_eq!(found.iter().map(|r| &MODELS[r.clone()]).collect::<Vec<_>>(), ["email"]);
    }

    #[test]
    fn sqlmodel_names_a_table_after_its_class_and_other_strings_name_nothing() {
        let text = "class Hero(SQLModel, table=True):\n    id: int = Field(primary_key=True)\n\nclass Team(SQLModel, table=True):\n    hero_id: int = Field(foreign_key=\"hero.id\")\n";
        let (name, range) = alchemy_name_at(text, text.find("hero.id").unwrap()).unwrap();
        assert_eq!(&text[range], "hero.id");
        let found = alchemy_declarations(text, &name);
        assert_eq!(found.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>(), ["id"]);
        assert!(alchemy_name_at(MODELS, MODELS.find("email").unwrap()).is_none());
    }
}
