//! Scratch files: `scratch[_n].<ext>` in the user data folder of the host, listed under
//! Scratches and Consoles in the project view. New Scratch File asks for the language first.

use crate::edit::editor::DocView;
use crate::ui::prompt::Level;
use gpui_kit::{Context, actions};
use ide_core::Pos;
use std::path::{Path, PathBuf};

actions!(scratch, [NewScratchFile]);

#[derive(Clone, Debug, PartialEq)]
pub struct Language {
    pub id: String,
    pub name: String,
    /// Extension (without the dot) new scratch files of this language get.
    pub ext: String,
    /// Initial content; `$END$` marks where the caret goes.
    pub template: Option<String>,
}

/// IDEA's names: `scratch.<ext>`, then `scratch_1.<ext>`, `scratch_2.<ext>`…
pub fn file_name<'a>(existing: impl IntoIterator<Item = &'a str>, ext: &str) -> String {
    let taken: std::collections::HashSet<String> = existing.into_iter().map(str::to_lowercase).collect();
    let suffix = if ext.is_empty() { String::new() } else { format!(".{ext}") };
    let first = format!("scratch{suffix}");
    if !taken.contains(&first.to_lowercase()) {
        return first;
    }
    (1..)
        .map(|i| format!("scratch_{i}{suffix}"))
        .find(|name| !taken.contains(&name.to_lowercase()))
        .expect("an unused name")
}

/// Opens `text` as a new scratch file called `stem`, with a number when there is one already.
pub fn open_text(view: &DocView, stem: String, ext: &'static str, text: String, cx: &mut Context<DocView>) {
    const NUMBERS: usize = 100;
    let intel = view.intel.clone();
    let task = view.backend.call(cx, move |host, w| async move {
        let dir = ide_host::ops::fs::fs_scratches_dir(&host).await?.into_path_buf();
        let mut last = None;
        for n in 1..NUMBERS {
            let name = if n == 1 { format!("{stem}.{ext}") } else { format!("{stem}_{n}.{ext}") };
            let path = dir.join(name);
            if path.exists() {
                continue;
            }
            let bytes = ide_core::IpcBytes(text.clone().into_bytes());
            match ide_host::ops::fs::fs_create_file_bytes(&host, &w, path.clone(), bytes).await {
                Ok(()) => return Ok(path),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| ide_core::IdeError::invalid("No free scratch file name")))
    });
    cx.spawn(async move |this, cx| {
        let result: ide_core::IdeResult<PathBuf> = task.await;
        this.update(cx, |this, cx| match result {
            Ok(path) => intel.update(cx, |i, cx| i.open(path, None, cx)),
            Err(e) => this.say(Level::Error, e.message, cx),
        })
        .ok();
    })
    .detach();
}

/// The languages a scratch file can be made for (those with an extension), by name.
pub fn languages(configs: &[ide_language::LanguageConfig]) -> Vec<Language> {
    let mut out: Vec<Language> = configs
        .iter()
        .filter_map(|c| {
            let ext = c.extensions.iter().map(|e| e.trim().trim_start_matches('.')).find(|e| !e.is_empty())?;
            Some(Language {
                id: c.id.to_string(),
                name: c.name.clone(),
                ext: ext.to_owned(),
                template: c.scratch_template.clone(),
            })
        })
        .collect();
    out.sort_by_key(|l| l.name.to_lowercase());
    out.dedup_by(|a, b| a.id == b.id);
    out
}

/// The text of a new scratch file and where the caret goes (`$END$` of the template, else the start).
pub fn content(template: Option<&str>) -> (String, Option<Pos>) {
    let Some(template) = template else { return (String::new(), None) };
    match template.find("$END$") {
        Some(at) => {
            let before = &template[..at];
            let line = before.matches('\n').count() as u32;
            let col = before.rsplit('\n').next().unwrap_or("").encode_utf16().count() as u32;
            (template.replacen("$END$", "", 1), Some(Pos { line, col }))
        }
        None => (template.to_owned(), None),
    }
}

/// Creates the next free scratch file of `lang` in `dir`; returns its path and the caret.
pub fn create(dir: &Path, lang: &Language) -> std::io::Result<(PathBuf, Option<Pos>)> {
    std::fs::create_dir_all(dir)?;
    let names: Vec<String> =
        std::fs::read_dir(dir)?.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    let path = dir.join(file_name(names.iter().map(String::as_str), &lang.ext));
    let (text, caret) = content(lang.template.as_deref());
    std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
    std::fs::write(&path, text)?;
    Ok((path, caret))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_count_up_past_the_taken_ones_whatever_their_case() {
        assert_eq!(file_name([], "py"), "scratch.py");
        assert_eq!(file_name(["Scratch.py", "scratch_1.py"], "py"), "scratch_2.py");
        assert_eq!(file_name(["scratch.py"], "rs"), "scratch.rs");
        assert_eq!(file_name([], ""), "scratch");
    }

    #[test]
    fn the_caret_goes_where_the_template_says() {
        assert_eq!(content(None), (String::new(), None));
        let (text, caret) = content(Some("fn main() {\n    $END$\n}\n"));
        assert_eq!(text, "fn main() {\n    \n}\n");
        assert_eq!(caret, Some(Pos { line: 1, col: 4 }));
    }

    #[test]
    fn create_never_overwrites_and_keeps_the_template() {
        let t = tempfile::tempdir().unwrap();
        let lang = Language {
            id: "rust".into(),
            name: "Rust".into(),
            ext: "rs".into(),
            template: Some("fn x() {$END$}".into()),
        };
        let (a, caret) = create(t.path(), &lang).unwrap();
        let (b, _) = create(t.path(), &lang).unwrap();
        assert_eq!(a.file_name().unwrap(), "scratch.rs");
        assert_eq!(b.file_name().unwrap(), "scratch_1.rs");
        assert_eq!(std::fs::read_to_string(a).unwrap(), "fn x() {}");
        assert_eq!(caret, Some(Pos { line: 0, col: 8 }));
    }
}
