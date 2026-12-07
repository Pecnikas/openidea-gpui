//! `~/.openideavimrc`, else `~/.ideavimrc` (web: `vim/rc.ts`): the safe subset users keep there, `map` variants,
//! `let mapleader` and IdeaVim's `<Action>(id)` / `:action id` mappings. `set` options and everything else are
//! reported as ignored, never run.

use super::engine::{MapMode, Mapping, Rhs, parse_keys};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const RC_FILES: [&str; 2] = [".openideavimrc", ".ideavimrc"];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    pub maps: HashMap<MapMode, Vec<Mapping>>,
    /// Line number (1-based) and why it was skipped.
    pub ignored: Vec<(usize, String)>,
}

/// The rc file in `home`: its path and text, `None` when there is none.
pub fn read(home: &Path) -> Option<(PathBuf, String)> {
    RC_FILES.iter().map(|n| home.join(n)).find_map(|p| std::fs::read_to_string(&p).ok().map(|t| (p, t)))
}

fn modes(cmd: &str) -> Option<(Vec<MapMode>, bool)> {
    let (prefix, noremap) =
        if let Some(p) = cmd.strip_suffix("noremap") { (p, true) } else { (cmd.strip_suffix("map")?, false) };
    let modes = match prefix {
        "" => vec![MapMode::Normal, MapMode::Visual],
        "n" => vec![MapMode::Normal],
        "v" | "x" => vec![MapMode::Visual],
        "i" => vec![MapMode::Insert],
        _ => return None,
    };
    Some((modes, noremap))
}

fn leader_value(rest: &str) -> Option<String> {
    let v = rest.trim().strip_prefix('=')?.trim();
    let q = v.chars().next()?;
    if (q == '"' || q == '\'') && v.len() >= 2 && v.ends_with(q) {
        let inner = &v[1..v.len() - 1];
        return Some(if q == '"' { inner.replace("\\<", "<").replace("\\\\", "\\") } else { inner.to_owned() });
    }
    None
}

/// The rhs as an IDE action: `<Action>(Id)` or `:action Id<CR>`.
fn action(rhs: &str) -> Option<String> {
    if let Some(id) = rhs.strip_prefix("<Action>(").and_then(|r| r.strip_suffix(')')) {
        return Some(id.trim().to_owned());
    }
    let ex = rhs.strip_prefix(':')?;
    let ex = ex.strip_suffix("<CR>").or_else(|| ex.strip_suffix("<cr>")).unwrap_or(ex);
    ex.trim().strip_prefix("action ").map(|id| id.trim().to_owned())
}

pub fn parse(text: &str) -> Parsed {
    let mut out = Parsed::default();
    let mut leader = "\\".to_owned();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('"') {
            continue;
        }
        let (cmd, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        if cmd == "let" {
            let rest = rest.trim();
            match rest.strip_prefix("mapleader").and_then(leader_value) {
                Some(v) => leader = if v == " " || v.eq_ignore_ascii_case("<space>") { " ".into() } else { v },
                None => out.ignored.push((n + 1, raw.to_owned())),
            }
            continue;
        }
        let Some((modes, noremap)) = modes(cmd) else {
            out.ignored.push((n + 1, raw.to_owned()));
            continue;
        };
        let mut args = rest.split_whitespace().peekable();
        while args.peek().is_some_and(|a| a.starts_with('<') && a.ends_with('>') && is_flag(a)) {
            args.next();
        }
        let Some(lhs) = args.next() else {
            out.ignored.push((n + 1, raw.to_owned()));
            continue;
        };
        let rhs = args.collect::<Vec<_>>().join(" ");
        if rhs.is_empty() {
            out.ignored.push((n + 1, raw.to_owned()));
            continue;
        }
        let expand = |s: &str| s.replace("<leader>", &leader).replace("<Leader>", &leader);
        let lhs = parse_keys(&expand(lhs));
        let rhs = match action(&expand(&rhs)) {
            Some(id) => Rhs::Action(id),
            None => Rhs::Keys(parse_keys(&expand(&rhs))),
        };
        for mode in modes {
            let list = out.maps.entry(mode).or_default();
            list.retain(|m| m.lhs != lhs);
            list.push(Mapping { lhs: lhs.clone(), rhs: rhs.clone(), noremap });
        }
    }
    out
}

fn is_flag(a: &str) -> bool {
    matches!(a.to_ascii_lowercase().as_str(), "<silent>" | "<unique>" | "<nowait>" | "<buffer>" | "<expr>" | "<script>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_leader_and_actions() {
        let p = parse(
            "\" comment\nset ignorecase\nlet mapleader=\" \"\nnnoremap <leader>w :action SaveAll<CR>\n\
             imap jk <Esc>\nmap <silent> H 0\nnmap gd <Action>(GotoDeclaration)\nsource ~/.vimrc\n",
        );
        let normal = &p.maps[&MapMode::Normal];
        assert_eq!(normal[0], Mapping { lhs: parse_keys(" w"), rhs: Rhs::Action("SaveAll".into()), noremap: true });
        assert_eq!(normal[1].lhs, ["H"]);
        assert_eq!(normal[2].rhs, Rhs::Action("GotoDeclaration".into()));
        assert_eq!(p.maps[&MapMode::Visual].len(), 1);
        assert_eq!(p.maps[&MapMode::Insert][0].rhs, Rhs::Keys(vec!["<Esc>".into()]));
        assert_eq!(p.ignored.iter().map(|i| i.0).collect::<Vec<_>>(), [2, 8]);
    }

    #[test]
    fn the_openidea_file_comes_first() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read(dir.path()).is_none());
        std::fs::write(dir.path().join(".ideavimrc"), "a").unwrap();
        assert_eq!(read(dir.path()).unwrap().1, "a");
        std::fs::write(dir.path().join(".openideavimrc"), "b").unwrap();
        assert_eq!(read(dir.path()).unwrap().1, "b");
    }
}
