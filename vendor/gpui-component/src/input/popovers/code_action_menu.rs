use std::rc::Rc;

use gpui::{
    Action, AnyElement, App, AppContext, Context, DismissEvent, Empty, Entity, EventEmitter, Font,
    FontWeight, Half as _, Hsla, InteractiveElement as _, IntoElement, ParentElement, Pixels,
    Render, RenderOnce, SharedString, Styled, StyledText, Subscription, TextRun, WeakEntity, Window,
    deferred, div, prelude::FluentBuilder, px,
};
use gpui_base::TestSupportExt as _;
pub(crate) use gpui_base::input::CodeActionItem;

const MAX_MENU_WIDTH: Pixels = px(600.);
const MAX_MENU_HEIGHT: Pixels = px(480.);

use crate::{
    ActiveTheme, IndexPath, Selectable, actions, h_flex,
    input::{
        self, EditorState,
        popovers::{CaretAnchoredPopup, editor_popover},
    },
    list::{List, ListDelegate, ListEvent, ListState},
};

struct MenuDelegate {
    menu: Entity<CodeActionMenu>,
    items: Vec<Rc<CodeActionItem>>,
    selected_ix: usize,
    options: gpui_base::input::CodeActionMenuOptions,
}

impl MenuDelegate {
    fn set_items(&mut self, items: Vec<CodeActionItem>) {
        self.items = items.into_iter().map(Rc::new).collect();
        self.selected_ix = 0;
    }

    fn selected_item(&self) -> Option<&Rc<CodeActionItem>> {
        self.items.get(self.selected_ix)
    }
}

#[derive(IntoElement)]
struct MenuItem {
    ix: usize,
    item: Rc<CodeActionItem>,
    children: Vec<AnyElement>,
    selected: bool,
    options: gpui_base::input::CodeActionMenuOptions,
    /// OpenIDEA: first row of the other group (quick fixes, then the rest) gets a divider above.
    divider: bool,
}

fn is_quick_fix(item: &CodeActionItem) -> bool {
    item.action.kind.as_ref().is_some_and(|k| k.as_str().starts_with("quickfix"))
}

impl MenuItem {
    fn new(
        ix: usize,
        item: Rc<CodeActionItem>,
        options: gpui_base::input::CodeActionMenuOptions,
        divider: bool,
    ) -> Self {
        Self {
            options,
            divider,
            ix,
            item,
            children: vec![],
            selected: false,
        }
    }
}
impl Selectable for MenuItem {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl ParentElement for MenuItem {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}
impl RenderOnce for MenuItem {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let item = self.item;

        let highlights = vec![];
        let options = self.options;
        let bold = item.action.is_preferred == Some(true);

        h_flex()
            .id(self.ix)
            .debug_selector(move || format!("code-action-{}", self.ix))
            .gap(px(6.))
            .px(px(6.))
            .h(options.row_height)
            .items_center()
            .text_size(options.text_size)
            .when_some(options.font_family, |this, font| this.font_family(font))
            .when(bold, |this| this.font_weight(gpui::FontWeight::SEMIBOLD))
            .when(self.divider, |this| this.border_t_1().border_color(cx.theme().border))
            .rounded(cx.theme().radius.half())
            .hover(|this| this.bg(cx.theme().accent.opacity(0.8)))
            .when(self.selected, |this| {
                this.bg(cx.theme().tokens.list_active)
            })
            .children(options.icon.map(|icon| icon(&item.action, cx)))
            .child(
                div().child(StyledText::new(item.action.title.clone()).with_highlights(highlights)),
            )
            .children(self.children)
    }
}

impl EventEmitter<DismissEvent> for MenuDelegate {}

impl ListDelegate for MenuDelegate {
    type Item = MenuItem;

    fn items_count(&self, _: usize, _: &gpui::App) -> usize {
        self.items.len()
    }

    fn render_item(
        &mut self,
        ix: crate::IndexPath,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        let item = self.items.get(ix.row)?;
        let divider = ix.row > 0 && is_quick_fix(&self.items[ix.row - 1]) && !is_quick_fix(item);
        Some(MenuItem::new(ix.row, item.clone(), self.options, divider))
    }

    fn set_selected_index(
        &mut self,
        ix: Option<crate::IndexPath>,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        self.selected_ix = ix.map(|i| i.row).unwrap_or(0);
        cx.notify();
    }

    fn confirm(&mut self, _: bool, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        let Some(item) = self.selected_item() else {
            return;
        };

        self.menu.update(cx, |this, cx| {
            this.select_item(&item, window, cx);
        });
    }
}

/// A context menu for code completions and code actions.
pub struct CodeActionMenu {
    offset: usize,
    state: WeakEntity<EditorState>,
    list: Entity<ListState<MenuDelegate>>,
    open: bool,

    _subscriptions: Vec<Subscription>,
}

impl CodeActionMenu {
    /// Creates a new `CompletionMenu` with the given offset and completion items.
    ///
    /// NOTE: This element should not call from EditorState::new, unless that will stack overflow.
    pub(crate) fn new(
        state: Entity<EditorState>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let view = cx.entity();
            let menu = MenuDelegate {
                menu: view,
                items: vec![],
                selected_ix: 0,
                options: Default::default(),
            };

            let list = cx.new(|cx| ListState::new(menu, window, cx));

            let _subscriptions =
                vec![
                    cx.subscribe(&list, |this: &mut Self, _, ev: &ListEvent, cx| {
                        match ev {
                            ListEvent::Confirm(_) => {
                                this.hide(cx);
                            }
                            _ => {}
                        }
                        cx.notify();
                    }),
                ];

            Self {
                offset: 0,
                state: state.downgrade(),
                list,
                open: false,
                _subscriptions,
            }
        })
    }

    fn select_item(&mut self, item: &CodeActionItem, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.clone();
        let item = item.clone();

        cx.spawn_in(window, {
            async move |_, cx| {
                state.update_in(cx, |state, window, cx| {
                    state.perform_code_action(&item, window, cx);
                })
            }
        })
        .detach();

        self.hide(cx);
    }

    pub(crate) fn handle_action(
        &mut self,
        action: Box<dyn Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.open {
            return false;
        }

        if input::Enter::is_primary(&*action) {
            self.on_action_enter(window, cx);
        } else if action.partial_eq(&input::Escape) {
            cx.propagate();
            self.on_action_escape(window, cx);
        } else if action.partial_eq(&input::MoveUp) {
            cx.propagate();
            self.on_action_up(window, cx);
        } else if action.partial_eq(&input::MoveDown) {
            cx.propagate();
            self.on_action_down(window, cx);
        } else {
            cx.propagate();
            return false;
        }

        true
    }

    fn on_action_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.list.read(cx).delegate().selected_item().cloned() else {
            return;
        };
        self.select_item(&item, window, cx);
    }

    fn on_action_escape(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.hide(cx);
    }

    fn on_action_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |this, cx| {
            this.on_action_select_prev(&actions::SelectUp, window, cx)
        });
    }

    fn on_action_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |this, cx| {
            this.on_action_select_next(&actions::SelectDown, window, cx)
        });
    }

    /// Hide the completion menu and reset the trigger start offset.
    pub(crate) fn hide(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        let state = self.state.clone();
        cx.spawn(async move |_, cx| {
            let _ = state.update(cx, |state, cx| state.dismiss_code_action_overlay(cx));
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn show(
        &mut self,
        offset: usize,
        items: impl Into<Vec<CodeActionItem>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = items.into();
        self.offset = offset;
        self.open = true;
        let options = self
            .state
            .upgrade()
            .map(|state| state.read(cx).lsp().code_action_menu)
            .unwrap_or_default();
        // The list is as wide as the measured row: the one whose title takes the most room.
        let mut font = window.text_style().font();
        if let Some(family) = options.font_family {
            font.family = family.into();
        }
        let title_width = |item: &CodeActionItem| {
            let bold = item.action.is_preferred == Some(true);
            let weight = if bold { FontWeight::SEMIBOLD } else { FontWeight::default() };
            let text = SharedString::from(item.action.title.replace('\n', " "));
            let run = TextRun {
                len: text.len(),
                font: Font { weight, ..font.clone() },
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window.text_system().shape_line(text, options.text_size, &[run], None).width
        };
        let widths: Vec<Pixels> = items.iter().map(title_width).collect();
        let widest = (0..widths.len()).max_by_key(|&ix| widths[ix]).unwrap_or(0);
        self.list.update(cx, |this, cx| {
            this.delegate_mut().options = options;
            this.delegate_mut().set_items(items);
            this.set_selected_index(Some(IndexPath::new(0)), window, cx);
            this.set_item_to_measure_index(IndexPath::new(widest), window, cx);
        });

        cx.notify();
    }
}

impl Render for CodeActionMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return Empty.into_any_element();
        }

        if self.list.read(cx).delegate().items.is_empty() {
            self.open = false;
            return Empty.into_any_element();
        }

        // The anchor is resolved in the popup's deferred prepaint from the
        // input's current-frame geometry; the content below is built there.
        let list = self.list.clone();
        let menu = cx.weak_entity();

        deferred(CaretAnchoredPopup::new(
            self.state.clone(),
            move |anchor, window, cx| {
                let max_width = MAX_MENU_WIDTH.min(window.bounds().size.width - anchor.x);

                // A flex root measures to its contents; a block root would
                // stretch its outside-click hitbox across the viewport.
                div()
                    .flex()
                    .child(
                        editor_popover("code-action-menu", cx)
                            .test_support()
                            .max_w(max_width)
                            .min_w(px(120.))
                            .child(List::new(&list).max_h(MAX_MENU_HEIGHT)),
                    )
                    .on_mouse_down_out({
                        let menu = menu.clone();
                        move |_, _, cx: &mut App| {
                            if let Some(menu) = menu.upgrade() {
                                menu.update(cx, |menu, cx| menu.hide(cx));
                            }
                        }
                    })
                    .into_any_element()
            },
        ))
        .with_priority(gpui_base::POPUP_PRIORITY)
        .into_any_element()
    }
}
