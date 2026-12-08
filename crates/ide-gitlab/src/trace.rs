//! Job logs: ANSI SGR colours, GitLab's `section_start` / `section_end` markers (collapsible
//! sections), and carriage-return progress lines, turned into styled lines.

/// A terminal colour: one of the 256 indexed ones, or true colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnsiColor {
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TraceSpan {
    pub text: String,
    pub fg: Option<AnsiColor>,
    pub bold: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TraceLine {
    pub spans: Vec<TraceSpan>,
    /// The innermost section the line is in.
    pub section: Option<String>,
    /// Nesting depth of sections.
    pub depth: usize,
    /// The first line of a section: its heading, where it folds.
    pub header: bool,
    /// The section was marked `[collapsed=true]`.
    pub collapsed: bool,
    /// Seconds the section took, on its header (from the markers' timestamps).
    pub duration: Option<u64>,
}

impl TraceLine {
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }
}

#[derive(Clone, Copy, Default)]
struct Style {
    fg: Option<AnsiColor>,
    bold: bool,
}

struct Marker<'a> {
    start: bool,
    time: Option<u64>,
    name: &'a str,
    collapsed: bool,
}

/// `section_start:1700000000:name[collapsed=true]\r\x1b[0K` at the start of `s`; the marker and
/// the rest of `s`.
fn marker(s: &str) -> Option<(Marker<'_>, &str)> {
    let (start, rest) = if let Some(r) = s.strip_prefix("section_start:") {
        (true, r)
    } else {
        (false, s.strip_prefix("section_end:")?)
    };
    let end = rest.find(['\r', '\n', '\x1b']).unwrap_or(rest.len());
    let body = &rest[..end];
    let (time, name) = body.split_once(':')?;
    let (name, options) = match name.split_once('[') {
        Some((n, o)) => (n, o.trim_end_matches(']')),
        None => (name, ""),
    };
    let mut after = &rest[end..];
    after = after.strip_prefix('\r').unwrap_or(after);
    after = after.strip_prefix("\x1b[0K").unwrap_or(after);
    Some((Marker { start, time: time.parse().ok(), name, collapsed: options.contains("collapsed=true") }, after))
}

/// Parses a raw job log.
pub fn parse_trace(raw: &str) -> Vec<TraceLine> {
    let mut lines = Vec::new();
    let mut style = Style::default();
    // (name, start time, index of the header line)
    let mut stack: Vec<(String, Option<u64>, usize)> = Vec::new();
    let raw = raw.strip_suffix('\n').unwrap_or(raw);
    if raw.is_empty() {
        return lines;
    }
    for raw_line in raw.split('\n') {
        let mut text = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let mut started: Option<(String, Option<u64>, bool)> = None;
        let mut visible = String::new();
        // Markers may appear anywhere; text around them stays.
        loop {
            let next = ["section_start:", "section_end:"].iter().filter_map(|m| text.find(m)).min();
            let Some(at) = next else {
                visible.push_str(text);
                break;
            };
            match marker(&text[at..]) {
                Some((m, rest)) => {
                    visible.push_str(&text[..at]);
                    if m.start {
                        started = Some((m.name.to_owned(), m.time, m.collapsed));
                    } else if let Some(pos) = stack.iter().rposition(|(n, _, _)| n == m.name) {
                        let (_, begun, header) = stack.remove(pos);
                        if let (Some(b), Some(e)) = (begun, m.time)
                            && let Some(line) = lines.get_mut(header)
                        {
                            let line: &mut TraceLine = line;
                            line.duration = Some(e.saturating_sub(b));
                        }
                        stack.truncate(pos);
                    }
                    text = rest;
                }
                None => {
                    visible.push_str(&text[..at + 1]);
                    text = &text[at + 1..];
                }
            }
        }
        // A carriage return redraws the line: what follows the last one is what a terminal shows.
        let shown = match visible.rfind('\r') {
            Some(at) => &visible[at + 1..],
            None => &visible[..],
        };
        let header = started.is_some();
        if let Some((name, time, collapsed)) = started {
            stack.push((name, time, lines.len()));
            let spans = spans(shown, &mut style);
            lines.push(TraceLine {
                spans,
                section: stack.last().map(|s| s.0.clone()),
                depth: stack.len() - 1,
                header,
                collapsed,
                duration: None,
            });
            continue;
        }
        let spans = spans(shown, &mut style);
        if spans.is_empty() && raw_line.contains("section_end:") {
            // A line holding nothing but an end marker.
            continue;
        }
        lines.push(TraceLine {
            spans,
            section: stack.last().map(|s| s.0.clone()),
            depth: stack.len(),
            header: false,
            collapsed: false,
            duration: None,
        });
    }
    lines
}

fn spans(text: &str, style: &mut Style) -> Vec<TraceSpan> {
    let mut out: Vec<TraceSpan> = Vec::new();
    let mut current = String::new();
    let flush = |out: &mut Vec<TraceSpan>, current: &mut String, style: &Style| {
        if !current.is_empty() {
            out.push(TraceSpan { text: std::mem::take(current), fg: style.fg, bold: style.bold });
        }
    };
    let mut rest = text;
    while let Some(at) = rest.find('\x1b') {
        current.push_str(&rest[..at]);
        let seq = &rest[at + 1..];
        if let Some(csi) = seq.strip_prefix('[') {
            let end = csi.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(csi.len());
            let (params, cmd) = (&csi[..end], csi[end..].chars().next());
            if cmd == Some('m') {
                flush(&mut out, &mut current, style);
                apply_sgr(params, style);
            }
            rest = &csi[(end + cmd.map_or(0, char::len_utf8)).min(csi.len())..];
        } else {
            rest = seq;
        }
    }
    current.push_str(rest);
    flush(&mut out, &mut current, style);
    // Control characters other than tab would draw as boxes.
    for s in &mut out {
        if s.text.chars().any(|c| c.is_control() && c != '\t') {
            s.text.retain(|c| !c.is_control() || c == '\t');
        }
    }
    out.retain(|s| !s.text.is_empty());
    out
}

fn apply_sgr(params: &str, style: &mut Style) {
    let codes: Vec<u16> =
        if params.is_empty() { vec![0] } else { params.split(';').map(|p| p.parse().unwrap_or(0)).collect() };
    let mut i = 0;
    while i < codes.len() {
        match codes[i] {
            0 => *style = Style::default(),
            1 => style.bold = true,
            22 => style.bold = false,
            c @ 30..=37 => style.fg = Some(AnsiColor::Indexed((c - 30) as u8)),
            c @ 90..=97 => style.fg = Some(AnsiColor::Indexed((c - 90 + 8) as u8)),
            39 => style.fg = None,
            38 => match codes.get(i + 1) {
                Some(5) => {
                    style.fg = codes.get(i + 2).map(|n| AnsiColor::Indexed(*n as u8));
                    i += 2;
                }
                Some(2) => {
                    if let (Some(r), Some(g), Some(b)) = (codes.get(i + 2), codes.get(i + 3), codes.get(i + 4)) {
                        style.fg = Some(AnsiColor::Rgb(*r as u8, *g as u8, *b as u8));
                    }
                    i += 4;
                }
                _ => {}
            },
            48 => i += if codes.get(i + 1) == Some(&5) { 2 } else { 4 },
            _ => {}
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_and_bold_split_a_line_into_spans() {
        let lines = parse_trace("\x1b[32;1mOK\x1b[0;m plain \x1b[38;5;208mo\x1b[38;2;1;2;3mr\x1b[39mx\n");
        let s = &lines[0].spans;
        assert_eq!(s[0], TraceSpan { text: "OK".into(), fg: Some(AnsiColor::Indexed(2)), bold: true });
        assert_eq!(s[1], TraceSpan { text: " plain ".into(), fg: None, bold: false });
        assert_eq!(s[2].fg, Some(AnsiColor::Indexed(208)));
        assert_eq!(s[3].fg, Some(AnsiColor::Rgb(1, 2, 3)));
        assert_eq!(s[4], TraceSpan { text: "x".into(), fg: None, bold: false });
        assert_eq!(parse_trace("\x1b[91mbright").first().unwrap().spans[0].fg, Some(AnsiColor::Indexed(9)));
    }

    #[test]
    fn sections_fold_under_their_header_and_report_duration() {
        let raw = "Running with gitlab-runner\n\
            section_start:100:prepare_script[collapsed=true]\r\x1b[0K\x1b[0K\x1b[36;1mPreparing\x1b[0;m\n\
            inside\n\
            section_end:107:prepare_script\r\x1b[0K\n\
            after\n";
        let lines = parse_trace(raw);
        let texts: Vec<String> = lines.iter().map(TraceLine::text).collect();
        assert_eq!(texts, ["Running with gitlab-runner", "Preparing", "inside", "after"]);
        assert!(lines[1].header && lines[1].collapsed);
        assert_eq!(lines[1].duration, Some(7));
        assert_eq!(lines[1].section.as_deref(), Some("prepare_script"));
        assert_eq!((lines[2].section.as_deref(), lines[2].depth), (Some("prepare_script"), 1));
        assert_eq!((lines[3].section.as_deref(), lines[3].depth), (None, 0));
    }

    #[test]
    fn carriage_returns_keep_the_last_redraw() {
        let lines = parse_trace("Downloading 10%\rDownloading 50%\rDownloading 100%\r\nnext");
        assert_eq!(lines[0].text(), "Downloading 100%");
        assert_eq!(lines[1].text(), "next");
        assert!(parse_trace("").is_empty());
    }

    #[test]
    fn the_recorded_failed_job_log_parses() {
        let raw = include_str!("../tests/fixtures/job_trace.txt");
        let lines = parse_trace(raw);
        assert!(lines.iter().any(|l| l.header && l.section.as_deref() == Some("step_script")));
        let failed = lines.iter().find(|l| l.text().contains("ERROR: Job failed")).unwrap();
        assert_eq!(failed.spans[0].fg, Some(AnsiColor::Indexed(1)));
        assert!(lines.iter().all(|l| !l.text().contains('\x1b') && !l.text().contains("section_")));
    }
}
