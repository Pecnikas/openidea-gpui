//! Reading files in the right encoding.

use super::Documents;
use crate::documents::state::{absolute, configured_fallback};
use crate::settings::editorconfig::EditorConfigProps;
use crate::settings::file_defaults::{EncodingSource, FileDefaults};
use ide_core::IdeResult;
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl Documents {
    /// Source encodings of the Maven modules (see [`FileDefaults::pom_encodings`]), from the build model.
    /// The build model is read after the window restored its editors, so open files below a folder
    /// whose encoding changed are decoded again (see [`Documents::reload_encodings_under`]).
    pub fn set_pom_encodings(&self, encodings: Vec<(PathBuf, String)>) {
        let changed: Vec<PathBuf> = {
            let mut defaults = self.defaults.write();
            let defaults = Arc::make_mut(&mut defaults);
            let mut changed: Vec<PathBuf> = defaults
                .pom_encodings
                .iter()
                .chain(&encodings)
                .filter(|entry| !(defaults.pom_encodings.contains(entry) && encodings.contains(entry)))
                .map(|(dir, _)| dir.clone())
                .collect();
            changed.dedup();
            defaults.pom_encodings = encodings;
            changed
        };
        // An open that read the old encodings registers its document first, so the pass below finds it.
        let _operation = self.operations.lock();
        self.reload_encodings_under(&changed);
    }

    /// Reads clean files below `folders` again when the encoding configured for them is no longer
    /// the one they were decoded with. Files with unsaved changes or an encoding the user chose
    /// keep theirs.
    pub fn reload_encodings_under(&self, folders: &[PathBuf]) {
        if folders.is_empty() {
            return;
        }
        for id in self.open_documents() {
            let result = self.with_doc(id, |st| {
                let path = absolute(&st.path);
                if st.dirty
                    || st.uri.is_some()
                    || st.binary
                    || st.encoding_chosen
                    || !folders.iter().any(|dir| path.starts_with(dir))
                {
                    return Ok(());
                }
                let defaults = self.file_defaults();
                let loaded = Self::load_with_defaults(&st.path, &defaults, st.editorconfig.as_ref())?.0;
                if loaded.binary || loaded.encoding == st.encoding {
                    return Ok(());
                }
                let before = Self::encoding_state(st);
                st.encoding = loaded.encoding;
                st.has_bom = loaded.has_bom;
                self.replace_locked(id, st, &loaded.text)?;
                st.synced(loaded.mtime_ms, loaded.source_bytes);
                self.announce_encoding(id, st, before);
                Ok(())
            });
            if let Err(e) = result {
                tracing::warn!("reload encoding {id}: {e}");
            }
        }
    }

    /// Re-decode only clean properties buffers after the conversion setting changes.
    /// Runs on the host's blocking pool; dirty documents retain their current codec.
    pub fn reload_properties(&self) {
        for id in self.open_documents() {
            let result = self.with_doc(id, |st| {
                let defaults = self.file_defaults();
                let enabled = defaults.native_to_ascii_for(&st.path);
                if st.dirty || st.uri.is_some() || st.binary || enabled == st.native_to_ascii {
                    return Ok(());
                }
                let loaded = Self::load_as(&st.path, &st.encoding, enabled)?;
                self.replace_locked(id, st, &loaded.text)?;
                st.reread(&loaded.text, false);
                st.native_to_ascii = enabled;
                st.synced(loaded.mtime_ms, loaded.source_bytes);
                Ok(())
            });
            if let Err(e) = result {
                tracing::warn!("reload properties {id}: {e}");
            }
        }
    }

    pub(super) fn load_as(path: &Path, encoding: &str, native_to_ascii: bool) -> IdeResult<ide_vfs::LoadedText> {
        let mut loaded = if native_to_ascii {
            let detected = ide_vfs::load_text(path)?;
            // Converted files are ASCII even when the selected source charset is UTF-16.
            if detected.text.is_ascii() && !detected.binary && detected.encoding == "utf-8" {
                detected
            } else {
                ide_vfs::load_text_as(path, encoding)?
            }
        } else {
            ide_vfs::load_text_as(path, encoding)?
        };
        if native_to_ascii {
            loaded.text = ide_vfs::decode_properties_escapes(&loaded.text);
        }
        Ok(loaded)
    }

    /// Closed-file readers use the same decoding as document opening.
    pub fn load_file(&self, path: &Path) -> IdeResult<ide_vfs::LoadedText> {
        let defaults = self.file_defaults();
        Ok(Self::load_with_defaults(path, &defaults, self.editorconfig_for(path, &defaults).as_ref())?.0)
    }

    /// Encoding of `bytes`, a revision of `path`, with the same rules as opening the file.
    pub fn detect_encoding(&self, path: &Path, bytes: &[u8]) -> &'static encoding_rs::Encoding {
        let defaults = self.file_defaults();
        let editorconfig = self.editorconfig_for(path, &defaults);
        let configured = defaults.configured_encoding_for(&absolute(path));
        if configured.source == EncodingSource::File
            && let Some(enc) = encoding_rs::Encoding::for_label(configured.label.as_bytes())
            && !enc.decode_with_bom_removal(bytes).0.contains(char::REPLACEMENT_CHARACTER)
        {
            return enc;
        }
        ide_vfs::detect_encoding(bytes, configured_fallback(&defaults, path, editorconfig.as_ref()))
    }

    pub(super) fn editorconfig_for(&self, path: &Path, defaults: &FileDefaults) -> Option<EditorConfigProps> {
        if !defaults.editorconfig || ide_vfs::is_archive_path(path) {
            return None;
        }
        self.editorconfig.resolve(&absolute(path))
    }

    /// The whole lines in the first `max_bytes` of a file, decoded as opening it would, and whether there is more of it.
    /// `None`: it is binary. For files too long to be held whole.
    pub fn load_first_lines(&self, path: &Path, max_bytes: u64) -> IdeResult<Option<(String, bool)>> {
        use std::io::Read;
        let file = std::fs::File::open(path)?;
        let more = file.metadata()?.len() > max_bytes;
        let mut bytes = Vec::new();
        file.take(max_bytes).read_to_end(&mut bytes)?;
        if ide_vfs::looks_binary(&bytes) {
            return Ok(None);
        }
        // Not within a character, which would tell another encoding.
        let whole = |end: Option<usize>| end.map_or(0, |i| i + 1);
        if more {
            let end = whole(bytes.iter().rposition(|b| *b == b'\n'));
            // The other half of a line break in little-endian UTF-16.
            bytes.truncate(end + usize::from(end > 0 && bytes.get(end) == Some(&0)));
        }
        let encoding = self.detect_encoding(path, &bytes);
        let mut text = encoding.decode_with_bom_removal(&bytes).0.into_owned();
        drop(bytes);
        if more {
            // In UTF-16 that byte is half a character, perhaps of another one.
            text.truncate(whole(text.rfind('\n')));
        }
        Ok(Some((text, more)))
    }

    /// Fallback encoding for closed-file search; ASCII relabelling does not affect its text.
    pub fn configured_encoding_for(&self, path: &Path) -> Option<String> {
        let defaults = self.file_defaults();
        let editorconfig = self.editorconfig_for(path, &defaults);
        let configured = defaults.configured_encoding_for(&absolute(path));
        if configured.source == EncodingSource::File {
            return Some(configured.label.to_owned());
        }
        configured_fallback(&defaults, path, editorconfig.as_ref()).map(|f| f.encoding.to_owned())
    }

    /// Bounded closed-file snapshots use the same project defaults as open documents.
    pub fn load_file_bounded(&self, path: &Path, max_bytes: usize) -> IdeResult<ide_vfs::LoadedText> {
        let defaults = self.file_defaults();
        let editorconfig = self.editorconfig_for(path, &defaults);
        let mut loaded =
            ide_vfs::load_text_bounded(path, configured_fallback(&defaults, path, editorconfig.as_ref()), max_bytes)?;
        if !loaded.binary && defaults.native_to_ascii_for(path) {
            loaded.text = ide_vfs::decode_properties_escapes(&loaded.text);
        }
        Ok(loaded.with_code_insight_limit(defaults.max_code_insight_bytes))
    }

    pub fn load_file_as(&self, path: &Path, encoding: &str, native_to_ascii: bool) -> IdeResult<ide_vfs::LoadedText> {
        Self::load_as(path, encoding, native_to_ascii)
            .map(|loaded| loaded.with_code_insight_limit(self.max_code_insight_bytes()))
    }

    /// Loads `path` as the settings say. `true`: decoded in the encoding chosen for this
    /// very file, as "Reload with Encoding" does, instead of detecting it.
    pub(super) fn load_with_defaults(
        path: &Path,
        defaults: &FileDefaults,
        editorconfig: Option<&EditorConfigProps>,
    ) -> IdeResult<(ide_vfs::LoadedText, bool)> {
        let path_abs = absolute(path);
        let configured = defaults.configured_encoding_for(&path_abs);
        if configured.source == EncodingSource::File {
            let loaded = Self::load_as(path, configured.label, defaults.native_to_ascii_for(path))?
                .with_code_insight_limit(defaults.max_code_insight_bytes);
            // The bytes are not text in that encoding (the file changed outside the IDE):
            // open it as if nothing was chosen, rather than show and save broken characters.
            // A single-byte encoding decodes any bytes, so this only catches the others.
            if !loaded.text.contains(char::REPLACEMENT_CHARACTER) {
                return Ok((loaded, true));
            }
        }
        let fallback = configured_fallback(defaults, path, editorconfig);
        let mut loaded = ide_vfs::load_text_with_fallback(path, fallback)?;
        if !loaded.binary && defaults.native_to_ascii_for(path) {
            loaded.text = ide_vfs::decode_properties_escapes(&loaded.text);
        }
        Ok((loaded.with_code_insight_limit(defaults.max_code_insight_bytes), false))
    }
}

/// The beginning of a file, no more of it than telling its language takes; `None` when it can't be read.
pub(super) fn head_on_disk(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::File::open(path).ok()?.take(16 * 1024).read_to_end(&mut head).ok()?;
    Some(String::from_utf8_lossy(&head).into_owned())
}
