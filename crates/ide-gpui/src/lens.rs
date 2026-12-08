//! Code lens: a row above each declaration with its number of usages and the author of its lines, as the web
//! editor draws them. The rows are blank spacer rows of the editor, the text is painted over them; counts and
//! blame are asked 900 ms after an edit or a scroll, for the declarations in view only.

use crate::breakpoints::RowEdit;
use crate::decor::fetch;
use crate::editor::DocView;
use crate::outline::map_row;
use crate::theme::{self, metrics};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{EditorState, RopeExt as _, Spacer, SpacerProvider};
use gpui_kit::*;
use ide_core::{Pos, RequestId, SymbolKind};
use ide_vcs::BlameLine;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

pub const AFTER: Duration = Duration::from_millis(900);
/// A count the server could not give yet (still indexing) is asked again this often, up to `RETRIES` times.
const RETRY: Duration = Duration::from_secs(3);
const RETRIES: u8 = 3;
/// Rows above and below the view whose declarations are counted too, so that scrolling feels instant.
const MARGIN: usize = 10;
const MAX_PER_PASS: usize = 40;
const CONCURRENCY: usize = 4;
const GAP: Pixels = px(12.);

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The line the row stands above: the declaration's first line, attributes and doc comments included.
    pub anchor: u32,
    /// The declaration's name, where usages are asked.
    pub at: Pos,
    pub name: String,
    pub usages: Option<usize>,
    pub author: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Usages,
    Author,
}

pub struct Hit {
    pub bounds: Bounds<Pixels>,
    pub row: usize,
    pub part: Part,
}

#[derive(Default)]
pub struct Lens {
    pub rows: Rc<RefCell<Vec<Row>>>,
    pub hits: Rc<RefCell<Vec<Hit>>>,
    counts: HashMap<(u32, u32, String), usize>,
    counts_rev: u64,
    retries: u8,
    blame: Option<(u64, Option<Rc<Vec<BlameLine>>>)>,
    seen: Option<(Range<usize>, u64)>,
    task: Option<Task<()>>,
}

struct Spacers(Rc<RefCell<Vec<Row>>>);

impl SpacerProvider for Spacers {
    fn spacers(&self, lines: Range<usize>, _: &App) -> Vec<Spacer> {
        let mut rows: Vec<usize> =
            self.0.borrow().iter().map(|r| r.anchor as usize).filter(|r| lines.contains(r)).collect();
        rows.dedup();
        rows.into_iter().map(|r| Spacer::above(r, 1)).collect()
    }
}

impl Lens {
    pub fn install(&self, state: &mut EditorState, cx: &mut Context<EditorState>) {
        state.set_spacer_provider(Some(Rc::new(Spacers(self.rows.clone()))), cx);
    }

    pub fn shift(&mut self, e: RowEdit) {
        self.rows.borrow_mut().retain_mut(|r| {
            let (anchor, kept) = map_row(r.anchor, e);
            r.anchor = anchor;
            r.at.line = map_row(r.at.line, e).0;
            kept
        });
    }
}

const KINDS: [SymbolKind; 10] = [
    SymbolKind::Class,
    SymbolKind::Interface,
    SymbolKind::Struct,
    SymbolKind::Enum,
    SymbolKind::Trait,
    SymbolKind::Function,
    SymbolKind::Method,
    SymbolKind::Constructor,
    SymbolKind::TypeAlias,
    SymbolKind::Macro,
];

/// Attribute, annotation, decorator and doc comment lines belong to the declaration below them.
fn prefix_line(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("#[")
        || t.starts_with("#![")
        || (t.starts_with('@') && t[1..].starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.'))
        || t.starts_with("///")
        || t.starts_with("//!")
        || t.starts_with("/**")
        || t.starts_with("*/")
        || (t.starts_with('*') && !t[1..].starts_with(|c: char| c.is_alphanumeric() || c == '_'))
}

/// The first line of the declaration whose name is on `row`.
pub fn declaration_start(line: impl Fn(usize) -> String, row: usize) -> usize {
    let mut n = row;
    for _ in 0..50 {
        match n.checked_sub(1) {
            Some(prev) if prefix_line(&line(prev)) => n = prev,
            _ => break,
        }
    }
    n
}

pub fn usages_label(n: usize) -> String {
    match n {
        0 => "no usages".into(),
        1 => "1 usage".into(),
        n => format!("{n} usages"),
    }
}

/// The last author of `from..=to` and how many others changed the lines: `Name +2 2026-11-03`.
pub fn author_label(blame: &[BlameLine], from: usize, to: usize) -> Option<String> {
    let mut latest: Vec<(&str, f64)> = Vec::new();
    for l in blame.iter().take(to + 1).skip(from) {
        if l.commit.bytes().all(|b| b == b'0') || l.author.is_empty() {
            continue;
        }
        match latest.iter_mut().find(|(a, _)| *a == l.author) {
            Some(e) => e.1 = e.1.max(l.time_ms),
            None => latest.push((&l.author, l.time_ms)),
        }
    }
    latest.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (author, time) = *latest.first()?;
    let mut label = author.to_string();
    if latest.len() > 1 {
        label.push_str(&format!(" +{}", latest.len() - 1));
    }
    if time > 0. {
        label.push(' ');
        label.push_str(&day(time as i64));
    }
    Some(label)
}

/// `YYYY-MM-DD` of a time in milliseconds since the epoch (UTC).
pub(crate) fn day(ms: i64) -> String {
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", yoe + era * 400 + i64::from(m <= 2), m, d)
}

struct Target {
    at: Pos,
    name: String,
    start: u32,
    end: u32,
    known: Option<usize>,
}

struct Ask {
    targets: Vec<Target>,
    path: PathBuf,
    blame: bool,
    rev: u64,
}

struct Answer {
    targets: Vec<Target>,
    counts: Vec<Option<usize>>,
    blame: Option<Option<Vec<BlameLine>>>,
    rev: u64,
}

fn key(t: &Target) -> (u32, u32, String) {
    (t.at.line, t.at.col, t.name.clone())
}

/// The declarations worth a lens in `rows`, in order, one per line.
fn targets(view: &DocView, rows: Range<usize>) -> Vec<Target> {
    let outline = &view.decor.outline;
    let mut found: Vec<Target> = (0..outline.len())
        .map(|i| outline.node(i))
        .filter(|n| KINDS.contains(&n.kind) && !(n.name.starts_with('<') && n.name.ends_with('>')))
        .filter(|n| rows.contains(&(n.at.0 as usize)))
        .map(|n| Target { at: Pos::new(n.at.0, n.at.1), name: n.name.clone(), start: n.start, end: n.end, known: None })
        .collect();
    found.sort_by_key(|t| (t.at.line, t.at.col));
    found.dedup_by_key(|t| t.at.line);
    found.truncate(MAX_PER_PASS);
    found
}

/// The counts may have been asked of a server that did not know the project yet: they are asked again.
pub fn recount(view: &mut DocView, cx: &mut Context<DocView>) {
    view.lens.counts.clear();
    view.lens.retries = 0;
    later(view, AFTER, cx);
}

/// Schedules a pass after `delay`: the declarations in view get a usages count and an author.
pub fn later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    if !view.has_provider() {
        return;
    }
    let task =
        fetch(
            cx,
            delay,
            false,
            |v, cx| {
                let rev = v.decor.rev;
                let rows = visible(v.state.read(cx));
                let mut targets = targets(v, rows);
                if v.lens.counts_rev == rev {
                    for t in &mut targets {
                        t.known = v.lens.counts.get(&key(t)).copied();
                    }
                }
                let blame = v.lens.blame.as_ref().is_none_or(|(r, _)| *r != rev);
                Ask { targets, path: v.path.clone(), blame, rev }
            },
            |host, w, doc, ask: Ask| async move {
                let Ask { targets, path, blame, rev } = ask;
                let counts = async {
                    let mut out = Vec::new();
                    for chunk in targets.chunks(CONCURRENCY) {
                        out.extend(
                            futures::future::join_all(chunk.iter().map(|t| async {
                                if t.known.is_some() {
                                    return t.known;
                                }
                                let sink = ide_host::ops::Channel::new(|_| {});
                                let found = ide_host::ops::lsp::lsp_references(
                                    &host,
                                    &w,
                                    RequestId::next(),
                                    doc,
                                    t.at,
                                    false,
                                    false,
                                    false,
                                    sink,
                                )
                                .await
                                .ok()?;
                                found.incomplete.is_none().then_some(found.locations.len())
                            }))
                            .await,
                        );
                    }
                    out
                };
                let blamed = async {
                    if blame {
                        Some(ide_host::ops::vcs::commands::vcs_blame(&host, &w, path, None, None).await.ok())
                    } else {
                        None
                    }
                };
                let (counts, blame) = futures::future::join(counts, blamed).await;
                Ok(Answer { targets, counts, blame, rev })
            },
            |v, answer, cx| {
                let Some(answer) = answer else { return };
                let lens = &mut v.lens;
                if lens.counts_rev != answer.rev {
                    lens.counts.clear();
                    lens.counts_rev = answer.rev;
                    lens.retries = 0;
                }
                if answer.counts.iter().any(Option::is_none) && lens.retries < RETRIES {
                    lens.retries += 1;
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(RETRY).await;
                        this.update(cx, |v, cx| later(v, Duration::ZERO, cx)).ok();
                    })
                    .detach();
                }
                for (t, n) in answer.targets.iter().zip(&answer.counts) {
                    if let Some(n) = n {
                        lens.counts.insert(key(t), *n);
                    }
                }
                if let Some(blame) = answer.blame {
                    lens.blame = Some((answer.rev, blame.map(Rc::new)));
                }
                let blame = lens.blame.as_ref().and_then(|(_, b)| b.clone());
                let text = v.state.read(cx).text().clone();
                let line = |n: usize| text.slice(text.line_start_offset(n)..text.line_end_offset(n)).to_string();
                let last = text.lines_len().saturating_sub(1);
                let before = v.lens.rows.borrow().clone();
                let mut rows = Vec::new();
                for t in &answer.targets {
                    let usages =
                        v.lens.counts.get(&key(t)).copied().or_else(|| {
                            before.iter().find(|r| r.at == t.at && r.name == t.name).and_then(|r| r.usages)
                        });
                    let author = blame.as_ref().and_then(|b| author_label(b, t.start as usize, t.end as usize));
                    if usages.is_none() && author.is_none() {
                        continue;
                    }
                    let anchor = declaration_start(&line, (t.at.line as usize).min(last)) as u32;
                    rows.push(Row { anchor, at: t.at, name: t.name.clone(), usages, author });
                }
                if *v.lens.rows.borrow() != rows {
                    *v.lens.rows.borrow_mut() = rows;
                    v.state.update(cx, |s, cx| s.refresh_spacers(cx));
                }
            },
        );
    view.lens.task = Some(task);
}

fn visible(state: &EditorState) -> Range<usize> {
    state.visible_row_range().map_or(0..0, |r| r.start.saturating_sub(MARGIN)..r.end + MARGIN)
}

/// Called from render: a scroll starts a pass of its own.
pub fn tick(view: &mut DocView, cx: &mut Context<DocView>) {
    let key = (visible(view.state.read(cx)), view.decor.rev);
    if view.lens.seen.as_ref() == Some(&key) {
        return;
    }
    let scrolled = view.lens.seen.as_ref().is_some_and(|(rows, rev)| *rev == key.1 && *rows != key.0);
    view.lens.seen = Some(key);
    if scrolled {
        later(view, AFTER, cx);
    }
}

/// The lens text, painted over the spacer rows above the declarations in view.
pub fn paint(view: &DocView, cx: &App) -> impl IntoElement {
    let (state, rows, hits) = (view.state.clone(), view.lens.rows.clone(), view.lens.hits.clone());
    let p = *theme::palette(cx);
    let family = cx.theme().font_family.clone();
    canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            hits.borrow_mut().clear();
            let s = state.read(cx);
            let area = s.input_bounds();
            let Some(view_rows) = s.visible_row_range() else { return };
            let (text, lh) = (s.text().clone(), s.line_height().unwrap_or(metrics::LH_CODE));
            let spots: Vec<(usize, Row, Point<Pixels>)> = rows
                .borrow()
                .iter()
                .enumerate()
                .filter(|(_, r)| view_rows.contains(&(r.anchor as usize)))
                .filter_map(|(i, r)| {
                    let anchor = r.anchor as usize;
                    let start = text.line_start_offset(anchor);
                    let line = text.slice(start..text.line_end_offset(anchor)).to_string();
                    let at = start + line.len() - line.trim_start().len();
                    let b = s.range_to_bounds(&(at..at))?;
                    Some((i, r.clone(), point(b.origin.x, b.origin.y - lh)))
                })
                .collect();
            window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
                for (i, row, origin) in spots {
                    let mut x = origin.x;
                    let parts = [(row.usages.map(usages_label), Part::Usages), (row.author.clone(), Part::Author)];
                    for (label, part) in parts {
                        let Some(label) = label else { continue };
                        let run = TextRun {
                            len: label.len(),
                            font: Font { family: family.clone(), ..Font::default() },
                            color: p.inlay_fg,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = window.text_system().shape_line(label.into(), metrics::fs_small(), &[run], None);
                        let width = line.width;
                        line.paint(point(x, origin.y), lh, TextAlign::Left, None, window, cx).ok();
                        let bounds = Bounds::new(point(x, origin.y), size(width, lh)).intersect(&area);
                        if bounds.size.height > px(0.) {
                            hits.borrow_mut().push(Hit { bounds, row: i, part });
                        }
                        x += width + GAP;
                    }
                }
            });
        },
    )
    .absolute()
    .size_full()
}

/// A click on a lens: the usages open, the author does nothing yet. Returns whether it landed on one.
pub fn click(view: &mut DocView, position: Point<Pixels>, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    let hit = view.lens.hits.borrow().iter().find(|h| h.bounds.contains(&position)).map(|h| (h.row, h.part));
    let Some((row, part)) = hit else { return false };
    let at = view.lens.rows.borrow().get(row).map(|r| r.at);
    view.state.update(cx, |s, cx| s.clear_hover_state(cx));
    if let (Part::Usages, Some(at)) = (part, at) {
        view.show_usages(at, window, cx);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{author_label, day, declaration_start, usages_label};
    use ide_vcs::BlameLine;

    #[test]
    fn lens_goes_above_attributes_and_docs() {
        let lines = ["fn a() {}", "", "/// docs", "#[test]", "@Override", "fn b() {}"];
        let line = |n: usize| lines[n].to_string();
        assert_eq!(declaration_start(line, 5), 2);
        assert_eq!(declaration_start(line, 0), 0);
    }

    #[test]
    fn labels() {
        assert_eq!(usages_label(0), "no usages");
        assert_eq!(usages_label(1), "1 usage");
        assert_eq!(usages_label(3), "3 usages");
        let line = |commit: &str, author: &str, time_ms: f64| BlameLine {
            commit: commit.into(),
            author: author.into(),
            time_ms,
            summary: String::new(),
            origin_path: None,
            origin_line: None,
        };
        let blame = [line("a1", "Ann", 1_000.), line("b2", "Bob", 1_794_000_000_000.), line("000", "x", 0.)];
        assert_eq!(author_label(&blame, 0, 2).as_deref(), Some("Bob +1 2026-11-06"));
        assert_eq!(author_label(&blame, 2, 2), None);
        assert_eq!(day(0), "1970-01-01");
    }
}
