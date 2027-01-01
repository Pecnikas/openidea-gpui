//! Version Control › Commit › Generate messages with: the agent, or the model of a provider, that Generate Commit
//! Message with Agent asks.

use crate::app::locale::text as tr;
use crate::config::settings::{Draft, Opt, PageScope};
use crate::vcs::git::commit::generate::{model_value, provider_of, provider_value};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::*;
use ide_agent::AgentProvider;
use ide_ai::AiService;
use ide_host::ops::agent as ops;

const AGENT: &str = "vcs.commit.agent";
const MODEL: &str = "vcs.commit.agentModel";
const EFFORT: &str = "vcs.commit.agentEffort";

/// What the row offers: the label, `vcs.commit.agent` and `vcs.commit.agentModel`.
pub type Choice = (SharedString, String, String);

pub(super) fn opt() -> Opt {
    Opt::custom("Generate messages with", &["agent", "ai", "model", "provider"], |draft, scope, window, cx| {
        let draft = draft.clone();
        window
            .use_keyed_state("settings-commit-agent", cx, |_, cx| CommitAgentRow::new(draft, scope, cx))
            .into_any_element()
    })
}

pub struct CommitAgentRow {
    draft: Entity<Draft>,
    scope: PageScope,
    agents: Vec<AgentProvider>,
    services: Vec<AiService>,
    _sub: Subscription,
}

impl CommitAgentRow {
    fn new(draft: Entity<Draft>, scope: PageScope, cx: &mut Context<Self>) -> Self {
        crate::config::settings::pages::build::cmake::remember(cx);
        let backend = draft.read(cx).backend().clone();
        let agents = backend.call(cx, |host, w| async move { ops::agent_providers(&host, &w).await });
        let services = backend.call(cx, |host, w| async move { ops::agent_model_services(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let agents = agents.await.unwrap_or_default();
            let services = services.await.map(|c| c.services).unwrap_or_default();
            this.update(cx, |this, cx| {
                this.agents = agents.into_iter().filter(|a| a.installed).collect();
                this.services = services;
                cx.notify();
            })
            .ok();
        })
        .detach();
        let _sub = cx.observe(&draft, |_, _, cx| cx.notify());
        Self { draft, scope, agents: Vec::new(), services: Vec::new(), _sub }
    }

    fn value(&self, key: &str, cx: &App) -> String {
        self.draft.read(cx).get(key, self.scope).as_str().unwrap_or_default().to_owned()
    }

    /// The latest task's agent, the installed agents, and the enabled models of the providers.
    pub fn choices(&self, cx: &App) -> Vec<Choice> {
        let mut out = vec![(tr("The latest task's agent"), String::new(), String::new())];
        out.extend(self.agents.iter().map(|a| (a.name.clone().into(), a.id.clone(), String::new())));
        for service in &self.services {
            out.extend(service.models.iter().filter(|m| m.enabled).map(|m| {
                let label = format!("{} \u{b7} {}", service.name, m.id);
                (label.into(), provider_value(&service.id), model_value(m))
            }));
        }
        let (agent, model) = (self.value(AGENT, cx), self.value(MODEL, cx));
        if !out.iter().any(|c| Self::is(c, &agent, &model)) {
            out.push((agent.clone().into(), agent, model));
        }
        out
    }

    /// An agent stays chosen whatever model of it was set.
    fn is(choice: &Choice, agent: &str, model: &str) -> bool {
        choice.1 == agent && (provider_of(agent).is_none() || choice.2 == model)
    }

    pub fn choose(&mut self, choice: &Choice, cx: &mut Context<Self>) {
        let scope = self.scope;
        self.draft.update(cx, |d, cx| {
            d.set(AGENT, choice.1.clone().into(), scope, cx);
            d.set(MODEL, choice.2.clone().into(), scope, cx);
            d.set(EFFORT, "".into(), scope, cx);
        });
    }
}

impl Render for CommitAgentRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *crate::ui::theme::palette(cx);
        let choices = self.choices(cx);
        let (agent, model) = (self.value(AGENT, cx), self.value(MODEL, cx));
        let shown = choices.iter().find(|c| Self::is(c, &agent, &model)).map(|c| c.0.clone()).unwrap_or_default();
        let hint = if provider_of(&agent).is_some() {
            "The changes are sent straight to the provider's model, without starting an agent."
        } else {
            "The agent reads the changes in a short task that is removed again."
        };
        let view = cx.entity();
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .child(Button::new("commit-agent").label(shown).small().outline().dropdown_caret(true).dropdown_menu(
                move |mut menu: PopupMenu, _, _| {
                    for choice in choices.clone() {
                        let view = view.clone();
                        let checked = Self::is(&choice, &agent, &model);
                        menu = menu.item(
                            PopupMenuItem::new(choice.0.clone())
                                .checked(checked)
                                .on_click(move |_, _, cx| view.update(cx, |v, cx| v.choose(&choice, cx))),
                        );
                    }
                    menu
                },
            ))
            .child(div().text_size(crate::ui::theme::metrics::fs_small()).text_color(p.fg_muted).child(tr(hint)))
    }
}
