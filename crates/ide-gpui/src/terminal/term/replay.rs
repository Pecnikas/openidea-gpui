//! Output shown again after a reconnect. A terminal answers the queries in what it shows; in earlier output nobody waits
//! for the answer any more, and the program would get it as typed text (`^[[?1;2c`).

use ide_run::OutputChunk;
use regex::Regex;
use std::borrow::Cow;
use std::sync::LazyLock;

/// Status and attribute reports, mode and colour queries, settings requests: none changes the screen.
static QUERIES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\[[0-?]*(?:[cn]|\$p)|\x1b\](?:4;\d+|1[0-2]);\?(?:\x07|\x1b\\)|\x1bP\$q[^\x1b]*\x1b\\")
        .expect("a valid pattern")
});

pub fn without_queries(output: &str) -> Cow<'_, str> {
    QUERIES.replace_all(output, "")
}

/// The chunks of a run without queries. What the program wrote in a row is joined, as a query can be split over chunks.
pub fn replayed(chunks: Vec<OutputChunk>) -> Vec<OutputChunk> {
    let mut out: Vec<OutputChunk> = Vec::new();
    for chunk in chunks {
        match (out.last_mut(), chunk) {
            (Some(OutputChunk::Stdout { text }), OutputChunk::Stdout { text: more }) => text.push_str(&more),
            (_, chunk) => out.push(chunk),
        }
    }
    for chunk in &mut out {
        if let OutputChunk::Stdout { text } = chunk
            && let Cow::Owned(rest) = without_queries(text)
        {
            *text = rest;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_shown_again_asks_the_terminal_nothing() {
        for query in
            ["\x1b[c", "\x1b[6n", "\x1b[?1;2c", "\x1b[?2026$p", "\x1b]11;?\x07", "\x1b]4;1;?\x1b\\", "\x1bP$qm\x1b\\"]
        {
            assert_eq!(without_queries(&format!("a{query}b")), "ab", "{query:?}");
        }
        let kept = "\x1b[31mred\x1b[0m\x1b]0;title\x07\x1b[2J\x1b]11;#fff\x07";
        assert_eq!(without_queries(kept), kept);
    }

    #[test]
    fn a_query_split_over_chunks_is_left_out_too() {
        let out = |text: &str| OutputChunk::Stdout { text: text.into() };
        let shown = replayed(vec![out("a\x1b["), out("c b"), OutputChunk::System { text: "$ x".into() }, out("c")]);
        let texts: Vec<_> = shown
            .iter()
            .map(|c| match c {
                OutputChunk::Stdout { text } | OutputChunk::Stderr { text } | OutputChunk::System { text } => {
                    text.as_str()
                }
            })
            .collect();
        assert_eq!(texts, ["a b", "$ x", "c"]);
    }
}
