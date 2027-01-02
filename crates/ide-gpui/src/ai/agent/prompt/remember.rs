//! What new tasks were last started with, remembered per project: the agent, its settings and where the task works. A
//! project without its own choice takes only the agent and model used last.

use crate::ai::agent::{AgentPanel, Backend};
use gpui_kit::*;
use ide_agent::Isolation;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const KEY: &str = "agent.newTask";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Choice {
    provider: Option<String>,
    config: BTreeMap<String, String>,
    isolation: Isolation,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Remembered {
    projects: BTreeMap<String, Choice>,
    last: Choice,
}

impl Remembered {
    fn save(&mut self, project: String, choice: Choice, model: Option<&str>) {
        // Another project may be less trusted: how much the agent may do there doesn't follow along.
        self.last = Choice {
            provider: choice.provider.clone(),
            config: choice.config.iter().filter(|(id, _)| Some(id.as_str()) == model).map(clone_pair).collect(),
            isolation: Isolation::default(),
        };
        self.projects.insert(project, choice);
    }

    fn of(&self, project: &str) -> &Choice {
        self.projects.get(project).unwrap_or(&self.last)
    }
}

fn clone_pair((id, value): (&String, &String)) -> (String, String) {
    (id.clone(), value.clone())
}

impl AgentPanel {
    fn project_key(&self) -> Option<String> {
        self.backend.host.project_root(&self.backend.window).ok().map(|root| root.display().to_string())
    }

    /// Keeps the new task's settings for the next one in this project.
    pub(super) fn remember_new_task(&self, cx: &App) {
        let Some(project) = self.project_key() else { return };
        let model = self
            .catalog
            .as_ref()
            .and_then(|c| c.config.iter().find(|o| o.category.as_deref() == Some("model")).map(|o| o.id.as_str()));
        let choice =
            Choice { provider: self.provider.clone(), config: self.new_config.clone(), isolation: self.isolation };
        let mut all = self.remembered(cx);
        all.save(project, choice, model);
        crate::app::session::ui_store(&self.backend.dirs.data, KEY, &all);
        if self.backend.is_remote() {
            let app = Backend::data_dir(cx);
            let here: Remembered = crate::app::session::ui_load(&app, KEY).unwrap_or_default();
            crate::app::session::ui_store(&app, KEY, &Remembered { last: all.last, ..here });
        }
    }

    /// What each project was given lies with the data of its machine: another one may have a folder of the same path,
    /// and what an agent may do there is not to follow along. The agent and model used last are one for all.
    fn remembered(&self, cx: &App) -> Remembered {
        let own: Remembered = crate::app::session::ui_load(&self.backend.dirs.data, KEY).unwrap_or_default();
        if !self.backend.is_remote() {
            return own;
        }
        let here: Remembered = crate::app::session::ui_load(&Backend::data_dir(cx), KEY).unwrap_or_default();
        Remembered { last: here.last, ..own }
    }

    /// Once per project, when its agents are known: brings the remembered settings back.
    pub(in crate::ai::agent) fn restore_new_task(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project_key().filter(|_| !self.restored && !self.providers.is_empty()) else { return };
        self.restored = true;
        let choice = self.remembered(cx).of(&project).clone();
        self.set_isolation(choice.isolation, cx);
        if self.providers.iter().any(|p| p.installed && self.offers(&p.id) && Some(&p.id) == choice.provider.as_ref()) {
            self.provider = choice.provider;
            self.new_config = choice.config;
        }
    }

    /// New tasks start with agent `id`.
    pub(in crate::ai::agent) fn choose_provider(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.provider.as_deref() != Some(id) {
            self.new_config.clear();
        }
        self.provider = Some(id.to_owned());
        self.load_catalog(cx);
        self.remember_new_task(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn another_project_takes_only_the_agent_and_model() {
        let config: BTreeMap<_, _> =
            [("model", "smart"), ("mode", "bypass")].map(|(k, v)| (k.to_owned(), v.to_owned())).into();
        let choice = Choice { provider: Some("codex".into()), config, isolation: Isolation::Worktree };
        let mut all = Remembered::default();
        all.save("/a".into(), choice.clone(), Some("model"));
        assert_eq!(all.of("/a"), &choice);
        let other = all.of("/b");
        assert_eq!(other.provider.as_deref(), Some("codex"));
        assert_eq!(other.config.keys().collect::<Vec<_>>(), ["model"]);
        assert_eq!(other.isolation, Isolation::Local);
    }
}
