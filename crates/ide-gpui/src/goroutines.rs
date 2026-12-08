//! Go goroutines as Delve lists them in its DAP threads: `* [Go 7 job:report] main.worker (Thread 1234)`, where `*`
//! marks the selected goroutine, the labels are pprof labels (asked for with `showPprofLabels`), the function is the
//! goroutine's current user frame and the thread is the OS thread it runs on, if any.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Goroutine {
    pub id: i64,
    pub selected: bool,
    /// `key:value` pprof labels, space separated.
    pub label: String,
    /// The current user frame's function.
    pub function: String,
    pub thread: Option<u64>,
}

impl Goroutine {
    /// A goroutine of the runtime: its user frame is still runtime code (GC workers, finalizers, the scavenger).
    pub fn is_runtime(&self) -> bool {
        is_runtime(&self.function)
    }
}

pub fn parse(name: &str) -> Option<Goroutine> {
    let name = name.trim();
    let (selected, rest) = match name.strip_prefix('*') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, name),
    };
    let (head, tail) = rest.strip_prefix("[Go ")?.split_once(']')?;
    let (id, label) = head.split_once(' ').unwrap_or((head, ""));
    let id = id.parse().ok()?;
    let tail = tail.trim();
    let (function, thread) = match tail.rsplit_once(" (Thread ") {
        Some((f, t)) => (f, t.strip_suffix(')').and_then(|t| t.parse().ok())),
        None => (tail, None),
    };
    Some(Goroutine { id, selected, label: label.trim().to_owned(), function: function.to_owned(), thread })
}

pub fn is_runtime(function: &str) -> bool {
    function.starts_with("runtime.") || function.starts_with("runtime/") || function.starts_with("internal/")
}

/// Whether `status` is one of the reasons [`wait_reason`] gives.
pub fn is_wait_reason(status: &str) -> bool {
    WAITS.iter().any(|(_, reason)| *reason == status) || status == "waiting"
}

const WAITS: &[(&str, &str)] = &[
    ("runtime.chanrecv", "chan receive"),
    ("runtime.chanrecv1", "chan receive"),
    ("runtime.chanrecv2", "chan receive"),
    ("runtime.chansend", "chan send"),
    ("runtime.chansend1", "chan send"),
    ("runtime.selectgo", "select"),
    ("runtime.block", "select (no cases)"),
    ("time.Sleep", "sleep"),
    ("runtime.timeSleep", "sleep"),
    ("internal/poll.runtime_pollWait", "IO wait"),
    ("runtime.netpollblock", "IO wait"),
    ("sync.(*WaitGroup).Wait", "sync.WaitGroup.Wait"),
    ("sync.(*Mutex).Lock", "sync.Mutex.Lock"),
    ("sync.(*Mutex).lockSlow", "sync.Mutex.Lock"),
    ("internal/sync.(*Mutex).lockSlow", "sync.Mutex.Lock"),
    ("sync.(*RWMutex).Lock", "sync.RWMutex.Lock"),
    ("sync.(*RWMutex).RLock", "sync.RWMutex.RLock"),
    ("sync.(*Cond).Wait", "sync.Cond.Wait"),
    ("runtime.gcBgMarkWorker", "GC worker (idle)"),
    ("runtime.bgsweep", "GC sweep wait"),
    ("runtime.bgscavenge", "GC scavenge wait"),
    ("runtime.forcegchelper", "force gc (idle)"),
    ("runtime.runfinq", "finalizer wait"),
    ("runtime.semacquire", "semacquire"),
    ("runtime.semacquire1", "semacquire"),
    ("sync.runtime_Semacquire", "semacquire"),
    ("sync.runtime_SemacquireWaitGroup", "sync.WaitGroup.Wait"),
    ("sync.runtime_SemacquireMutex", "sync.Mutex.Lock"),
];

/// Why a parked goroutine waits, worded as Go's own wait reasons, from the functions of its stack (top first).
pub fn wait_reason<'a>(functions: impl IntoIterator<Item = &'a str>) -> Option<&'static str> {
    let mut functions = functions.into_iter();
    if functions.next().is_none_or(|top| !matches!(top, "runtime.gopark" | "runtime.goparkunlock")) {
        return None;
    }
    for f in functions {
        if let Some((_, reason)) = WAITS.iter().find(|(name, _)| *name == f) {
            return Some(reason);
        }
    }
    Some("waiting")
}

/// The goroutines matching `query` (in the id, function or label, case ignored), without the runtime's own when
/// `user_only`.
pub fn filter<'a>(all: &'a [Goroutine], query: &str, user_only: bool) -> Vec<&'a Goroutine> {
    let query = query.trim().to_lowercase();
    all.iter()
        .filter(|g| !user_only || !g.is_runtime() || g.selected)
        .filter(|g| {
            query.is_empty()
                || g.function.to_lowercase().contains(&query)
                || g.label.to_lowercase().contains(&query)
                || g.id.to_string() == query
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delves_thread_names_are_read() {
        let g = parse("* [Go 1] main.main (Thread 13240)").unwrap();
        assert_eq!((g.id, g.selected, g.function.as_str(), g.thread), (1, true, "main.main", Some(13240)));
        let g = parse("[Go 69 job:report] main.main.func1.gowrap1").unwrap();
        assert_eq!((g.id, g.selected, g.label.as_str(), g.thread), (69, false, "job:report", None));
        assert_eq!(g.function, "main.main.func1.gowrap1");
        assert!(parse("[Go 17] runtime.gopark").unwrap().is_runtime());
        assert!(!parse("[Go 3] main.worker").unwrap().is_runtime());
        assert!(parse("Dummy").is_none());
    }

    #[test]
    fn the_wait_reason_comes_from_the_stack() {
        assert_eq!(
            wait_reason(["runtime.gopark", "runtime.chanrecv", "runtime.chanrecv1", "main.worker"]),
            Some("chan receive")
        );
        assert_eq!(wait_reason(["runtime.gopark", "runtime.selectgo", "main.loop"]), Some("select"));
        assert_eq!(wait_reason(["runtime.gopark", "runtime.forcegchelper"]), Some("force gc (idle)"));
        assert_eq!(wait_reason(["runtime.gopark", "main.odd"]), Some("waiting"));
        assert_eq!(wait_reason(["main.main"]), None);
    }

    #[test]
    fn the_list_is_filtered_by_text_and_user_code() {
        let all: Vec<Goroutine> = [
            "* [Go 1] main.main (Thread 9)",
            "[Go 2] runtime.gopark",
            "[Go 3] main.worker",
            "[Go 4 job:report] main.report",
        ]
        .into_iter()
        .filter_map(parse)
        .collect();
        let ids = |v: Vec<&Goroutine>| v.iter().map(|g| g.id).collect::<Vec<_>>();
        assert_eq!(ids(filter(&all, "", false)), [1, 2, 3, 4]);
        assert_eq!(ids(filter(&all, "", true)), [1, 3, 4]);
        assert_eq!(ids(filter(&all, "Worker", false)), [3]);
        assert_eq!(ids(filter(&all, "report", true)), [4]);
        assert_eq!(ids(filter(&all, "2", false)), [2]);
    }
}
