//! Kotlin's part in Java requests: its usages, callers and renames.

use crate::*;

/// Where `name` stands as a whole word in the Kotlin files below `root` (outside build output): path, 0-based line,
/// UTF-16 column and length.
fn kotlin_mentions(
    root: &Path,
    name: &str,
    open: &std::collections::HashMap<PathBuf, Arc<DocText>>,
) -> Vec<(PathBuf, u32, u32, u32)> {
    fn walk(
        dir: &Path,
        name: &str,
        open: &std::collections::HashMap<PathBuf, Arc<DocText>>,
        out: &mut Vec<(PathBuf, u32, u32, u32)>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let file = entry.file_name();
            let file = file.to_string_lossy();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                if !(file.starts_with('.') || matches!(&*file, "build" | "target" | "node_modules" | "out")) {
                    walk(&path, name, open, out);
                }
            } else if file.ends_with(".kt")
                && let Some(text) =
                    open.get(&path).map(|t| t.as_str().to_owned()).or_else(|| std::fs::read_to_string(&path).ok())
            {
                for (line, content) in text.lines().enumerate() {
                    for (at, _) in content.match_indices(name) {
                        let word = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
                        if word(content[..at].chars().next_back()) && word(content[at + name.len()..].chars().next()) {
                            let col = content[..at].encode_utf16().count() as u32;
                            out.push((path.clone(), line as u32, col, name.encode_utf16().count() as u32));
                        }
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(root, name, open, &mut out);
    out
}

const KOTLIN_MENTION_LIMIT: usize = 200;

impl LspManager {
    /// Usages of the Java declaration at `pos` in Kotlin sources, which jdtls sees only as class files: the Kotlin
    /// files that mention its name are asked (kotlin-lsp, when it already runs) where that name goes to.
    async fn kotlin_target(&self, java: &Path, wait: Duration) -> Option<Target> {
        let server = self
            .servers
            .lock()
            .iter()
            .find(|s| s.name == kotlin_lsp::KOTLIN_LSP && java.starts_with(&s.root) && !s.gave_up())
            .cloned()?;
        if wait > KOTLIN_PEER_WAIT {
            self.ensure_started(&server);
        }
        let run = server.wait_ready(wait).await?;
        if !run.caps.read().has("definitionProvider") {
            return None;
        }
        Some(Target { server, run, doc_caps: None })
    }

    /// Open Kotlin buffers: what the editor shows, which the scan and its edits must be made against.
    pub(crate) fn open_kotlin(&self) -> std::collections::HashMap<PathBuf, (Arc<DocText>, i32)> {
        self.docs
            .lock()
            .values()
            .filter(|d| d.path.extension().is_some_and(|e| e == "kt" || e == "kts"))
            .map(|d| (d.path.clone(), (d.text.clone(), d.version)))
            .collect()
    }

    /// Usages of the Java declaration at `pos` in Kotlin sources.
    pub(crate) async fn kotlin_usages(&self, snap: &DocSnap, pos: Pos, cancel: &CancellationToken) -> KotlinScan {
        let Some(name) = library_source::identifier_at(snap.text.line(pos.line as usize), pos.col).map(str::to_owned)
        else {
            return KotlinScan::default();
        };
        self.kotlin_usages_of(&snap.path, pos.line, &name, KOTLIN_PEER_WAIT, cancel).await
    }

    /// Usages of the Java declaration of `name` on `line` of `java` in Kotlin sources, which jdtls sees only as
    /// class files: the Kotlin files that mention the name are asked (kotlin-lsp) where it goes to. What could not be
    /// asked (kotlin-lsp not ready, too many mentions, an answer missing) is reported in `incomplete`.
    pub(crate) async fn kotlin_usages_of(
        &self,
        java: &Path,
        line: u32,
        name: &str,
        wait: Duration,
        cancel: &CancellationToken,
    ) -> KotlinScan {
        if java.extension().is_none_or(|e| e != "java") {
            return KotlinScan::default();
        }
        let Some(root) = self
            .servers
            .lock()
            .iter()
            .filter(|s| java.starts_with(&s.root))
            .map(|s| s.root.clone())
            .min_by_key(|r| r.components().count())
        else {
            return KotlinScan::default();
        };
        let open = self.open_kotlin();
        let word = name.to_owned();
        let texts = open.iter().map(|(p, (t, _))| (p.clone(), t.clone())).collect();
        let mentions =
            tokio::task::spawn_blocking(move || kotlin_mentions(&root, &word, &texts)).await.unwrap_or_default();
        let mut scan =
            KotlinScan { versions: open.iter().map(|(p, (_, v))| (p.clone(), *v)).collect(), ..KotlinScan::default() };
        if mentions.is_empty() {
            return scan;
        }
        let Some(t) = self.kotlin_target(java, wait).await else {
            scan.incomplete = Some(ReferencesIncomplete::Indexing);
            return scan;
        };
        if mentions.len() > KOTLIN_MENTION_LIMIT {
            scan.incomplete = Some(ReferencesIncomplete::TooManyFiles);
        }
        for (path, at_line, col, len) in mentions.into_iter().take(KOTLIN_MENTION_LIMIT) {
            if cancel.is_cancelled() {
                break;
            }
            let params = json!({
                "textDocument": { "uri": crate::protocol::uri::path_to_uri_string(&path) },
                "position": { "line": at_line, "character": col },
            });
            let answer: IdeResult<Option<Value>> =
                self.call(&t, "textDocument/definition", params, Some(cancel), DEFAULT_TIMEOUT).await;
            let Ok(Some(answer)) = answer else {
                scan.incomplete = scan.incomplete.or(Some(ReferencesIncomplete::ServerFailed));
                continue;
            };
            let targets: Vec<lsp::Location> = match answer {
                Value::Array(items) => items
                    .into_iter()
                    .filter_map(|i| {
                        serde_json::from_value::<lsp::Location>(i.clone()).ok().or_else(|| {
                            let link: lsp::LocationLink = serde_json::from_value(i).ok()?;
                            Some(lsp::Location { uri: link.target_uri, range: link.target_range })
                        })
                    })
                    .collect(),
                other => serde_json::from_value::<lsp::Location>(other).ok().into_iter().collect(),
            };
            let hits = targets.iter().any(|d| {
                crate::protocol::uri::uri_to_path(d.uri.as_str()).is_some_and(|p| p == java)
                    && d.range.start.line <= line
                    && line <= d.range.end.line
            });
            if hits {
                scan.locations.push(Location {
                    path: path.into(),
                    range: Range { start: Pos::new(at_line, col), end: Pos::new(at_line, col + len) },
                    uri: None,
                });
            }
        }
        scan
    }

    /// The Kotlin declarations that call the Java method `name` declared on `line` of `java`, with their call sites.
    pub(crate) async fn kotlin_callers(
        &self,
        java: &Path,
        line: u32,
        name: &str,
        cancel: &CancellationToken,
    ) -> (Vec<HierarchyItem>, Option<ReferencesIncomplete>) {
        let scan = self.kotlin_usages_of(java, line, name, KOTLIN_PEER_WAIT, cancel).await;
        let Some(t) = self.kotlin_target(java, KOTLIN_PEER_WAIT).await else { return (Vec::new(), scan.incomplete) };
        let open = self.open_kotlin();
        let mut by_file = std::collections::BTreeMap::<PathBuf, Vec<ide_core::Range>>::new();
        for usage in scan.locations {
            by_file.entry(usage.path.to_path_buf()).or_default().push(usage.range);
        }
        let mut callers = Vec::new();
        for (path, calls) in by_file {
            let text = match open.get(&path) {
                Some((text, _)) => text.clone(),
                None => match tokio::fs::read_to_string(&path).await {
                    Ok(text) => Arc::new(DocText::new(&text)),
                    Err(_) => continue,
                },
            };
            callers.extend(self.go_callers_in(&t, &path, &text, &calls, cancel).await);
        }
        (callers, scan.incomplete)
    }

    /// The Java declaration the name at `pos` stands for: file, line and name.
    pub(crate) async fn java_declaration(
        &self,
        snap: &DocSnap,
        t: &Target,
        pos: Pos,
        cancel: &CancellationToken,
    ) -> Option<(PathBuf, u32, String)> {
        let name = library_source::identifier_at(snap.text.line(pos.line as usize), pos.col)?.to_owned();
        let found = self
            .goto_in(snap, std::slice::from_ref(t), "textDocument/definition", pos, Some(cancel), None)
            .await
            .ok()?;
        let at = found.into_iter().find(|l| l.uri.is_none())?;
        Some((at.path.to_path_buf(), at.range.start.line, name))
    }

    /// Edits renaming the Kotlin uses of a Java declaration, and what could not be checked.
    pub(crate) async fn kotlin_rename_edits(
        &self,
        snap: &DocSnap,
        t: &Target,
        pos: Pos,
        new_name: &str,
        cancel: &CancellationToken,
    ) -> (Vec<ide_core::FileEdit>, Option<ReferencesIncomplete>) {
        let Some((java, line, old)) = self.java_declaration(snap, t, pos, cancel).await else {
            return (Vec::new(), None);
        };
        if old == new_name {
            return (Vec::new(), None);
        }
        let scan = self.kotlin_usages_of(&java, line, &old, KOTLIN_REFACTOR_WAIT, cancel).await;
        let mut by_file = std::collections::BTreeMap::<PathBuf, Vec<ide_core::TextEdit>>::new();
        for usage in &scan.locations {
            by_file
                .entry(usage.path.to_path_buf())
                .or_default()
                .push(ide_core::TextEdit { range: usage.range, new_text: new_name.to_owned() });
        }
        let edits = by_file
            .into_iter()
            .map(|(path, edits)| {
                let version = scan.versions.get(&path).copied();
                ide_core::FileEdit::Edit { path: path.into(), edits, version }
            })
            .collect();
        (edits, scan.incomplete)
    }
}

#[cfg(test)]
mod kotlin_mention_tests {
    use super::*;

    #[test]
    fn an_open_buffer_is_scanned_instead_of_the_file_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("A.kt");
        std::fs::write(&file, "fun a() = taxFor()\n").unwrap();
        let open =
            std::collections::HashMap::from([(file.clone(), Arc::new(DocText::new("// x\nfun a() = taxFor()\n")))]);
        let found = kotlin_mentions(dir.path(), "taxFor", &open);
        assert_eq!(found, vec![(file, 1, 10, 6)]);
    }
}
