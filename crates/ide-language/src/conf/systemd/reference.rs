//! The sections and keys systemd knows. Read from the text in the binary when a file is analysed, and dropped with the
//! last user of it.

use std::sync::{Arc, Mutex, PoisonError, Weak};

/// What a value is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Any,
    Bool,
    /// Yes, no, or another word of its own.
    Flag,
    /// Names of units, separated by spaces.
    Unit,
    Time,
    /// One of these words.
    Choice(&'static str),
    /// Still read, not to be used any more.
    Obsolete,
}

#[derive(Clone, Copy, Debug)]
pub struct Key {
    sections: &'static str,
    pub name: &'static str,
    pub kind: Kind,
    pub description: &'static str,
    page: &'static str,
}

impl Key {
    pub fn sections(&self) -> impl Iterator<Item = &'static str> {
        self.sections.split(',')
    }

    pub fn is_in(&self, section: &str) -> bool {
        self.sections().any(|s| s == section)
    }

    /// The manual's paragraph about it.
    pub fn link(&self) -> String {
        format!("https://www.freedesktop.org/software/systemd/man/latest/systemd.{}.html#{}=", self.page, self.name)
    }
}

#[derive(Debug)]
pub struct Reference {
    pub keys: Vec<Key>,
}

/// The kinds of unit files, with their sections besides `[Unit]` and `[Install]`.
pub(crate) const TYPES: &[(&str, &[&str])] = &[
    ("service", &["Service"]),
    ("socket", &["Socket"]),
    ("timer", &["Timer"]),
    ("path", &["Path"]),
    ("mount", &["Mount"]),
    ("automount", &["Automount"]),
    ("swap", &["Swap"]),
    ("slice", &["Slice"]),
    ("target", &[]),
];

impl Reference {
    pub fn get() -> Arc<Self> {
        static SHARED: Mutex<Weak<Reference>> = Mutex::new(Weak::new());
        let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(reference) = shared.upgrade() {
            return reference;
        }
        let reference = Arc::new(Self::read(include_str!("reference.tsv")));
        *shared = Arc::downgrade(&reference);
        reference
    }

    fn read(table: &'static str) -> Self {
        let keys = table.lines().filter(|l| !l.starts_with('#')).filter_map(|line| {
            let mut fields = line.split('\t');
            let (sections, name) = (fields.next()?, fields.next()?);
            let kind = match fields.next()? {
                "-" => Kind::Any,
                "bool" => Kind::Bool,
                "flag" => Kind::Flag,
                "unit" => Kind::Unit,
                "time" => Kind::Time,
                "obsolete" => Kind::Obsolete,
                words => Kind::Choice(words),
            };
            Some(Key { sections, name, kind, description: fields.next()?, page: fields.next()? })
        });
        Self { keys: keys.collect() }
    }

    pub fn key(&self, section: &str, name: &str) -> Option<&Key> {
        self.keys.iter().find(|k| k.name == name && k.is_in(section))
    }
}
