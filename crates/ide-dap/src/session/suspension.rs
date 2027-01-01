//! Which threads are stopped, and the stop they belong to.

use parking_lot::Mutex;

/// Which threads of the program are suspended: each from its `stopped` event until a
/// `continued` event or a successful resume/step request for it. Never cleared elsewhere, since
/// a stale "suspended" only makes a later check refuse. fwcd and java-debug stop a breakpoint's
/// thread alone, so a thread can run while another stays stopped.
///
/// A resume reply ends only the stops taken before the request was sent: a thread's next
/// `stopped` event can overtake the reply. The check and the removal happen under one lock, so
/// no stop can land between them and be lost.
#[derive(Default)]
pub(crate) struct Suspension(Mutex<Stops>);

#[derive(Default)]
struct Stops {
    /// Counts stops, and moves back to an earlier stopped thread: an object read under one
    /// ticket is stale under another.
    ticket: u64,
    /// Threads stopped alone by their event, oldest first, with the ticket of that stop.
    threads: Vec<(i64, u64)>,
    /// The ticket of a stop of every thread (`allThreadsStopped`, or no thread id): any resume
    /// ends it.
    all: Option<u64>,
}

impl Stops {
    fn latest(&self) -> Option<u64> {
        self.threads.last().map(|&(_, ticket)| ticket).max(self.all)
    }

    fn thread_ticket(&self, thread: i64) -> Option<u64> {
        self.threads.iter().find(|&&(id, _)| id == thread).map(|&(_, ticket)| ticket).max(self.all)
    }

    /// Ends the stops taken by ticket `upto` of `thread`, or of every thread.
    /// Returns whether any stop was removed.
    fn release(&mut self, thread: Option<i64>, every: bool, upto: u64) -> bool {
        let latest = self.latest();
        let before = (self.all, self.threads.len());
        if every || thread.is_none() || self.all.is_some_and(|t| t <= upto) {
            self.all = self.all.filter(|&t| t > upto);
            self.threads.retain(|&(_, t)| t > upto);
        } else {
            self.threads.retain(|&(id, t)| Some(id) != thread || t > upto);
        }
        let changed = (self.all, self.threads.len()) != before;
        // Back on an earlier thread's stop, as the JDWP link moves to it with a new generation.
        let now = self.latest();
        if now.is_some() && now != latest {
            self.ticket += 1;
        }
        changed
    }

    /// Whether a stop taken after `after` would be undone by a synthetic `continued` event for
    /// `thread` (or for every thread when `every` is set).
    fn superseded(&self, thread: i64, every: bool, after: u64) -> bool {
        if self.all.is_some_and(|t| t > after) {
            return true;
        }
        if every {
            self.threads.iter().any(|&(_, t)| t > after)
        } else {
            self.threads.iter().any(|&(id, t)| id == thread && t > after)
        }
    }
}

impl Suspension {
    /// Whether some thread is stopped.
    pub fn get(&self) -> bool {
        let stops = self.0.lock();
        stops.all.is_some() || !stops.threads.is_empty()
    }

    /// The most recently stopped individual thread, when the stop named one. A stop of every
    /// thread (`allThreadsStopped`) names none, so callers fall back to the adapter's first thread.
    pub fn stopped_thread(&self) -> Option<i64> {
        let stops = self.0.lock();
        let latest = stops.latest()?;
        stops.threads.iter().find(|&&(_, ticket)| ticket == latest).map(|&(id, _)| id)
    }

    /// A `stopped` event; `all`: its `allThreadsStopped`.
    pub fn stopped(&self, thread: Option<i64>, all: bool) {
        let mut stops = self.0.lock();
        stops.ticket += 1;
        let ticket = stops.ticket;
        match thread.filter(|_| !all) {
            Some(thread) => {
                stops.threads.retain(|&(id, _)| id != thread);
                stops.threads.push((thread, ticket));
            }
            None => stops.all = Some(ticket),
        }
    }

    /// Runs `emit` under the suspension lock so a synthetic `continued` from a resume reply cannot
    /// be emitted after a `stopped` event once that stop has been recorded.
    pub fn emit_synced(&self, emit: impl FnOnce()) {
        let _stops = self.0.lock();
        emit();
    }

    /// A `continued` event; `all`: its `allThreadsContinued`. Runs `emit` under the same lock so
    /// synthetic `continued` events from resume replies stay ordered against it.
    pub fn continued_and_emit(&self, thread: Option<i64>, all: bool, emit: impl FnOnce()) {
        let mut stops = self.0.lock();
        stops.release(thread, all, u64::MAX);
        emit();
    }

    #[cfg(test)]
    pub fn continued(&self, thread: Option<i64>, all: bool) {
        self.continued_and_emit(thread, all, || {});
    }

    /// Take before sending a resume-like request and pass to [`Self::resumed_and_emit`].
    pub fn ticket(&self) -> u64 {
        self.0.lock().ticket
    }

    /// The suspension that owns this thread's stack and variable references.
    pub fn thread_ticket(&self, thread: i64) -> Option<u64> {
        let stops = self.0.lock();
        stops.thread_ticket(thread)
    }

    /// The ticket of a stop of `thread` (its own or every thread's) taken after ticket `after`.
    pub fn stopped_since(&self, thread: i64, after: u64) -> Option<u64> {
        let stops = self.0.lock();
        stops.thread_ticket(thread).filter(|&ticket| ticket > after)
    }

    /// After a successful resume-like request for `thread`; `all`: every thread ran.
    /// Runs `emit` under the lock only when a prior stop was ended and no newer stop superseded it.
    pub fn resumed_and_emit(&self, ticket: u64, thread: i64, all: bool, emit: impl FnOnce()) {
        let mut stops = self.0.lock();
        let superseded = stops.superseded(thread, all, ticket);
        let released = stops.release(Some(thread), all, ticket);
        if released && !superseded {
            emit();
        }
    }

    #[cfg(test)]
    pub fn resumed(&self, ticket: u64, thread: i64, all: bool) {
        self.resumed_and_emit(ticket, thread, all, || {});
    }
}
