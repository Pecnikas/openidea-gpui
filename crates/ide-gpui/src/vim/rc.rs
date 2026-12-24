//! `~/.openideavimrc`, else `~/.ideavimrc` (web: `vim/rc.ts`): the safe subset users keep there, `map` variants,
//! `let mapleader` / `maplocalleader`, `if` blocks (`rcscript.rs`) and IdeaVim's `<Action>(id)` / `:action id` mappings. `set` options and everything else are
//! reported as ignored, never run.

use super::engine::{MapMode, Mapping, Rhs, parse_keys};
use regex::Regex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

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
    let v = rest.trim().strip_prefix('=')?.trim_start();
    let quote = v.chars().next().filter(|q| matches!(q, '"' | '\''))?;
    let mut end = v[1..].find(quote)? + 1;
    while quote == '"' && (v[..end].len() - v[..end].trim_end_matches('\\').len()) % 2 == 1 {
        end += v[end + 1..].find('"')? + 1;
    }
    // Only a comment may follow.
    if !matches!(v[end + 1..].trim_start().chars().next(), None | Some('"')) {
        return None;
    }
    let inner = &v[1..end];
    let value = if quote == '"' { inner.replace("\\<", "<").replace("\\\\", "\\") } else { inner.to_owned() };
    (!value.is_empty()).then(|| if value.eq_ignore_ascii_case("<space>") { " ".into() } else { value })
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

struct Reader {
    out: Parsed,
    leader: String,
    local_leader: String,
}

pub fn parse(text: &str) -> Parsed {
    let mut reader = Reader { out: Parsed::default(), leader: "\\".into(), local_leader: "\\".into() };
    let ignore = |r: &mut Reader, n: usize, line: &str| r.out.ignored.push((n, line.to_owned()));
    let run = |r: &mut Reader, n: usize, line: &str| {
        if r.command(line).is_none() {
            ignore(r, n, line);
        }
    };
    super::rcscript::run(text, std::env::consts::OS, &mut reader, run, ignore);
    reader.out
}

impl Reader {
    /// Runs one line; `None` when it is not supported.
    fn command(&mut self, line: &str) -> Option<()> {
        // Flags may follow a map command without a space: `nmap<silent> gd x`.
        let end = line.find(|c: char| c.is_whitespace() || c == '<').unwrap_or(line.len());
        let (cmd, rest) = line.split_at(end);
        if cmd == "let" {
            let rest = rest.trim_start();
            let rest = rest.strip_prefix("g:").unwrap_or(rest);
            if let Some(value) = rest.strip_prefix("maplocalleader") {
                self.local_leader = leader_value(value)?;
            } else {
                self.leader = leader_value(rest.strip_prefix("mapleader")?)?;
            }
            return Some(());
        }
        let (modes, noremap) = modes(cmd)?;
        let (rest, expression) = without_flags(rest);
        let (lhs, rhs) = rest.split_once(char::is_whitespace)?;
        // The right-hand side is a Vim script expression, not keys to type.
        if expression || rhs.trim().is_empty() {
            return None;
        }
        let lhs = parse_keys(&self.with_leaders(lhs));
        let rhs = self.with_leaders(rhs.trim());
        let rhs = match action(&rhs) {
            Some(id) => Rhs::Action(id),
            None if rhs.eq_ignore_ascii_case("<nop>") => Rhs::Keys(Vec::new()),
            None => Rhs::Keys(parse_keys(&rhs)),
        };
        for mode in modes {
            let list = self.out.maps.entry(mode).or_default();
            list.retain(|m| m.lhs != lhs);
            list.push(Mapping { lhs: lhs.clone(), rhs: rhs.clone(), noremap });
        }
        Some(())
    }

    fn with_leaders(&self, keys: &str) -> String {
        static LEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)<(local)?leader>").unwrap());
        let leader =
            |c: &regex::Captures<'_>| if c.get(1).is_some() { &self.local_leader } else { &self.leader }.clone();
        LEADER.replace_all(keys, leader).into_owned()
    }
}

/// What follows the flags of a map command, which stand before the left-hand side only, in any order and with or
/// without spaces (`<nowait><silent>gd`), and whether `<expr>` was one of them.
fn without_flags(rest: &str) -> (&str, bool) {
    let (mut rest, mut expression) = (rest.trim_start(), false);
    while let Some(end) = rest.find('>').filter(|e| is_flag(&rest[..=*e])) {
        expression |= rest[..=end].eq_ignore_ascii_case("<expr>");
        rest = rest[end + 1..].trim_start();
    }
    (rest, expression)
}

fn is_flag(a: &str) -> bool {
    matches!(
        a.to_ascii_lowercase().as_str(),
        "<silent>" | "<unique>" | "<nowait>" | "<buffer>" | "<expr>" | "<script>" | "<special>"
    )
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

    fn normal(text: &str) -> Vec<Mapping> {
        parse(text).maps.remove(&MapMode::Normal).unwrap_or_default()
    }

    #[test]
    fn flags_stand_before_the_keys() {
        for line in [
            "nmap <nowait><silent> gd x",
            "nmap <silent>gd x",
            "nmap<silent> gd x",
            "nmap <buffer>  <silent>\tgd x",
            "nmap <special><script><unique> gd x",
            "nmap gd\n  \\ x",
        ] {
            let map = Mapping { lhs: parse_keys("gd"), rhs: Rhs::Keys(parse_keys("x")), noremap: false };
            assert_eq!(normal(line), [map], "{line}");
        }
        assert_eq!(normal("nmap a <silent> x")[0].rhs, Rhs::Keys(parse_keys("<silent> x")));
        for line in ["nmap <silent>", "nmap <silent> gd", "nnoremap <silent><expr> k v:count ? 'k' : 'gk'"] {
            let parsed = parse(line);
            assert!(parsed.maps.is_empty(), "{line}");
            assert_eq!(parsed.ignored, [(1, line.to_owned())]);
        }
    }

    #[test]
    fn local_leader_and_nop() {
        let maps = normal(
            "let mapleader = \",\"\nnmap <localleader>a b\nlet g:maplocalleader = \"\\<Space>\" \" space\n\
             nmap <LocalLeader>b <leader>\nnmap q <NOP>\n",
        );
        assert_eq!(maps[0].lhs, parse_keys("\\a"));
        assert_eq!(maps[1], Mapping { lhs: parse_keys(" b"), rhs: Rhs::Keys(parse_keys(",")), noremap: false });
        assert_eq!(maps[2].rhs, Rhs::Keys(Vec::new()));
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
