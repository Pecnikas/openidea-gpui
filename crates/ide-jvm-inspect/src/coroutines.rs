//! Kotlin coroutines of a suspended JVM, as read from its heap (kotlinx-coroutines' own objects and
//! the compiler's continuation classes): nothing runs in the VM to list them.

use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CoroutineState {
    /// Lazily started and not started yet.
    Created,
    /// Executing on a thread at this stop.
    Running,
    /// Waiting at a suspension point.
    Suspended,
    /// Its body finished; it waits for its children.
    Completing,
    /// Cancelled (or failed) and waiting for its children.
    Cancelling,
}

impl CoroutineState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Running => "running",
            Self::Suspended => "suspended",
            Self::Completing => "completing",
            Self::Cancelling => "cancelling",
        }
    }
}

/// A frame of a coroutine: a continuation's suspension point, or a frame of its creation stack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CoroutineFrame {
    /// Binary name of the class holding the code (`com.x.OrdersKt`, `com.x.OrdersKt$main$1$1`).
    pub class_name: String,
    pub method: String,
    /// `SourceFile` of the class (`Orders.kt`).
    pub file: Option<String>,
    /// 1-based.
    pub line: Option<u32>,
}

impl CoroutineFrame {
    /// `OrdersKt.fetchPrice(Orders.kt:16)`, like a JVM stack trace line with the simple class name.
    pub fn display(&self) -> String {
        let class = self.class_name.rsplit('.').next().unwrap_or(&self.class_name);
        let at = match (&self.file, self.line) {
            (Some(file), Some(line)) => format!("{file}:{line}"),
            (Some(file), None) => file.clone(),
            (None, Some(line)) => format!("line {line}"),
            (None, None) => "unknown source".into(),
        };
        format!("{class}.{}({at})", self.method)
    }

    /// The package of the class, as a path (`com/x`), for finding its source.
    pub fn package_path(&self) -> String {
        match self.class_name.rsplit_once('.') {
            Some((package, _)) => package.replace('.', "/"),
            None => String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Coroutine {
    /// The coroutine object; valid only in the stop it was read in.
    pub id: u64,
    /// Its `CoroutineName`, else `coroutine`.
    pub name: String,
    /// The number DebugProbes gave it (`#3`), when the debuggee runs with them.
    pub number: Option<u64>,
    pub state: CoroutineState,
    /// `Dispatchers.Default`, `BlockingEventLoop` …
    pub dispatcher: Option<String>,
    /// The kind of builder (`StandaloneCoroutine` for `launch`, `DeferredCoroutine` for `async`).
    pub kind: String,
    /// The thread that runs it at this stop.
    pub thread: Option<String>,
    /// Where it waits (or, while running, its callers across suspension points), innermost first.
    pub stack: Vec<CoroutineFrame>,
    /// Where it was created, innermost first; only with DebugProbes and creation stack traces on.
    pub creation_stack: Vec<CoroutineFrame>,
}

impl Coroutine {
    /// `"checkout" #2`, as the Coroutines tab titles it.
    pub fn title(&self) -> String {
        match self.number {
            Some(n) => format!("\"{}\" #{n}", self.name),
            None => format!("\"{}\"", self.name),
        }
    }
}

/// The suspended callers of the coroutine a thread runs: the frames the thread's stack does not show
/// because they are continuations waiting for the one running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AsyncStack {
    /// The running coroutine's title.
    pub coroutine: String,
    /// Callers, innermost first.
    pub frames: Vec<CoroutineFrame>,
}

/// Shortens `kotlinx.coroutines.scheduling.DefaultScheduler` and friends to the name code uses.
pub fn dispatcher_name(class_name: &str) -> String {
    match class_name {
        "kotlinx.coroutines.scheduling.DefaultScheduler" => "Dispatchers.Default".into(),
        "kotlinx.coroutines.scheduling.DefaultIoScheduler" => "Dispatchers.IO".into(),
        "kotlinx.coroutines.Unconfined" => "Dispatchers.Unconfined".into(),
        "kotlinx.coroutines.android.HandlerContext"
        | "kotlinx.coroutines.swing.SwingDispatcher"
        | "kotlinx.coroutines.javafx.JavaFxDispatcher" => "Dispatchers.Main".into(),
        other => other.rsplit(['.', '$']).next().unwrap_or(other).to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_read_like_stack_trace_lines() {
        let frame = CoroutineFrame {
            class_name: "com.example.orders.OrdersKt".into(),
            method: "fetchPrice".into(),
            file: Some("Orders.kt".into()),
            line: Some(16),
        };
        assert_eq!(frame.display(), "OrdersKt.fetchPrice(Orders.kt:16)");
        assert_eq!(frame.package_path(), "com/example/orders");
        let bare = CoroutineFrame { class_name: "Main".into(), method: "run".into(), file: None, line: None };
        assert_eq!(bare.display(), "Main.run(unknown source)");
        assert_eq!(bare.package_path(), "");
    }

    #[test]
    fn dispatchers_get_the_names_code_uses() {
        assert_eq!(dispatcher_name("kotlinx.coroutines.scheduling.DefaultScheduler"), "Dispatchers.Default");
        assert_eq!(dispatcher_name("kotlinx.coroutines.scheduling.DefaultIoScheduler"), "Dispatchers.IO");
        assert_eq!(dispatcher_name("kotlinx.coroutines.BlockingEventLoop"), "BlockingEventLoop");
        assert_eq!(dispatcher_name("com.x.App$Pool"), "Pool");
    }
}
