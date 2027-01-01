//! Evaluate Expression (Alt+F8): a box over the window with an expression field and its result as a tree. The IDE stays
//! usable beside it: it evaluates in the frame selected at that moment, and closes with the last session.

use super::*;
use crate::ui::theme::metrics;

/// Where an expression is evaluated: another one makes a shown result outdated.
pub(super) type Place = (DebugSessionId, u64, Option<i64>);

/// The result of the box, and where it was read.
#[derive(Default)]
pub(super) struct Evaluation {
    node: Option<Node>,
    at: Option<Place>,
    /// Counts what was asked: an earlier answer that arrives late is dropped.
    asked: u64,
}

pub struct EvaluateBox {
    debugger: Entity<Debugger>,
    field: Entity<ExprField>,
    /// Where it was dragged; centred before.
    at: Option<Point<Pixels>>,
    /// From the box's corner to the pointer while it is dragged by its title.
    grab: Option<Point<Pixels>>,
    place: Option<Place>,
    focus: FocusHandle,
    /// What had the focus before the box took it.
    restore: Option<FocusHandle>,
    _subs: [Subscription; 2],
}

/// Opens the box with `seed`, else with the variable or watch selected in the Debug window. An open one takes the
/// expression.
pub fn open_evaluate(debugger: Entity<Debugger>, seed: Option<String>, window: &mut Window, cx: &mut App) {
    let seed = seed.or_else(|| {
        let d = debugger.read(cx);
        d.panel_focus.as_ref().filter(|f| f.contains_focused(window, cx))?;
        let watch = d.selected_watch.map(DbgMenu::Watch);
        d.menu_expression(&watch.or_else(|| d.selected_var.clone().map(DbgMenu::Variable))?)
    });
    let shown = debugger.read(cx).evaluate_box.clone().unwrap_or_else(|| {
        let shown = cx.new(|cx| EvaluateBox::new(debugger.clone(), window, cx));
        debugger.update(cx, |d, cx| {
            d.evaluation = Evaluation::default();
            d.evaluate_box = Some(shown.clone());
            cx.notify();
        });
        shown
    });
    let field = shown.read(cx).field.clone();
    if let Some(seed) = seed {
        debugger.update(cx, |d, _| d.evaluation = Evaluation::default());
        field.update(cx, |f, cx| f.set_text(&seed, window, cx));
    }
    window.defer(cx, move |window, cx| field.update(cx, |f, cx| f.input().update(cx, |s, cx| s.focus(window, cx))));
}

impl Debugger {
    pub(super) fn place(&self) -> Option<Place> {
        self.current().filter(|s| !s.running).map(|s| (s.id, s.stops, self.frame_id()))
    }

    pub fn evaluate_box(&self) -> Option<&Entity<EvaluateBox>> {
        self.evaluate_box.as_ref()
    }

    /// The adapter forgets the objects of a stop and may give their ids to others: what was loaded stays readable, and
    /// nothing more is read.
    fn outdated(&self) -> bool {
        self.evaluation.at != self.place()
    }

    /// Evaluates for the box: the result is a tree that opens like the variables.
    pub fn evaluate_tree(&mut self, expr: String, cx: &mut Context<Self>) {
        let (Some(id), expr) = (self.active, expr.trim().to_owned()) else { return };
        let (frame, at) = (self.frame_id(), self.place());
        self.remember(false, &expr);
        self.evaluation.asked += 1;
        let mine = self.evaluation.asked;
        let (asked, context) = (expr.clone(), self.eval_context(id));
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_evaluate_in(&host, id, frame, asked, context).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.evaluation.asked != mine {
                    return;
                }
                this.evaluation.at = at;
                this.evaluation.node = Some(match result {
                    Ok(v) => Node { name: expr, ..Node::from(v) },
                    Err(e) => Node::text(&expr, e.message),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn eval_rows(&self) -> Vec<(Vec<usize>, usize, String, String, bool, bool)> {
        let outdated = self.outdated();
        self.evaluation.node.as_ref().map_or_else(Vec::new, |n| {
            flatten(std::slice::from_ref(n), &Default::default())
                .into_iter()
                .map(|(p, d, n)| {
                    let value = self.current().map_or_else(|| n.value.clone(), |s| s.labelled(n));
                    let opens = n.reference > 0 && (!outdated || n.children.is_some());
                    (p, d, n.name.clone(), value, opens, n.open)
                })
                .collect()
        })
    }

    pub fn toggle_eval(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        let (outdated, mine) = (self.outdated(), self.evaluation.asked);
        let Some(id) = self.active else { return };
        let Some(root) = self.evaluation.node.as_mut() else { return };
        let Some(node) = node_at(std::slice::from_mut(root), &path) else { return };
        if outdated && node.children.is_none() {
            return;
        }
        node.open = !node.open;
        if node.open && node.children.is_none() && node.reference > 0 {
            let reference = node.reference;
            let task = self.backend.call_trusted(cx, move |host, _| async move {
                ops::debug::debug_variables(&host, id, reference).await
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    if this.evaluation.asked == mine
                        && let Some(root) = this.evaluation.node.as_mut()
                        && let Some(node) = node_at(std::slice::from_mut(root), &path)
                    {
                        node.children = Some(match result {
                            Ok(vars) => vars.into_iter().map(Node::from).collect(),
                            Err(e) => vec![Node::text("error", e.message)],
                        });
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }
}

impl EvaluateBox {
    fn new(debugger: Entity<Debugger>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| ExprField::new("Expression", false, false, debugger.clone(), window, cx).code(cx));
        let submitted = cx.subscribe(&field, |this, _, event: &ExprEvent, cx| {
            if let ExprEvent::Submit(text) = event {
                this.debugger.update(cx, |d, cx| d.evaluate_tree(text.clone(), cx));
            }
        });
        let changed = cx.observe_in(&debugger, window, |this, debugger, window, cx| {
            let debugger = debugger.read(cx);
            if !debugger.is_live() {
                return cx.defer_in(window, |this, window, cx| this.close(window, cx));
            }
            // What completes an expression in one frame isn't for the next.
            let place = debugger.place();
            if std::mem::replace(&mut this.place, place) != place {
                this.field.update(cx, |f, cx| f.close_list(cx));
            }
            cx.notify();
        });
        Self {
            place: debugger.read(cx).place(),
            field,
            at: None,
            grab: None,
            focus: cx.focus_handle(),
            restore: window.focused(cx),
            debugger,
            _subs: [submitted, changed],
        }
    }

    pub fn field(&self) -> &Entity<ExprField> {
        &self.field
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus.contains_focused(window, cx)
            && let Some(focus) = self.restore.take()
        {
            window.focus(&focus, cx);
        }
        self.debugger.update(cx, |d, cx| {
            d.evaluate_box = None;
            d.evaluation = Evaluation::default();
            cx.notify();
        });
    }
}

impl Render for EvaluateBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        const WIDTH: Pixels = px(560.);
        let p = *theme::palette(cx);
        let area = window.viewport_size();
        let width = WIDTH.min(area.width - px(16.));
        let at = self.at.unwrap_or_else(|| point((area.width - width) / 2., area.height * 0.15));
        // Its title stays within reach, however small the window becomes.
        let at = point(
            at.x.clamp(px(8.), (area.width - width - px(8.)).max(px(8.))),
            at.y.clamp(px(8.), (area.height - px(80.)).max(px(8.))),
        );
        let rows: Vec<_> = self.debugger.read(cx).eval_rows();
        let rows =
            rows.into_iter().enumerate().map(|(i, (path, depth, name, value, expandable, open))| {
                div()
                    .id(("eval-row", i))
                    .pl(px(8. + 12. * depth as f32))
                    .flex()
                    .flex_row()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .child(div().w(px(10.)).child(match (expandable, open) {
                        (false, _) => "",
                        (_, true) => "\u{25be}",
                        _ => "\u{25b8}",
                    }))
                    .child(div().child(name))
                    .child(div().flex_1().text_color(p.fg_muted).child(value))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.debugger.update(cx, |d, cx| d.toggle_eval(path.clone(), cx))
                    }))
            });
        let title = div()
            .id("evaluate-title")
            .debug_selector(|| "evaluate-title".into())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(crate::app::locale::text("Evaluate")))
            .child(
                div()
                    .id("evaluate-close")
                    .debug_selector(|| "evaluate-close".into())
                    .size(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::control_radius())
                    .hover(|d| d.bg(p.toolbar_hover))
                    .tooltip(theme::tooltip("Close".to_owned()))
                    .child(crate::ui::icons::icon("close", px(16.), cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, _| this.grab = Some(event.position - at)),
            );
        let shown = div()
            .id("evaluate-box")
            .debug_selector(|| "evaluate-box".into())
            .key_context("EvaluateBox")
            .track_focus(&self.focus)
            .absolute()
            .left(at.x)
            .top(at.y)
            .w(width)
            .occlude()
            .flex()
            .flex_col()
            .gap_2()
            .p(px(12.))
            .rounded(metrics::DIALOG_RADIUS)
            .border_1()
            .border_color(p.border_popup)
            .bg(p.popup)
            .shadow(theme::popup_shadow(theme::is_dark(cx)))
            .text_color(p.fg)
            .text_size(metrics::fs_ui())
            // The field takes Escape first, to close its list.
            .on_action(
                cx.listener(|this, _: &crate::debugger::exprfield::ExprClose, window, cx| this.close(window, cx)),
            )
            .child(title)
            .child(self.field.clone())
            .child(div().id("eval-tree").min_h(px(120.)).max_h(px(320.)).overflow_y_scroll().children(rows));
        // While the box is dragged the pointer may leave it.
        let drag = self.grab.map(|grab| {
            div()
                .absolute()
                .size_full()
                .occlude()
                .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                    match event.pressed_button {
                        Some(MouseButton::Left) => this.at = Some(event.position - grab),
                        _ => this.grab = None,
                    }
                    cx.notify();
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.grab = None;
                        cx.notify();
                    }),
                )
        });
        let layer = div().absolute().top_0().left_0().w(area.width).h(area.height).child(shown).children(drag);
        deferred(layer).with_priority(1)
    }
}
