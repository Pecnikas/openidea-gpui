//! What a registry says of a package, for the hover of a manifest: a sentence, the latest version, the license.
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct About {
    pub name: String,
    pub summary: String,
    pub latest: String,
    pub license: String,
    pub home: String,
}

/// A longer summary is a page of its own.
const MAX_SUMMARY: usize = 300;

fn string(value: &Value, way: &str) -> String {
    value.pointer(way).and_then(Value::as_str).unwrap_or_default().trim().to_owned()
}

/// A name of a license; some packages have its whole text there.
fn license(written: String) -> String {
    let first = written.lines().next().unwrap_or_default().trim();
    if first.chars().count() > 60 { String::new() } else { first.to_owned() }
}

impl About {
    /// The answer of registry.npmjs.org to `/<name>/latest`.
    pub fn npm(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        // Old packages have an object there.
        let license_of = [string(&value, "/license"), string(&value, "/license/type")];
        Some(Self {
            name: Some(string(&value, "/name")).filter(|name| !name.is_empty())?,
            summary: string(&value, "/description"),
            latest: string(&value, "/version"),
            license: license(license_of.into_iter().find(|l| !l.is_empty()).unwrap_or_default()),
            home: string(&value, "/homepage"),
        })
    }

    /// The answer of crates.io to `/api/v1/crates/<name>`.
    pub fn crates_io(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        let latest = [string(&value, "/crate/max_stable_version"), string(&value, "/crate/max_version")];
        let latest = latest.into_iter().find(|v| !v.is_empty()).unwrap_or_default();
        let versions = value.get("versions").and_then(Value::as_array).into_iter().flatten();
        let of_latest = versions.into_iter().find(|v| v.get("num").and_then(Value::as_str) == Some(&latest));
        let home = [string(&value, "/crate/homepage"), string(&value, "/crate/repository")];
        Some(Self {
            name: Some(string(&value, "/crate/name")).filter(|name| !name.is_empty())?,
            summary: string(&value, "/crate/description"),
            license: license(of_latest.map(|v| string(v, "/license")).unwrap_or_default()),
            latest,
            home: home.into_iter().find(|url| !url.is_empty()).unwrap_or_default(),
        })
    }

    /// The answer of pypi.org to `/pypi/<name>/json`.
    pub fn pypi(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        let classifiers = value.pointer("/info/classifiers").and_then(Value::as_array).into_iter().flatten();
        let classified = classifiers.filter_map(Value::as_str).find(|c| c.starts_with("License ::"));
        let classified = classified.and_then(|c| c.rsplit(" :: ").next()).unwrap_or_default().to_owned();
        let licenses =
            [license(string(&value, "/info/license_expression")), license(string(&value, "/info/license")), classified];
        let home = [string(&value, "/info/home_page"), string(&value, "/info/project_urls/Homepage")];
        Some(Self {
            name: Some(string(&value, "/info/name")).filter(|name| !name.is_empty())?,
            summary: string(&value, "/info/summary"),
            latest: string(&value, "/info/version"),
            license: licenses.into_iter().find(|l| !l.is_empty()).unwrap_or_default(),
            home: home.into_iter().find(|url| !url.is_empty()).unwrap_or_default(),
        })
    }

    /// As the cache of versions keeps it.
    pub fn to_rows(&self) -> Vec<String> {
        [&self.name, &self.summary, &self.latest, &self.license, &self.home].map(Clone::clone).into()
    }

    pub fn from_rows(rows: Vec<String>) -> Option<Self> {
        let [name, summary, latest, license, home] = <[String; 5]>::try_from(rows).ok()?;
        Some(Self { name, summary, latest, license, home })
    }

    /// The hover. What the registry answers was written by anybody: it is shown as text, without markup of its own.
    pub fn markdown(&self, page: &str) -> String {
        let mut out = format!("**{}**", plain(&self.name));
        if !self.summary.is_empty() {
            let mut summary: String = self.summary.chars().take(MAX_SUMMARY).collect();
            if summary.len() < self.summary.len() {
                summary.push('…');
            }
            out += &format!("\n\n{}", plain(&summary));
        }
        for (label, value) in [("Latest version", &self.latest), ("License", &self.license)] {
            if !value.is_empty() {
                out += &format!("\n\n{label}: {}", plain(value));
            }
        }
        let safe = |url: &str| {
            url.starts_with("https://") && !url.contains(|c: char| c.is_whitespace() || "()<>\"".contains(c))
        };
        let links: Vec<String> = [("Package", page), ("Homepage", &self.home)]
            .into_iter()
            .filter(|(_, url)| safe(url))
            .map(|(label, url)| format!("[{label}]({url})"))
            .collect();
        if !links.is_empty() {
            out += &format!("\n\n{}", links.join(" · "));
        }
        out
    }
}

fn plain(text: &str) -> String {
    let mut out = String::new();
    for c in text.split_whitespace().collect::<Vec<_>>().join(" ").chars() {
        if c.is_ascii_punctuation()
            && !matches!(c, '.' | ',' | '-' | '/' | ':' | ';' | '\'' | '"' | '(' | ')' | '%' | '?')
        {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_of_the_registries() {
        let npm = About::npm(r#"{"name":"react","version":"19.1.0","description":"A library","license":{"type":"MIT"},"homepage":"https://react.dev/"}"#).unwrap();
        assert_eq!(
            (npm.latest.as_str(), npm.license.as_str(), npm.home.as_str()),
            ("19.1.0", "MIT", "https://react.dev/")
        );
        let text = r#"{"crate":{"name":"log","max_stable_version":"0.4.2","max_version":"0.5.0-a","description":"Logs\n","homepage":null,"repository":"https://a.b/log"},"versions":[{"num":"0.5.0-a","license":"X"},{"num":"0.4.2","license":"MIT OR Apache-2.0"}]}"#;
        let log = About::crates_io(text).unwrap();
        assert_eq!(
            (log.latest.as_str(), log.license.as_str(), log.home.as_str()),
            ("0.4.2", "MIT OR Apache-2.0", "https://a.b/log")
        );
        let text = r#"{"info":{"name":"flask","version":"3.1.0","summary":"Веб","license":"","classifiers":["License :: OSI Approved :: BSD License"],"project_urls":null}}"#;
        let flask = About::pypi(text).unwrap();
        assert_eq!((flask.summary.as_str(), flask.license.as_str()), ("Веб", "BSD License"));
        assert_eq!(About::from_rows(flask.to_rows()), Some(flask));
        assert!(About::npm("[]").is_none() && About::npm("{").is_none() && About::from_rows(Vec::new()).is_none());
    }

    #[test]
    fn a_description_brings_no_markup() {
        let about = About {
            name: "a".into(),
            summary: format!("![x](https://a.b/i.png)\n# <b>{}", "я".repeat(400)),
            latest: "1.0".into(),
            home: "javascript:alert(1)".into(),
            ..About::default()
        };
        let shown = about.markdown("https://crates.io/crates/a");
        assert!(shown.contains("\\!\\[x\\](https") && shown.contains("\\# \\<b\\>") && shown.contains('…'), "{shown}");
        assert!(shown.ends_with("[Package](https://crates.io/crates/a)") && !shown.contains("javascript"), "{shown}");
        assert!(!shown.contains("License"));
    }
}
