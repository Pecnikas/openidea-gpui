//! Answers to what an agent asks, and the work it runs in the background.

use super::AgentManager;
use crate::automation;
use crate::conversation::async_questions;
use crate::model::{AgentBackgroundOutput, AgentConfigChoice, AgentContextUsage, AgentEntry, AgentPrompt};
use crate::task::{background, config};
use ide_core::{IdeError, IdeResult};
use serde_json::{Value, json};

impl AgentManager {
    /// Stops the current turn (`session/cancel`); its pending requests are cancelled.
    /// Queued messages stay queued. With `subagent`, stops only that subagent's work.
    pub fn cancel(&self, id: &str, subagent: Option<String>) -> IdeResult<()> {
        let task = self.task(id)?;
        match subagent {
            None => task.cancel_explicit(),
            Some(sub) => {
                if let Some(live) = task.live.lock().clone() {
                    let _ = live.peer.notify("session/cancel", json!({ "sessionId": sub }));
                }
                task.cancel_requests_of(&Some(sub));
            }
        }
        Ok(())
    }

    pub async fn context_usage(&self, id: &str) -> IdeResult<AgentContextUsage> {
        let task = self.task(id)?;
        let live = task.live.lock().clone().filter(|l| !l.peer.is_closed());
        let Some(live) = live else {
            let (cached, supports) = {
                let s = task.state.lock();
                (s.context_usage.clone(), s.task.capabilities.context_usage)
            };
            if supports && let Some(cached) = cached {
                return Ok(cached);
            }
            return Err(IdeError::unavailable("the agent session is offline"));
        };
        if !live.capabilities.context_usage {
            return Err(IdeError::unavailable("this agent does not report context details"));
        }
        let epoch = self.shared.shutdown_epoch();
        let ticket = task.begin_context_usage_request();
        match live
            .peer
            .request::<_, AgentContextUsage>("_openidea/context_usage", json!({ "sessionId": live.session }), None)
            .await
        {
            Ok(usage) => {
                task.record_context_usage(usage.clone(), ticket, &live.session, epoch);
                Ok(usage)
            }
            Err(error) => {
                let disconnected =
                    live.peer.is_closed() || task.live.lock().as_ref().is_none_or(|cur| cur.session != live.session);
                if disconnected && let Some(cached) = task.state.lock().context_usage.clone() {
                    return Ok(cached);
                }
                Err(IdeError::internal(task.describe(error)))
            }
        }
    }

    /// Stops background task `background` of task `id`.
    pub async fn stop_background(&self, id: &str, background: &str) -> IdeResult<()> {
        let task = self.task(id)?;
        let live = task.live.lock().clone().ok_or_else(|| IdeError::invalid("the agent is not running"))?;
        if !live.capabilities.background_tasks {
            return Err(IdeError::invalid("this agent can't stop a background task"));
        }
        let _: Value = live
            .peer
            .request("_openidea/stop_task", json!({ "sessionId": live.session, "taskId": background }), None)
            .await
            .map_err(|error| IdeError::internal(task.describe(error)))?;
        Ok(())
    }

    /// What background task `background` of task `id` printed after byte `from`, or its last part.
    pub async fn background_output(
        &self,
        id: &str,
        background: &str,
        from: Option<u64>,
    ) -> IdeResult<AgentBackgroundOutput> {
        let path = self.task(id)?.state.lock().background_outputs.get(background).cloned();
        let path = path.ok_or_else(|| IdeError::not_found("the agent did not report where the output is"))?;
        tokio::task::spawn_blocking(move || background::read(&path, from))
            .await
            .map_err(|e| IdeError::internal(e.to_string()))?
    }

    /// Answers permission request `permission` with option `option` (`None` cancels it).
    pub fn respond(&self, id: &str, permission: u32, option: Option<String>) -> IdeResult<()> {
        let task = self.task(id)?;
        let pending = task.permissions.lock().remove(&permission);
        match pending {
            Some(request) => {
                if matches!(option.as_deref(), Some("plan-accept-edits" | "plan-default"))
                    && self.shared.review_option()
                {
                    let mut next = task.state.lock().snapshot();
                    if next.provider == "claude" {
                        let mode =
                            if option.as_deref() == Some("plan-accept-edits") { "acceptEdits" } else { "default" };
                        config::set_mode(&mut next.config, mode);
                        self.shared.runtime.spawn_blocking(move || {
                            task.shared.review_mode(&task.id, task.shared.reviewed(&next));
                            config::set_mode(&mut task.state.lock().task.config, mode);
                            let _ = request.reply.send(option);
                        });
                        return Ok(());
                    }
                }
                let _ = request.reply.send(option);
                Ok(())
            }
            None => Err(IdeError::not_found("the request was already answered")),
        }
    }

    /// Replies to a non-blocking question without interrupting the agent's current turn.
    pub async fn answer_question(&self, id: &str, question: &str, answer: Option<String>) -> IdeResult<()> {
        let task = self.task(id)?;
        let _answering = task.answering_questions.lock().await;
        let questions = {
            let s = task.state.lock();
            s.history
                .conversation
                .main
                .entries
                .iter()
                .find_map(|entry| match entry {
                    AgentEntry::Question { id, questions, chosen: None, .. } if id == question => {
                        Some(questions.clone())
                    }
                    _ => None,
                })
                .ok_or_else(|| IdeError::not_found("the question was already answered"))?
        };
        let chosen = match answer {
            None => "Skipped".to_owned(),
            Some(answer) => {
                let (text, record) = async_questions::reply(&questions, &answer)?;
                let prompt = AgentPrompt { text, ..Default::default() };
                if let Err(prompt) = task.steer(prompt, false).await {
                    if task.state.lock().busy {
                        return Err(IdeError::unavailable("the reply could not join the running turn; try again"));
                    }
                    self.prompt(id, prompt, false).await?;
                }
                record
            }
        };
        let changed = {
            let mut s = task.state.lock();
            s.history.conversation.main.entries.iter_mut().enumerate().find_map(|(index, entry)| match entry {
                AgentEntry::Question { id, chosen: current, .. } if id == question => {
                    *current = Some(chosen.clone());
                    Some((None, index))
                }
                _ => None,
            })
        };
        task.mark_dirty(changed);
        task.persist();
        Ok(())
    }

    /// Re-applies the automation approval policy (`mode`, or interactive ceiling when `None` for
    /// `/loop` / `Send Later`) to an existing session before sending a scheduled turn, failing if
    /// a live session rejects or fails to confirm the required approval ceiling.
    pub async fn enforce_scheduled_turn_permissions(
        &self,
        id: &str,
        mode: Option<automation::AutomationPermissionMode>,
        extra_choices: &[AgentConfigChoice],
    ) -> IdeResult<()> {
        let task = self.task(id)?;
        task.enforce_scheduled_permissions_inner(mode, extra_choices).await
    }
}
