//! One ordered queue of host calls: each runs after the one before has finished.

use crate::app::backend::Backend;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::{App, Task};
use ide_core::IdeResult;
use ide_host::Host;
use std::future::Future;
use std::sync::Arc;

pub struct Serial<T> {
    tx: UnboundedSender<T>,
    _task: Task<()>,
}

impl<T: Send + 'static> Serial<T> {
    pub fn new<F>(
        backend: Backend,
        cx: &App,
        run: impl Fn(Arc<Host>, Arc<str>, T) -> F + Send + Sync + Clone + 'static,
    ) -> Self
    where
        F: Future<Output = IdeResult<()>> + Send + 'static,
    {
        Self::start(backend, cx, false, run)
    }

    /// Of the items that wait only the last is run, for a state where the ones before it no longer matter.
    pub fn latest<F>(
        backend: Backend,
        cx: &App,
        run: impl Fn(Arc<Host>, Arc<str>, T) -> F + Send + Sync + Clone + 'static,
    ) -> Self
    where
        F: Future<Output = IdeResult<()>> + Send + 'static,
    {
        Self::start(backend, cx, true, run)
    }

    fn start<F>(
        backend: Backend,
        cx: &App,
        latest: bool,
        run: impl Fn(Arc<Host>, Arc<str>, T) -> F + Send + Sync + Clone + 'static,
    ) -> Self
    where
        F: Future<Output = IdeResult<()>> + Send + 'static,
    {
        let (tx, mut rx) = unbounded::<T>();
        let task = cx.spawn(async move |cx| {
            while let Some(mut item) = rx.next().await {
                while latest && let Some(Some(newer)) = rx.next().now_or_never() {
                    item = newer;
                }
                let run = run.clone();
                let call = cx.update(|cx| backend.call(cx, move |host, w| run(host, w, item)));
                if let Err(e) = call.await {
                    tracing::warn!("queued host call: {}", e.message);
                }
            }
        });
        Self { tx, _task: task }
    }

    pub fn push(&self, item: T) {
        self.tx.unbounded_send(item).ok();
    }
}
