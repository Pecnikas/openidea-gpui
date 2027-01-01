//! Arrays, data frames and tensors of a stopped Python program: their shape next to the type in Variables, and View as
//! Table, a tab that reads the part shown of NumPy, pandas, polars and PyTorch values from the program.

use super::{DbgMenu, Debugger, Node, node_at, node_in};
use crate::app::locale;
use crate::database::db::Grid;
use crate::shell::workspace::Workspace;
use crate::ui::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{DebugSessionId, IdeError, IdeResult};
use ide_host::ops;
use serde::Deserialize;

/// What runs in the program.
const SOURCE: &str = include_str!("../../../data/arrayView.py");
/// Types with a table, by their last name: asking any other object for its shape could run its code.
const TYPES: [&str; 11] = [
    "ndarray",
    "matrix",
    "memmap",
    "MaskedArray",
    "DataFrame",
    "GeoDataFrame",
    "Series",
    "GeoSeries",
    "Tensor",
    "Parameter",
    "Buffer",
];
/// Rows and columns read at a time.
pub const ROWS: usize = 200;
pub const COLUMNS: usize = 100;
/// Shapes asked for at a stop: a list of thousands of tensors stays as it is.
const MOST: usize = 200;

pub(super) fn has_table(type_name: Option<&str>) -> bool {
    type_name.and_then(|t| t.rsplit('.').next()).is_some_and(|t| TYPES.contains(&t))
}

/// The expression that gives what `function` of [`SOURCE`] makes of `values`, expressions of the frame. They are
/// evaluated outside the lambda, whose body sees no local names.
fn call(function: &str, values: &[&str], rest: &str) -> String {
    // A JSON string is a Python string too.
    let source = serde_json::Value::from(SOURCE);
    let values = values.iter().map(|v| format!("({v}), ")).collect::<String>();
    format!(
        "(lambda a, n: (__import__('builtins').exec({source}, n), n['answer'](n['{function}'], *a, {rest}))[1])(({values}), {{}})"
    )
}

/// The answer in the string the debugger shows.
fn answer<T: serde::de::DeserializeOwned>(value: &str) -> IdeResult<T> {
    use base64::Engine;
    #[derive(Deserialize)]
    struct Failed {
        error: String,
    }
    let text = value.trim().trim_matches(['\'', '"']);
    let json = base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|_| IdeError::invalid(super::dbgdata::one_line(value, 300)))?;
    if let Ok(failed) = serde_json::from_slice::<Failed>(&json) {
        return Err(IdeError::invalid(failed.error));
    }
    serde_json::from_slice(&json).map_err(|e| IdeError::internal(e.to_string()))
}

/// The part of a value that is shown.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Part {
    #[serde(rename = "type")]
    pub type_name: String,
    pub shape: Vec<usize>,
    /// `(3, 4) float64`.
    pub summary: String,
    /// The type of its elements.
    pub kind: String,
    /// The indexes of the dimensions before the last two.
    pub at: Vec<usize>,
    pub rows: usize,
    pub columns: usize,
    pub names: Option<Vec<Option<String>>>,
    pub kinds: Option<Vec<String>>,
    pub index: Option<Vec<Option<String>>>,
    pub body: Vec<Vec<Option<String>>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Asked {
    at: Vec<usize>,
    row: usize,
    column: usize,
}

/// The names, types and cells of the grid: numbers from 0 for columns without names, and the index of a data frame as
/// the first column unless it only counts the rows.
fn cells(part: &Part, row: usize, column: usize) -> (Vec<String>, Vec<String>, Vec<Vec<Option<String>>>) {
    let width = part.columns.saturating_sub(column).min(COLUMNS);
    let mut names: Vec<String> = match &part.names {
        Some(names) => names.iter().map(|n| n.clone().unwrap_or_else(|| "None".into())).collect(),
        None => (column..column + width).map(|c| c.to_string()).collect(),
    };
    let mut kinds = part.kinds.clone().unwrap_or_else(|| vec![part.kind.clone(); names.len()]);
    let mut body = part.body.clone();
    let counts = |(i, text): (usize, &Option<String>)| text.as_deref() == Some(&(row + i).to_string());
    if let Some(index) = part.index.as_ref().filter(|index| !index.iter().enumerate().all(counts)) {
        names.insert(0, "index".into());
        kinds.insert(0, String::new());
        for (line, text) in body.iter_mut().zip(index) {
            line.insert(0, text.clone());
        }
    }
    (names, kinds, body)
}

/// `0, 3, :, :`: the indexes that are chosen, a colon for each of the two dimensions shown.
fn slice_text(at: &[usize]) -> String {
    at.iter().map(usize::to_string).chain([":".to_owned(), ":".to_owned()]).collect::<Vec<_>>().join(", ")
}

/// The indexes of a typed slice of a value with `shape`; what is wrong with it else.
fn parse_slice(text: &str, shape: &[usize]) -> Result<Vec<usize>, String> {
    let text = text.trim().trim_start_matches('[').trim_end_matches(']');
    let mut parts: Vec<&str> = text.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    while parts.last() == Some(&":") {
        parts.pop();
    }
    let free = shape.len().saturating_sub(2);
    if parts.len() > free {
        return Err(locale::message("Only the first {number} dimensions take an index", "number", &free.to_string()));
    }
    let mut out = vec![0; free];
    for (i, part) in parts.iter().enumerate() {
        let size = shape[i] as i64;
        let index = part.parse::<i64>().ok().map(|n| if n < 0 { n + size } else { n });
        out[i] = index.filter(|n| (0..size).contains(n)).ok_or_else(|| {
            locale::messages(
                "'{text}' is not an index of a dimension of size {size}",
                &[("text", part), ("size", &size.to_string())],
            )
        })? as usize;
    }
    Ok(out)
}

impl Debugger {
    /// The session whose values the selected frame has, while it stands and runs Python.
    fn python_stop(&self) -> Option<(DebugSessionId, i64)> {
        let s = self.current().filter(|s| !s.running && s.adapter == "debugpy")?;
        Some((s.id, self.frame_id()?))
    }

    fn ask_python<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        (id, frame): (DebugSessionId, i64),
        expression: String,
        cx: &mut App,
    ) -> Task<IdeResult<T>> {
        self.backend.call_trusted(cx, move |host, _| async move {
            // Other contexts cut a long string.
            let context = Some("clipboard".to_owned());
            answer(&ops::debug::debug_evaluate_in(&host, id, Some(frame), expression, context).await?.value)
        })
    }

    /// Asks for the shapes of the arrays listed in Variables and Watches that have none yet.
    pub(super) fn fetch_shapes(&mut self, cx: &mut Context<Self>) {
        let Some(stop) = self.python_stop() else { return };
        let Some(s) = self.current() else { return };
        let epoch = s.epoch;
        let mut asked: Vec<(Option<Vec<usize>>, String)> = Vec::new();
        for (path, _, node) in super::flatten(&s.scopes, self.pins()) {
            if node.shape.is_none()
                && has_table(node.type_name.as_deref())
                && let Some(expression) = self.menu_expression(&DbgMenu::Variable(path.clone()))
            {
                asked.push((Some(path), expression));
            }
        }
        let watches = s.watches.iter().filter(|n| n.shape.is_none() && has_table(n.type_name.as_deref()));
        asked.extend(watches.map(|n| (None, n.name.clone())));
        asked.truncate(MOST);
        if asked.is_empty() {
            return;
        }
        let expressions: Vec<&str> = asked.iter().map(|(_, e)| e.as_str()).collect();
        let task = self.ask_python::<Vec<String>>(stop, call("summaries", &expressions, ""), cx);
        cx.spawn(async move |this, cx| {
            // Without an answer the values stay as the adapter wrote them.
            let Ok(shapes) = task.await else { return };
            this.update(cx, |this, cx| {
                let s = this.session_mut(stop.0);
                if s.epoch != epoch {
                    return;
                }
                for ((path, expression), shape) in asked.into_iter().zip(shapes) {
                    let node = match path {
                        Some(path) => node_at(&mut s.scopes, &path),
                        None => s.watches.iter_mut().find(|n| n.name == expression),
                    };
                    if let Some(node) = node {
                        node.shape = Some(shape);
                    }
                }
                this.sync_values(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The expression of a row whose value has a table.
    pub(super) fn table_expression(&self, menu: &DbgMenu) -> Option<String> {
        self.python_stop()?;
        let s = self.current()?;
        let node = match menu {
            DbgMenu::Variable(path) => node_in(&s.scopes, path),
            DbgMenu::Watch(i) => s.watches.iter().find(|n| Some(&n.name) == self.saved.watches.get(*i)),
            _ => None,
        };
        node.filter(|n| has_table(n.type_name.as_deref()))?;
        self.menu_expression(menu)
    }

    /// View as Table on the selected row of Variables or Watches.
    pub fn view_selected_as_table(&mut self, cx: &mut Context<Self>) {
        let menu = match (&self.selected_var, self.selected_watch) {
            (Some(path), _) => DbgMenu::Variable(path.clone()),
            (None, Some(i)) => DbgMenu::Watch(i),
            _ => return,
        };
        self.view_as_table(&menu, cx);
    }

    pub(super) fn view_as_table(&mut self, menu: &DbgMenu, cx: &mut Context<Self>) {
        let (Some(expression), Some(ws)) = (self.table_expression(menu), self.workspace.clone()) else { return };
        let (Some(window), debugger) = (Workspace::window_of(&ws, cx), cx.entity()) else { return };
        // The workspace may be what asked.
        cx.defer(move |cx| {
            window
                .update(cx, |_, window, cx| ws.update(cx, |w, cx| w.open_array(debugger, expression, window, cx)).ok())
                .ok();
        });
    }
}

pub struct ArrayView {
    debugger: Entity<Debugger>,
    session: Option<DebugSessionId>,
    pub expression: String,
    grid: Entity<Grid>,
    slice: Entity<InputState>,
    window: AnyWindowHandle,
    asked: Asked,
    pub part: Option<Part>,
    pub error: Option<String>,
    /// The stop the part was read at; another one reads it again.
    place: Option<super::evaluate::Place>,
    task: Option<Task<()>>,
    _subs: [Subscription; 2],
}

pub fn tab_key(expression: &str) -> String {
    format!("array:{expression}")
}

impl ArrayView {
    pub fn new(debugger: Entity<Debugger>, expression: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend = debugger.read(cx).backend.clone();
        let grid = cx.new(|cx| Grid::new(backend, ide_db::DbDriver::Sqlite, false, cx));
        let slice = cx.new(|cx| InputState::new(window, cx));
        let subs = [
            cx.observe(&debugger, |this, _, cx| this.follow(cx)),
            cx.subscribe_in(&slice, window, |this, slice, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let text = slice.read(cx).value().to_string();
                    this.choose(&text, cx);
                }
            }),
        ];
        let session = debugger.read(cx).active;
        let mut this = Self {
            debugger,
            session,
            expression,
            grid,
            slice,
            window: window.window_handle(),
            asked: Asked::default(),
            part: None,
            error: None,
            place: None,
            task: None,
            _subs: subs,
        };
        this.follow(cx);
        this
    }

    /// The same expression in the session that is debugged now.
    pub fn reopen(&mut self, cx: &mut Context<Self>) {
        self.session = self.debugger.read(cx).active;
        self.follow(cx);
    }

    pub fn grid(&self) -> &Entity<Grid> {
        &self.grid
    }

    /// Whether the program stands where the part was read.
    fn current(&self, cx: &App) -> bool {
        self.place.is_some() && self.debugger.read(cx).place() == self.place
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let place = self.debugger.read(cx).place().filter(|p| Some(p.0) == self.session);
        if place.is_some() && place != self.place {
            self.place = place;
            self.read(cx);
        }
        cx.notify();
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let Some(stop) = self.debugger.read(cx).python_stop().filter(|s| Some(s.0) == self.session) else { return };
        let asked = self.asked.clone();
        let rest = format!("{:?}, {}, {ROWS}, {}, {COLUMNS}", asked.at, asked.row, asked.column);
        let expression = call("table", &[&self.expression], &rest);
        let task = self.debugger.update(cx, |d, cx| d.ask_python::<Part>(stop, expression, cx));
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.task = None;
                match result {
                    // The value got smaller since: its beginning.
                    Ok(part) if asked != Asked::default() && part.body.is_empty() && part.rows > 0 => {
                        this.asked = Asked::default();
                        this.read(cx);
                    }
                    Ok(part) => this.show(part, cx),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn show(&mut self, part: Part, cx: &mut Context<Self>) {
        self.error = None;
        let same = self.part.as_ref().is_some_and(|p| p.shape == part.shape) && self.asked.at == part.at;
        self.asked.at = part.at.clone();
        let (names, kinds, body) = cells(&part, self.asked.row, self.asked.column);
        let first = self.asked.row;
        self.grid.update(cx, |g, cx| g.set_table(names, kinds, body, first, same, cx));
        let text = slice_text(&part.at);
        self.part = Some(part);
        if self.slice.read(cx).value() != text {
            let (slice, window) = (self.slice.clone(), self.window);
            cx.defer(move |cx| {
                window.update(cx, |_, window, cx| slice.update(cx, |s, cx| s.set_value(text, window, cx))).ok();
            });
        }
    }

    /// Shows the two last dimensions at the typed indexes of the others.
    pub fn choose(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(part) = &self.part else { return };
        match parse_slice(text, &part.shape) {
            Ok(at) => {
                self.asked = Asked { at, row: 0, column: 0 };
                self.error = None;
                self.read(cx);
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// Another page of rows (`down`) or columns (`right`).
    pub fn turn(&mut self, down: i32, right: i32, cx: &mut Context<Self>) {
        let Some(part) = &self.part else { return };
        let to = |from: usize, by: i32, step: usize, all: usize| {
            let to = from as i64 + i64::from(by) * step as i64;
            usize::try_from(to).ok().filter(|to| *to < all.max(1))
        };
        let row = to(self.asked.row, down, ROWS, part.rows);
        let column = to(self.asked.column, right, COLUMNS, part.columns);
        if let (Some(row), Some(column)) = (row, column) {
            (self.asked.row, self.asked.column) = (row, column);
            self.read(cx);
        }
    }
}

impl Focusable for ArrayView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.grid.read(cx).focus_handle(cx)
    }
}

impl Render for ArrayView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let live = self.current(cx);
        let (rows, columns) = self.part.as_ref().map_or((0, 0), |p| (p.rows, p.columns));
        let range = |label: &str, from: usize, step: usize, all: usize| {
            let to = (from + step).min(all);
            let values = [from.min(all), to.saturating_sub(1), all].map(|n| n.to_string());
            locale::messages(label, &[("first", &values[0]), ("last", &values[1]), ("all", &values[2])])
        };
        let button = |id: &'static str, label: &str, on: bool| {
            Button::new(id).debug_selector(move || id.into()).small().ghost().label(locale::text(label)).disabled(!on)
        };
        let Asked { row, column, .. } = self.asked;
        let ready = live && self.task.is_none();
        let sliced = self.part.as_ref().is_some_and(|p| p.shape.len() > 2);
        let title = self.part.as_ref().map(|p| format!("{} {}", p.type_name, p.summary)).unwrap_or_default();
        let note = (!live && self.part.is_some())
            .then(|| locale::text("The program went on: the values are of the last stop."));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_color(p.fg)
            .text_size(metrics::fs_ui())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(p.border)
                    .child(div().flex_none().max_w(relative(0.4)).truncate().child(self.expression.clone()))
                    .child(
                        div()
                            .debug_selector(|| "array-shape".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(p.fg_muted)
                            .child(title),
                    )
                    .when(sliced, |d| {
                        d.child(div().text_color(p.fg_muted).child(locale::text("Slice:")))
                            .child(div().w(px(140.)).child(Input::new(&self.slice).small()))
                    })
                    .when(columns > COLUMNS, |d| {
                        d.child(div().text_color(p.fg_muted).child(range(
                            "Columns {first}\u{2013}{last} of {all}",
                            column,
                            COLUMNS,
                            columns,
                        )))
                        .child(
                            button("array-left", "Previous", ready && column > 0)
                                .on_click(cx.listener(|this, _, _, cx| this.turn(0, -1, cx))),
                        )
                        .child(
                            button("array-right", "Next", ready && column + COLUMNS < columns)
                                .on_click(cx.listener(|this, _, _, cx| this.turn(0, 1, cx))),
                        )
                    })
                    .when(rows > ROWS, |d| {
                        d.child(div().text_color(p.fg_muted).child(range(
                            "Rows {first}\u{2013}{last} of {all}",
                            row,
                            ROWS,
                            rows,
                        )))
                        .child(
                            button("array-up", "Previous", ready && row > 0)
                                .on_click(cx.listener(|this, _, _, cx| this.turn(-1, 0, cx))),
                        )
                        .child(
                            button("array-down", "Next", ready && row + ROWS < rows)
                                .on_click(cx.listener(|this, _, _, cx| this.turn(1, 0, cx))),
                        )
                    }),
            )
            .children(note.map(|note| {
                div().debug_selector(|| "array-stale".into()).px_3().py_1().text_color(p.fg_muted).child(note)
            }))
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "array-error".into()).px_3().py_1().text_color(p.danger).child(e))
            })
            .child(div().flex_1().min_h_0().child(self.grid.clone()))
    }
}

impl Node {
    /// The type with the shape of an array behind it: `ndarray (3, 4) float64`.
    pub(super) fn shaped_type(&self) -> Option<String> {
        let name = crate::debugger::dbgdata::short_type(self.type_name.as_deref()?);
        Some(match self.shape.as_deref().filter(|s| !s.is_empty()) {
            Some(shape) => format!("{name} {shape}"),
            None => name,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// What `values` of a program that starts with `setup` answer to `function`; None where `python3` lacks a module.
    fn run(setup: &str, function: &str, values: &[&str], rest: &str) -> Option<String> {
        let python = if cfg!(windows) { "python" } else { "python3" };
        let program = format!(
            "import sys\nsys.stdout.reconfigure(encoding='utf-8')\n{setup}\ndef f(local):\n    return eval(sys.argv[1])\nprint(repr(f(3)))\n"
        );
        ide_core::needs::works("python3", python, &["--version"]).then_some(())?;
        let out =
            std::process::Command::new(python).args(["-c", &program, &call(function, values, rest)]).output().ok()?;
        let problem = String::from_utf8_lossy(&out.stderr);
        if problem.contains("ModuleNotFoundError") {
            ide_core::needs::skipped("pandas", problem.trim());
            return None;
        }
        assert!(out.status.success(), "{problem}");
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Stands for a tensor on a device: the calls `_plain` makes of one, in the order PyTorch needs them.
    const TENSOR: &str = r#"
class Tensor:
    def __init__(self, rows, grad=True, device="cuda:0"):
        self.rows, self.requires_grad, self.device = rows, grad, device
        self.dtype, self.layout = "torch.bfloat16", "torch.strided"
    @property
    def shape(self):
        out, at = [], self.rows
        while isinstance(at, list): out.append(len(at)); at = at[0] if at else None
        return tuple(out)
    def detach(self): return Tensor(self.rows, False, self.device)
    def cpu(self): assert not self.requires_grad; return Tensor(self.rows, False, "cpu")
    def resolve_conj(self): return self
    def resolve_neg(self): return self
    def numpy(self): raise TypeError("Got unsupported ScalarType BFloat16")
    def tolist(self): assert self.device == "cpu"; return self.rows
    def __getitem__(self, key):
        key = key if isinstance(key, tuple) else (key,)
        def cut(at, key):
            if not key: return at
            head, rest = key[0], key[1:]
            return [cut(x, rest) for x in at[head]] if isinstance(head, slice) else cut(at[head], rest)
        return Tensor(cut(self.rows, list(key)), self.requires_grad, self.device)
"#;

    #[test]
    fn a_tensor_is_read_through_main_memory_a_slice_at_a_time() {
        let setup = format!("{TENSOR}\nt = Tensor([[[1.5, 2.0], [3.0, 4.0]], [[5.0, 6.0], [7.0, 8.0]]])");
        let Some(out) = run(&setup, "table", &["t"], "[1], 1, 5, 0, 1") else { return };
        let part: Part = answer(&out).unwrap();
        assert_eq!(part.summary, "(2, 2, 2) bfloat16 cuda:0 grad");
        assert_eq!((part.at.as_slice(), part.rows, part.columns), ([1].as_slice(), 2, 2));
        assert_eq!(part.body, [[Some("7.0".to_owned())]]);
        let out = run(&setup, "summaries", &["t", "local"], "").unwrap();
        assert_eq!(answer::<Vec<String>>(&out).unwrap(), ["(2, 2, 2) bfloat16 cuda:0 grad", ""]);
        let out = run("", "table", &["local"], "[], 0, 1, 0, 1").unwrap();
        assert!(answer::<Part>(&out).unwrap_err().message.contains("has no attribute 'shape'"));
        assert!(answer::<Part>("name 'x' is not defined").unwrap_err().message.contains("not defined"));
    }

    #[test]
    fn a_data_frame_keeps_its_names_index_and_missing_values() {
        let setup = "import pandas as pd\nd = pd.DataFrame({'имя': ['я', 'б'], 'x': [1, 2]}, index=['р1', 'р2'])";
        let Some(out) = run(setup, "table", &["d"], "[], 1, 5, 0, 9") else { return };
        let part: Part = answer(&out).unwrap();
        let (names, kinds, body) = cells(&part, 1, 0);
        assert_eq!(names, ["index", "имя", "x"]);
        assert_eq!(kinds[2], "int64");
        assert_eq!(body, [["р2", "б", "2"].map(|t| Some(t.to_owned()))]);
    }

    #[test]
    fn an_index_that_counts_the_rows_is_no_column() {
        let part = Part {
            kind: "float32".into(),
            rows: 7,
            columns: 2,
            index: Some(vec![Some("5".into()), Some("6".into())]),
            body: vec![vec![None, None]; 2],
            ..Default::default()
        };
        let (names, kinds, body) = cells(&part, 5, 0);
        assert_eq!(
            (names.as_slice(), kinds.as_slice()),
            (["0", "1"].map(String::from).as_slice(), ["float32", "float32"].map(String::from).as_slice())
        );
        assert_eq!(body[0].len(), 2);
        assert_eq!(cells(&part, 0, 0).0[0], "index");
    }

    #[test]
    fn a_slice_names_all_dimensions_but_the_last_two() {
        let shape = [4, 3, 5, 6];
        assert_eq!(parse_slice("2, -1, :, :", &shape), Ok(vec![2, 2]));
        assert_eq!(parse_slice("[1]", &shape), Ok(vec![1, 0]));
        assert_eq!(parse_slice("", &shape), Ok(vec![0, 0]));
        assert_eq!(slice_text(&[2, 2]), "2, 2, :, :");
        for wrong in ["4", "x", "0, 0, 1", ":, 1"] {
            assert!(parse_slice(wrong, &shape).is_err(), "{wrong}");
        }
    }

    #[test]
    fn only_arrays_are_asked_for_their_shape() {
        assert!(has_table(Some("numpy.ndarray")) && has_table(Some("Tensor")) && has_table(Some("DataFrame")));
        assert!(!has_table(Some("list")) && !has_table(Some("SeriesGroupBy")) && !has_table(None));
    }
}
