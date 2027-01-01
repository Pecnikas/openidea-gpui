//! Installs in progress: a second request joins the first.

use crate::*;

/// An in-flight install another request can join: extra callers subscribe to
/// its event stream, share its cancellation (any caller cancels it) and wait
/// for the same result instead of failing with "already being installed".
/// A second Settings window (its own JS state) hits this when it re-installs
/// while a first window's install is still running.
pub(crate) struct InstallSlot {
    pub(crate) cancel: CancellationToken,
    pub(crate) listeners: Mutex<Vec<mpsc::SyncSender<InstallEvent>>>,
    pub(crate) result: std::sync::OnceLock<IdeResult<ToolInfo>>,
}

impl InstallSlot {
    pub(crate) fn broadcast(&self, e: InstallEvent) {
        self.listeners.lock().retain(|tx| match tx.try_send(e.clone()) {
            Ok(()) => true,
            Err(mpsc::TrySendError::Full(_)) => true,
            Err(mpsc::TrySendError::Disconnected(_)) => false,
        });
    }

    pub(crate) fn finish(&self, result: IdeResult<ToolInfo>) {
        let _ = self.result.set(result);
        self.listeners.lock().clear();
    }
}

pub(crate) static INSTALLING: Mutex<Option<HashMap<String, Arc<InstallSlot>>>> = Mutex::new(None);

/// Mutual exclusion for work that cannot be joined (JDK downloads, uninstalls):
/// a second caller while the name is busy fails fast.
static EXCLUSIVE: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub(crate) struct InstallGuard(String);

impl InstallGuard {
    pub(crate) fn acquire(name: &str) -> IdeResult<Self> {
        let mut set = EXCLUSIVE.lock();
        if !set.get_or_insert_with(HashSet::new).insert(name.to_string()) {
            return Err(IdeError::new(ErrorKind::AlreadyExists, format!("{name} is already being installed")));
        }
        Ok(Self(name.to_string()))
    }
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        if let Some(set) = EXCLUSIVE.lock().as_mut() {
            set.remove(&self.0);
        }
    }
}

/// Marks `name` as installing (the slot is removed when the owner finishes) or
/// returns the existing slot to join.
pub(crate) fn install_slot(name: &str, cancel: &CancellationToken) -> Result<Arc<InstallSlot>, Arc<InstallSlot>> {
    let mut map = INSTALLING.lock();
    let map = map.get_or_insert_with(HashMap::new);
    match map.get(name) {
        Some(slot) => Err(slot.clone()),
        None => {
            let slot = Arc::new(InstallSlot {
                // The owner's token: its own Cancel and a joined caller's both stop the run.
                cancel: cancel.clone(),
                listeners: Mutex::new(Vec::new()),
                result: std::sync::OnceLock::new(),
            });
            map.insert(name.to_string(), slot.clone());
            Ok(slot)
        }
    }
}

pub(crate) fn release_install_slot(name: &str, slot: &Arc<InstallSlot>) {
    let mut map = INSTALLING.lock();
    // Only the owner removes its slot (a replaced one is not ours).
    if let Some(map) = map.as_mut()
        && map.get(name).is_some_and(|s| Arc::ptr_eq(s, slot))
    {
        map.remove(name);
    }
}

/// Follows a running install: forwards its events to `emit`, lets `cancel`
/// cancel it, and waits for its result.
pub(crate) fn join_install(slot: &Arc<InstallSlot>, cancel: &CancellationToken, emit: Emit) -> IdeResult<ToolInfo> {
    // Fast path: already done.
    if let Some(r) = slot.result.get() {
        return r.clone();
    }
    let (tx, rx) = mpsc::sync_channel::<InstallEvent>(256);
    slot.listeners.lock().push(tx);
    emit(InstallEvent::Line { text: "Joined the install already in progress…".into() });
    // Re-check: the install may have finished between the fast path and subscribing.
    if let Some(r) = slot.result.get() {
        // Drain whatever was queued so the listener vector drops our sender.
        while let Ok(e) = rx.try_recv() {
            emit(e);
        }
        return r.clone();
    }
    loop {
        // Events wake the loop; a timeout wakes it for cancellation/result checks.
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(e) => emit(e),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // `finish` cleared the listeners: the channel closed, the result is up.
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if cancel.is_cancelled() {
            slot.cancel.cancel();
        }
        if let Some(r) = slot.result.get() {
            // Drain events emitted before the result landed so the log stays ordered.
            while let Ok(e) = rx.try_recv() {
                emit(e);
            }
            return r.clone();
        }
    }
    slot.result.get().cloned().unwrap_or_else(|| Err(IdeError::internal("install finished without a result")))
}
