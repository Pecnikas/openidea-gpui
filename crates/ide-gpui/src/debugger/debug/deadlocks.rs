//! Deadlocks of a thread dump: cycles through monitors, locks and the static initializers of classes. The JVM's own
//! report leaves the initializers out.

use super::DumpThread;
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

const CLASS_INIT: &str = "Class initialization monitor for ";

static LOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^-\s+(waiting to lock|waiting on|parking to wait for|waiting to re-lock in wait\(\)|locked)\s+<(0x[0-9a-f]+)>\s+\(",
    )
    .expect("a valid pattern")
});
static CLASS_INIT_WAIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^-\s+waiting on the ({CLASS_INIT}.+)$")).expect("a valid pattern"));
static CLASS_INIT_FRAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^at (.+)\.<clinit>\(").expect("a valid pattern"));
static OWNABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-\s+<(0x[0-9a-f]+)>\s+\(").expect("a valid pattern"));

#[derive(Default)]
struct Locks {
    holds: Vec<String>,
    /// The first lock from the top of the stack the thread waits for.
    waits_on: Option<String>,
}

fn locks(thread: &DumpThread) -> Locks {
    let mut out = Locks::default();
    let mut ownable = false;
    for line in thread.lines[1..].iter().map(|l| l.trim()) {
        if line.starts_with("Locked ownable synchronizers:") {
            ownable = true;
        } else if ownable {
            out.holds.extend(OWNABLE.captures(line).map(|c| c[1].to_owned()));
        } else if let Some(c) = CLASS_INIT_FRAME.captures(line) {
            out.holds.push(format!("{CLASS_INIT}{}", &c[1]));
        } else if let Some(c) = CLASS_INIT_WAIT.captures(line) {
            out.waits_on.get_or_insert_with(|| c[1].to_owned());
        } else if let Some(c) = LOCK.captures(line) {
            match &c[1] {
                "locked" => out.holds.push(c[2].to_owned()),
                _ => drop(out.waits_on.get_or_insert_with(|| c[2].to_owned())),
            }
        }
    }
    out
}

/// The threads of each cycle, each waiting for a lock the next one holds and the last for one of the first.
/// A thread in `wait()` waits for a notify, which is no deadlock. It lists the monitor it waits on as locked, also
/// while it is blocked to get it back, so that does not make it the owner. A lock with two owners is left out: classes
/// of two loaders can share a name.
pub(super) fn deadlocks(threads: &[DumpThread]) -> Vec<Vec<usize>> {
    let locks: Vec<Locks> = threads.iter().map(locks).collect();
    let waits: Vec<Option<&str>> = threads
        .iter()
        .zip(&locks)
        .map(|(t, l)| {
            let blocked = t.state.starts_with("BLOCKED") || t.state == "WAITING (parking)";
            l.waits_on.as_deref().filter(|lock| blocked || lock.starts_with(CLASS_INIT))
        })
        .collect();
    let mut owners: HashMap<&str, Option<usize>> = HashMap::new();
    for (i, l) in locks.iter().enumerate() {
        for lock in &l.holds {
            if l.waits_on.as_ref() == Some(lock) || (waits[i].is_none() && !lock.starts_with(CLASS_INIT)) {
                continue;
            }
            let owner = owners.entry(lock).or_insert(Some(i));
            if *owner != Some(i) {
                *owner = None;
            }
        }
    }
    let next: Vec<Option<usize>> = waits.iter().map(|w| owners.get((*w)?).copied().flatten()).collect();

    let mut done = vec![false; threads.len()];
    let mut cycles = Vec::new();
    for start in 0..threads.len() {
        let mut path = Vec::new();
        let mut at = Some(start);
        while let Some(i) = at.filter(|i| !done[*i]) {
            if let Some(from) = path.iter().position(|p| *p == i) {
                let mut cycle: Vec<usize> = path[from..].to_vec();
                let first = (0..cycle.len()).min_by_key(|n| cycle[*n]).unwrap_or(0);
                cycle.rotate_left(first);
                cycles.push(cycle);
                break;
            }
            path.push(i);
            at = next[i];
        }
        path.into_iter().for_each(|i| done[i] = true);
    }
    cycles
}

#[cfg(test)]
mod tests {
    use super::super::parse_dump;
    use super::deadlocks;
    use core::prelude::v1::test;

    fn thread(name: &str, state: &str, lines: &[&str], owned: &str) -> String {
        let lines: String = lines.iter().map(|l| format!("\t{l}\n")).collect();
        format!(
            "\"{name}\" #1 [1] prio=5 tid=0x1 nid=1 waiting\n   java.lang.Thread.State: {state}\n{lines}\n   Locked ownable synchronizers:\n\t- {owned}\n\n"
        )
    }

    fn cycles(threads: &[String]) -> Vec<Vec<String>> {
        let threads = parse_dump(&threads.concat());
        deadlocks(&threads).iter().map(|c| c.iter().map(|i| threads[*i].name.clone()).collect()).collect()
    }

    const PARKING: &str = "WAITING (parking)";
    const BLOCKED: &str = "BLOCKED (on object monitor)";

    #[test]
    fn static_initializers_that_wait_for_each_other_are_a_deadlock() {
        let init = |name: &str, of: &str, other: &str| {
            let (frame, wait) = (
                format!("at ClassInit${of}.<clinit>(ClassInit.java:19)"),
                format!("- waiting on the Class initialization monitor for ClassInit${other}"),
            );
            thread(name, "RUNNABLE", &[&frame, &wait], "None")
        };
        let waiter = thread(
            "third",
            "RUNNABLE",
            &["at A.b(A.java:1)", "- waiting on the Class initialization monitor for ClassInit$Config"],
            "None",
        );
        let dump = [waiter, init("one", "Config", "Registry"), init("two", "Registry", "Config")];
        assert_eq!(cycles(&dump), [["one", "two"]], "a thread that only waits for them is not part of it");
        assert!(cycles(&dump[..2]).is_empty());
    }

    #[test]
    fn a_static_initializer_deadlocks_through_a_monitor_or_a_lock() {
        let dump = [
            thread(
                "monitor-init",
                BLOCKED,
                &["at Locks$UsesMonitor.<clinit>(Locks.java:20)", "- waiting to lock <0x01> (a java.lang.Object)"],
                "None",
            ),
            thread(
                "monitor-owner",
                "RUNNABLE",
                &[
                    "at Locks.a(Locks.java:49)",
                    "- waiting on the Class initialization monitor for Locks$UsesMonitor",
                    "- locked <0x01> (a java.lang.Object)",
                ],
                "None",
            ),
            thread(
                "lock-init",
                PARKING,
                &["- parking to wait for  <0x02> (a Sync)", "at Locks$UsesLock.<clinit>(Locks.java:29)"],
                "None",
            ),
            thread(
                "lock-owner",
                "RUNNABLE",
                &["- waiting on the Class initialization monitor for Locks$UsesLock"],
                "<0x02> (a Sync)",
            ),
        ];
        assert_eq!(cycles(&dump), [["monitor-init", "monitor-owner"], ["lock-init", "lock-owner"]]);
    }

    #[test]
    fn monitors_deadlock_and_waiting_for_a_notify_does_not() {
        let holds = |name: &str, state: &str, waits: &str, held: &str| {
            let (waits, held) = (format!("- {waits} (a A)"), format!("- locked <{held}> (a A)"));
            thread(name, state, &["at A.run(A.java:1)", &waits, &held], "None")
        };
        let blocked = |name: &str, on: &str, held: &str| holds(name, BLOCKED, &format!("waiting to lock <{on}>"), held);
        assert_eq!(cycles(&[blocked("a", "0x1", "0x2"), blocked("b", "0x2", "0x1")]), [["a", "b"]]);
        let waiting = |name: &str, on: &str, held: &str| {
            holds(name, "WAITING (on object monitor)", &format!("waiting on <{on}>"), held)
        };
        assert!(cycles(&[waiting("a", "0x1", "0x2"), blocked("b", "0x2", "0x1")]).is_empty());
        assert!(cycles(&[waiting("a", "0x1", "0x1")]).is_empty());
    }
}
