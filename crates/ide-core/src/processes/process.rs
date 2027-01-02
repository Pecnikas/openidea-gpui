//! Process startup and child-process helpers.

use std::ffi::{OsStr, OsString};
use std::path::Path;
#[cfg(windows)]
use std::process::Stdio;
use std::process::{Child, Command};

/// A short-lived, single-use credential for one Git HTTPS operation.
pub const ASKPASS_SCOPE_ENV: &str = "OPENIDEA_ASKPASS_SCOPE";
/// Ends a ticket that leaves the prompts of servers it is not about to the saved passwords and the user.
pub const ASKPASS_SCOPE_OPEN: &str = "+";
pub const ASKPASS_PORT_ENV: &str = "OPENIDEA_ASKPASS_PORT";
/// The IDE's askpass helper may answer with saved credentials only.
pub const ASKPASS_SILENT_ENV: &str = "OPENIDEA_ASKPASS_SILENT";
use parking_lot::RwLock;
use std::sync::Arc;
use std::time::Duration;

/// A parent that started this program in the background (`openidea-server &` in a script) leaves SIGINT and SIGQUIT
/// ignored, and every child inherits that: neither Ctrl+C nor Stop, which interrupts first, could then end them.
/// Called first in `main`.
#[cfg(unix)]
pub fn restore_interrupts() {
    for signal in [libc::SIGINT, libc::SIGQUIT] {
        // SAFETY: only sets the default action back, before any handler is installed.
        unsafe { libc::signal(signal, libc::SIG_DFL) };
    }
}

/// As on Unix: a launcher that starts the app in a process group of its own turns Ctrl+C off for it, and every child
/// inherits that, the shells of the terminal among them.
#[cfg(windows)]
pub fn restore_interrupts() {
    // SAFETY: without a handler the call only changes the attribute of this process that its children inherit.
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) };
}

/// Raises the workbench's soft descriptor limit before it starts child processes.
pub fn raise_open_file_limit() {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    match raise_nofile() {
        Ok((old, new)) => tracing::info!(old, new, "open file descriptor limit"),
        Err(error) => tracing::warn!(%error, "could not raise the open file descriptor limit"),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn nofile_limit() -> std::io::Result<libc::rlimit> {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: limit is writable storage of the required type.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(limit)
}

#[cfg(target_os = "macos")]
fn macos_nofile_cap() -> std::io::Result<libc::rlim_t> {
    let mut cap: libc::c_int = 0;
    let mut size = std::mem::size_of_val(&cap);
    // SAFETY: kern.maxfilesperproc is an int sysctl; the buffer is writable and no new value is passed.
    let result = unsafe {
        libc::sysctlbyname(
            c"kern.maxfilesperproc".as_ptr(),
            (&mut cap as *mut libc::c_int).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if cap <= 0 || size != std::mem::size_of_val(&cap) {
        return Err(std::io::Error::other("invalid kern.maxfilesperproc"));
    }
    Ok(cap as libc::rlim_t)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn nofile_target(soft: libc::rlim_t, hard: libc::rlim_t, cap: libc::rlim_t) -> libc::rlim_t {
    soft.max(hard.min(cap))
}

// Children inherit the limit. Avoid handing them an enormous value if they scan the full range.
#[cfg(any(target_os = "linux", all(test, target_os = "macos")))]
const LINUX_NOFILE_CAP: libc::rlim_t = 65_536;

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn raise_nofile() -> std::io::Result<(libc::rlim_t, libc::rlim_t)> {
    let mut limit = nofile_limit()?;
    let old = limit.rlim_cur;
    #[cfg(target_os = "linux")]
    let cap = LINUX_NOFILE_CAP;
    // Darwin can report an unlimited hard limit but rejects an unlimited soft limit.
    #[cfg(target_os = "macos")]
    let cap = macos_nofile_cap()?;
    let target = nofile_target(old, limit.rlim_max, cap);
    if target > old {
        limit.rlim_cur = target;
        // SAFETY: limit is initialized and retains the current hard limit.
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok((old, limit.rlim_cur))
}

/// Windows `CREATE_NO_WINDOW` creation flag, for call sites that combine it
/// with other flags (and then call [`host_env`] themselves). Prefer [`prepare`] otherwise.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Readies `cmd` for spawning any child (java, node, curl, git, a language server, ...).
/// For a `tokio::process::Command`, pass `cmd.as_std_mut()`.
///
/// - Windows: release builds use the GUI subsystem, so without `CREATE_NO_WINDOW` every
///   console child flashes a `cmd` window. Batch files also need a PATH small enough for cmd.
/// - Linux AppImage, reloaded and project variables: see [`host_env`].
///
/// Explicit variables take precedence over the host environment. Call after setting
/// `current_dir` and any explicit `PATH`, and before `env_clear`.
pub fn prepare(cmd: &mut Command) -> &mut Command {
    prepare_with(cmd, NO_NAMES)
}

const NO_NAMES: [&str; 0] = [];

/// [`prepare`] for a child that gets the variables `later` names after it (a user's own, from a
/// run configuration): see [`host_env_with`].
pub fn prepare_with<K: AsRef<OsStr>>(cmd: &mut Command, later: impl IntoIterator<Item = K>) -> &mut Command {
    keep_java_home(cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    host_env_with(cmd, later);
    #[cfg(windows)]
    compact_batch_path(cmd);
    cmd
}

/// See [`crate::version_managers::shim_java_version`].
fn keep_java_home(cmd: &mut Command) {
    let Some(dir) = cmd.get_current_dir() else { return };
    let Some((_, Some(home))) = cmd.get_envs().find(|(k, _)| same_key(k, OsStr::new("JAVA_HOME"))) else { return };
    let var = |key: &str| child_var(cmd, key);
    if let Some(java) =
        crate::version_managers::shim_java_version(&cmd.get_program().to_string_lossy(), home, dir, &var)
    {
        cmd.env(crate::version_managers::MISE_JAVA_VERSION, java);
    }
}

/// What `key` is in the environment of `cmd`'s process.
fn child_var(cmd: &Command, key: &str) -> Option<OsString> {
    match cmd.get_envs().find(|(name, _)| same_key(name, OsStr::new(key))) {
        Some((_, value)) => value.map(OsStr::to_owned),
        None => host_var_os_for(cmd.get_current_dir(), OsStr::new(key)),
    }
}

/// The 8.3 form of `dir`, when the volume has one.
#[cfg(windows)]
pub(crate) fn short_path(dir: &Path) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

    use std::path::{Component, Prefix};

    if !dir.is_absolute()
        || !matches!(dir.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return None;
    }
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut buf = vec![0u16; wide.len()];
    let len = u32::try_from(buf.len()).ok()?;
    // SAFETY: both buffers are valid for their lengths and `wide` is NUL-terminated.
    let written = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), len) } as usize;
    // 0 is an error; a value of at least the buffer's length is the size a longer form needs.
    if written == 0 || written >= buf.len() {
        return None;
    }
    buf.truncate(written);
    Some(OsString::from_wide(&buf).into())
}

#[cfg(windows)]
fn compact_batch_path(cmd: &mut Command) {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};

    // Rust runs these files through cmd.exe, which drops inherited variables over this limit.
    const CMD_ENV_LIMIT: usize = 8191;
    let extension = Path::new(cmd.get_program()).extension();
    if !extension.is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat")) {
        return;
    }
    let path = match cmd.get_envs().find(|(key, _)| key.eq_ignore_ascii_case("PATH")) {
        Some((_, path)) => path.map(OsStr::to_owned),
        None => std::env::var_os("PATH"),
    };
    let Some(path) = path.filter(|p| p.encode_wide().count() > CMD_ENV_LIMIT) else { return };

    // Only folders on a local disk are judged; UNC and relative paths stay.
    let local = |dir: &Path| {
        dir.is_absolute()
            && matches!(dir.components().next(), Some(Component::Prefix(p))
                if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    };
    let missing = |dir: &Path| {
        local(dir)
            && std::fs::symlink_metadata(dir)
                .is_err_and(|e| matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory))
    };
    let without_programs = |dir: &Path| {
        local(dir)
            && std::fs::read_dir(dir).is_ok_and(|mut files| {
                !files.any(|f| {
                    f.is_ok_and(|f| {
                        f.path().extension().is_some_and(|e| {
                            ["exe", "cmd", "bat", "com"].iter().any(|runnable| e.eq_ignore_ascii_case(runnable))
                        })
                    })
                })
            })
    };
    if let Some(compact) = fit_path(&path, CMD_ENV_LIMIT, missing, without_programs) {
        cmd.env("PATH", compact);
    }
}

#[cfg(any(windows, test))]
/// `path` with as little removed as it takes to fit `limit` UTF-16 units: first the folders `missing` now
/// (the IDE lists locations of tools not installed yet), then repeats, then the folders `without_programs`
/// (build output folders a test run puts in front). Search order is kept. `None` when that is not enough.
fn fit_path(
    path: &OsStr,
    limit: usize,
    missing: impl Fn(&Path) -> bool,
    without_programs: impl Fn(&Path) -> bool,
) -> Option<OsString> {
    let fits = |dirs: &[std::path::PathBuf]| {
        std::env::join_paths(dirs).ok().filter(|p| p.to_string_lossy().encode_utf16().count() <= limit)
    };
    let mut dirs: Vec<_> = std::env::split_paths(path).filter(|dir| !missing(dir)).collect();
    if let Some(path) = fits(&dirs) {
        return Some(path);
    }
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|dir| seen.insert(dir.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase()));
    if let Some(path) = fits(&dirs) {
        return Some(path);
    }
    dirs.retain(|dir| !without_programs(dir));
    fits(&dirs)
}

/// Starts the child as the leader of its own process group on Unix, so [`kill_tree`] and
/// [`terminate_tree`] reach what it starts in turn (`gh` → `git`, `npm` → `node`, `mvnw` →
/// the JVM). A no-op elsewhere: on Windows the tree is found from the child's process id.
pub fn own_group(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd
}

/// Starts the child as the leader of a session of its own on Unix. Like [`own_group`] it leads
/// its process group, so [`kill_tree`] and [`terminate_tree`] reach what it starts; unlike it,
/// the child has no controlling terminal, so a tool that would ask on `/dev/tty` (and be
/// stopped there as a background job when the app was started from a shell) falls back to
/// its pipes. Use it in place of `own_group`: a group leader cannot start a session. A no-op
/// elsewhere.
pub fn own_session(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid` is async-signal-safe and touches none of the parent's memory.
        unsafe {
            cmd.pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
        }
    }
    cmd
}

/// Kills the child and everything it started, then reaps it.
///
/// - Unix: `SIGKILL` to its process group, so spawn it with [`own_group`].
/// - Windows: `taskkill /T /F`, which walks the tree from the child's process id, then a
///   wait for what the child started to be gone.
pub fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    signal_group(child, libc::SIGKILL);
    #[cfg(windows)]
    taskkill_tree_of(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

/// [`kill_tree`] for a child known by its process id (a `tokio` child): `SIGKILL` to its
/// process group (spawn it with [`own_group`]) or `taskkill /T /F` and a wait for what the
/// child started to be gone. Call it before the child is reaped, so the id still names it.
/// The child itself is left to its owner to kill and reap. Does nothing for an id that is no
/// [`signal_target`].
pub fn kill_tree_of(pid: u32) {
    let Some(pid) = signal_target(pid.into()) else {
        tracing::error!(pid, "not stopping a process tree: no child has this id");
        return;
    };
    #[cfg(unix)]
    {
        // SAFETY: plain syscall; see `signal_group`. `signal_target` leaves out what `kill` reads as all processes
        // or as this one's group.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    taskkill_tree_of(pid.unsigned_abs());
    #[cfg(not(any(unix, windows)))]
    let _ = pid;
}

/// `pid` when it can be a program somebody started, so that a signal to it or to its group reaches nothing else.
/// To `kill`, 0 is the caller's own group and -1 every process of the user; the group of process 1 is that -1, and
/// an id above `i32::MAX` wraps into the negative ones. This process and the leader of its group are left out too.
/// For an id that came from outside, such as a debug adapter's answer.
pub fn signal_target(pid: i64) -> Option<i32> {
    let pid = i32::try_from(pid).ok().filter(|pid| *pid > 1)?;
    // SAFETY: reads this process's group id; it cannot fail.
    #[cfg(unix)]
    let own_group = unsafe { libc::getpgrp() } == pid;
    #[cfg(not(unix))]
    let own_group = false;
    (!own_group && i64::from(pid) != i64::from(std::process::id())).then_some(pid)
}

/// Whether a process with this id exists. PID reuse makes this conservative: a reused id keeps
/// whatever was tied to the old process alive, a live process is never reported dead.
pub fn process_alive(pid: u32) -> bool {
    // `kill(0, 0)` would signal the caller's own process group.
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        // Above `i32::MAX` the id would wrap to a negative value, which `kill` reads as a group.
        let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
        // SAFETY: signal 0 delivers nothing; it only checks that the process exists and is reachable.
        unsafe { libc::kill(pid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        // SAFETY: plain call; a non-null result is a process handle owned by this function.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            // A process we may not open still exists.
            // SAFETY: reads the thread's last error, set by the call above.
            return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
        }
        // SAFETY: `handle` is valid and nobody else owns it.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut code = 0u32;
        // SAFETY: a live process handle opened with query access; one out-parameter.
        let ok = unsafe { GetExitCodeProcess(handle.as_raw_handle(), &mut code) };
        // A handle that cannot be queried is not evidence that the process is gone.
        ok == 0 || code == STILL_ACTIVE as u32
    }
    #[cfg(not(any(unix, windows)))]
    {
        true
    }
}

/// The program and everything it started: an adapter may report the launcher shell, whose
/// child is the debugged program, so stopping only the reported pid leaves the program alive.
#[cfg(unix)]
pub fn process_tree(pid: i32) -> Vec<i32> {
    use std::collections::HashMap;
    let Ok(out) = std::process::Command::new("ps").args(["-A", "-o", "pid=,ppid="]).output() else {
        return vec![pid];
    };
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut it = line.split_whitespace();
        let (Some(p), Some(parent)) = (it.next(), it.next()) else { continue };
        let (Ok(p), Ok(parent)) = (p.parse::<i32>(), parent.parse::<i32>()) else { continue };
        children.entry(parent).or_default().push(p);
    }
    let mut tree = vec![pid];
    let mut at = 0;
    while at < tree.len() {
        if let Some(kids) = children.get(&tree[at]) {
            tree.extend(kids.iter().copied());
        }
        at += 1;
    }
    tree
}

/// Every process `pid` started, directly or not, parents before their children.
pub fn descendants(pid: u32) -> Vec<u32> {
    #[cfg(unix)]
    {
        let Ok(root) = i32::try_from(pid) else { return Vec::new() };
        process_tree(root).into_iter().skip(1).filter_map(|p| u32::try_from(p).ok()).collect()
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        windows_tree::descendants(pid)
            .iter()
            // SAFETY: a live process handle opened with query access.
            .map(|h| unsafe { windows_sys::Win32::System::Threading::GetProcessId(h.as_raw_handle()) })
            .filter(|&p| p != 0)
            .collect()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        Vec::new()
    }
}

/// Whether `pid` runs on this computer and is one of `roots` or was started by one of them, directly or not.
///
/// For an id another program reports: it may be one of another computer or container, where it says nothing about
/// the process that has it here. A process whose parent ended before it counts as started by nobody.
pub fn started_by(pid: u32, roots: &[u32]) -> bool {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        // Ids are reused, so a chain read while processes end could in theory run in a circle.
        const MAX_DEPTH: usize = 1000;
        std::iter::successors(Some(pid), |pid| parent_of(*pid)).take(MAX_DEPTH).any(|p| roots.contains(&p))
            && process_alive(pid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        process_alive(pid) && roots.iter().any(|root| *root == pid || descendants(*root).contains(&pid))
    }
}

#[cfg(target_os = "linux")]
fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `pid (name) state ppid …`; the name may hold spaces and parentheses.
    stat.get(stat.rfind(')')? + 1..)?.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(target_os = "macos")]
fn parent_of(pid: u32) -> Option<u32> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: an all-zero `proc_bsdinfo` is a valid value of this plain C struct.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a writable buffer of `size` bytes, which this flavor fills.
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    (got == size).then_some(info.pbi_ppid)
}

/// [`kill_tree`] that first asks the group to exit: `SIGTERM`, then `grace`, then `SIGKILL`.
/// Git removes its `index.lock` on `SIGTERM`, where `SIGKILL` leaves it behind and the next
/// git command fails. Windows has no such signal to send from outside the child's console,
/// so there it is [`kill_tree`].
pub fn terminate_tree(child: &mut Child, grace: Duration) {
    #[cfg(unix)]
    {
        signal_group(child, libc::SIGTERM);
        // Sleep rather than `try_wait`: the child stays unreaped, so its process id (and the
        // group id) cannot be reused before the `SIGKILL` below.
        std::thread::sleep(grace);
    }
    #[cfg(not(unix))]
    let _ = grace;
    kill_tree(child);
}

/// What a cancellable child started. Taken right after the spawn, it lets a cancel reach
/// programs that no longer name the child as their parent: on Windows the `sh` of Git
/// detaches what it runs, so `taskkill /T` misses it. Dropping this ends nothing.
pub struct ChildTree {
    #[cfg(windows)]
    job: Option<Job>,
}

impl ChildTree {
    /// Follows `child`, spawned with [`own_group`].
    pub fn follow(child: &Child) -> Self {
        #[cfg(not(windows))]
        let _ = child;
        Self {
            #[cfg(windows)]
            job: Job::tracking(child),
        }
    }

    /// [`terminate_tree`] for the followed `child`.
    pub fn terminate(&self, child: &mut Child, grace: Duration) {
        #[cfg(windows)]
        if let Some(job) = self.job.as_ref().filter(|job| job.terminate()) {
            let _ = child.wait();
            let until = std::time::Instant::now() + TREE_EXIT_WAIT;
            while job.is_running() && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            return;
        }
        terminate_tree(child, grace);
    }
}

#[cfg(unix)]
fn signal_group(child: &Child, signal: libc::c_int) {
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: plain syscall. The child is not reaped yet, so `-pid` is still its group (or
        // no group at all when it was not spawned with `own_group`, and the call fails).
        unsafe {
            libc::kill(-pid, signal);
        }
    }
}

/// How long killing a tree waits for the processes the child started to be gone.
#[cfg(windows)]
const TREE_EXIT_WAIT: Duration = Duration::from_secs(5);

#[cfg(windows)]
pub use windows_job::Job;
#[cfg(windows)]
pub use windows_tree::{ProcessTree, terminate_matching};

/// `taskkill /T /F` from `pid`, then waits (up to [`TREE_EXIT_WAIT`]) until what the child
/// started is gone: termination is asynchronous, and until a process is gone the files it
/// holds open can't be opened or deleted. The child itself is left to its owner to reap.
#[cfg(windows)]
fn taskkill_tree_of(pid: u32) {
    let started = windows_tree::descendants(pid);
    // When the child started nothing, killing it alone is the whole job:
    // `taskkill` would be a process spawn (measured at ~0.7 s here) for the
    // same outcome, and the callers kill the child themselves.
    if started.is_empty() {
        return;
    }
    let mut taskkill = Command::new("taskkill");
    prepare(&mut taskkill)
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = taskkill.status();
    windows_tree::wait_all(&started, TREE_EXIT_WAIT);
}

/// The registry environment behind [`registry_env_changes`], read with
/// `CreateEnvironmentBlock` as Explorer does for the programs it starts after a
/// `WM_SETTINGCHANGE`. It is read again only after `HKCU\Environment` or the machine's
/// `Environment` key reports a change, so spawning a child costs two event polls.
#[cfg(windows)]
mod registry_env {
    use parking_lot::Mutex;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::Security::{TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY};
    use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
        REG_NOTIFY_THREAD_AGNOSTIC, RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, OpenProcessToken, ResetEvent, WaitForSingleObject,
    };

    type Vars = Vec<(OsString, OsString)>;

    /// An open registry key and the event its next change signals.
    struct Watch {
        key: HKEY,
        event: OwnedHandle,
    }

    // SAFETY: a registry key handle is a kernel handle, usable from any thread.
    unsafe impl Send for Watch {}

    impl Watch {
        fn new(root: HKEY, path: &str) -> Option<Self> {
            let path: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
            let mut key: HKEY = std::ptr::null_mut();
            // SAFETY: `path` is NUL-terminated; `key` receives a handle the watch owns.
            if unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, KEY_NOTIFY, &mut key) } != ERROR_SUCCESS {
                return None;
            }
            // SAFETY: plain call; a non-null result is a manual-reset event handle owned here.
            let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if event.is_null() {
                // SAFETY: `key` was opened above and is closed once.
                unsafe { RegCloseKey(key) };
                return None;
            }
            // SAFETY: as above.
            let watch = Watch { key, event: unsafe { OwnedHandle::from_raw_handle(event) } };
            watch.arm().then_some(watch)
        }

        /// Asks to be told of the key's next change; `false` when it cannot be watched.
        fn arm(&self) -> bool {
            let filter = REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_THREAD_AGNOSTIC;
            // SAFETY: both handles are owned by the watch and open.
            let status = unsafe { RegNotifyChangeKeyValue(self.key, 0, filter, self.event.as_raw_handle(), 1) };
            status == ERROR_SUCCESS
        }

        /// Whether the key changed since the last call; re-arms the watch when it did.
        fn changed(&self) -> bool {
            let event: HANDLE = self.event.as_raw_handle();
            // SAFETY: an event handle owned by the watch.
            if unsafe { WaitForSingleObject(event, 0) } != WAIT_OBJECT_0 {
                return false;
            }
            // SAFETY: as above.
            unsafe { ResetEvent(event) };
            self.arm();
            true
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            // SAFETY: the key was opened by `Watch::new` and is closed once.
            unsafe { RegCloseKey(self.key) };
        }
    }

    struct State {
        startup: Vars,
        current: Vars,
        watches: Vec<Watch>,
    }

    static STATE: Mutex<Option<State>> = Mutex::new(None);

    pub(super) fn record() {
        let mut state = STATE.lock();
        if state.is_none() {
            *state = Some(start());
        }
    }

    fn start() -> State {
        // Watch before reading: a change in between is then read again, not missed.
        let watches = [
            (HKEY_CURRENT_USER, "Environment"),
            (HKEY_LOCAL_MACHINE, "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment"),
        ]
        .into_iter()
        .filter_map(|(root, path)| Watch::new(root, path))
        .collect();
        let startup = read().unwrap_or_default();
        State { current: startup.clone(), startup, watches }
    }

    pub(super) fn changes() -> Vec<(OsString, Option<OsString>)> {
        let mut guard = STATE.lock();
        let state = guard.get_or_insert_with(start);
        // Poll every watch: each one that fired must be re-armed.
        let changed = state.watches.iter().fold(false, |any, watch| watch.changed() | any);
        if changed && let Some(fresh) = read() {
            state.current = fresh;
        }
        if state.current == state.startup {
            return Vec::new();
        }
        super::registry_diff(&|k| std::env::var_os(k), &state.startup, &state.current)
    }

    /// The environment a program Explorer starts now would get; `None` when it cannot be read.
    pub(super) fn read() -> Option<Vars> {
        let mut token: HANDLE = std::ptr::null_mut();
        let access = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE;
        // SAFETY: this process's pseudo-handle; `token` receives a handle owned here.
        if unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token) } == 0 {
            return None;
        }
        // SAFETY: as above.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut block: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: an open token; `block` receives a block destroyed below.
        if unsafe { CreateEnvironmentBlock(&mut block, token.as_raw_handle(), 0) } == 0 || block.is_null() {
            return None;
        }
        // SAFETY: the block holds `NAME=VALUE` entries, each NUL-terminated, then a final NUL.
        let vars = unsafe { parse_block(block as *const u16) };
        // SAFETY: the block was created above and is destroyed once.
        unsafe { DestroyEnvironmentBlock(block) };
        Some(vars)
    }

    /// # Safety
    /// `block` points to UTF-16 entries, each NUL-terminated, ended by an empty one.
    unsafe fn parse_block(block: *const u16) -> Vars {
        let mut vars = Vars::new();
        let mut at = block;
        loop {
            let mut len = 0;
            // SAFETY: the caller guarantees the terminating NULs.
            while unsafe { *at.add(len) } != 0 {
                len += 1;
            }
            if len == 0 {
                return vars;
            }
            // SAFETY: the `len` units before the NUL were just read.
            let entry = unsafe { std::slice::from_raw_parts(at, len) };
            // Per-drive directories (`=C:=C:\dir`) have an empty name: skip them.
            if let Some(eq) = entry.iter().skip(1).position(|&c| c == u16::from(b'=')) {
                let eq = eq + 1;
                vars.push((OsString::from_wide(&entry[..eq]), OsString::from_wide(&entry[eq + 1..])));
            }
            // SAFETY: the entry's NUL is followed by the next entry or the final NUL.
            at = unsafe { at.add(len + 1) };
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn reads_this_users_environment() {
            let vars = super::read().expect("environment block");
            let get = |k: &str| vars.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone());
            assert!(get("SystemRoot").is_some_and(|v| !v.is_empty()), "{vars:?}");
            assert!(get("Path").is_some_and(|v| !v.is_empty()), "{vars:?}");
            assert!(vars.iter().all(|(k, _)| !k.is_empty() && !k.to_string_lossy().contains('=')));
        }
    }
}

#[cfg(windows)]
mod windows_tree {
    use std::collections::HashSet;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::time::{Duration, Instant};
    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
    };
    use windows_sys::Win32::Foundation::{FILETIME, INVALID_HANDLE_VALUE, UNICODE_STRING};
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_BASIC_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, PROCESS_VM_READ, TerminateProcess, WaitForSingleObject,
    };

    /// Most bytes read for a command line or an environment; a larger one is not read at all.
    const MAX_TEXT: usize = 1 << 20;
    // Offsets in the 64-bit PEB and RTL_USER_PROCESS_PARAMETERS (Windows 7 and later).
    const PEB_PARAMETERS: usize = 0x20;
    const PARAMS_ENVIRONMENT: usize = 0x80;
    const PARAMS_ENVIRONMENT_SIZE: usize = 0x3F0;
    const PARAMS_READ: usize = PARAMS_ENVIRONMENT_SIZE + 8;

    /// Terminates the processes of this user that started after this one, whose command line passes `candidate`
    /// and whose current environment (`NAME=value` entries) passes `ours`. The command line is read with query
    /// rights only; memory-read and terminate rights are opened for candidates, and everything is checked again
    /// on that handle, so a reused pid is never hit. `TerminateProcess` runs no shutdown hooks.
    pub fn terminate_matching(candidate: impl Fn(&str) -> bool, ours: impl Fn(&[String]) -> bool) {
        let me = std::process::id();
        let Some(since) = open(me).as_ref().and_then(started) else { return };
        for (pid, _) in processes() {
            if pid == 0 || pid == me || !open(pid).and_then(|p| command_line(&p)).is_some_and(|l| candidate(&l)) {
                continue;
            }
            let Some(process) = open_with(pid, PROCESS_VM_READ | PROCESS_TERMINATE) else { continue };
            if command_line(&process).is_some_and(|l| candidate(&l))
                && started(&process).is_some_and(|at| at > since)
                && environment(&process).is_some_and(|e| ours(&e))
            {
                // SAFETY: an owned process handle opened with TERMINATE access.
                unsafe { TerminateProcess(process.as_raw_handle(), 1) };
            }
        }
    }

    pub(super) fn command_line(process: &OwnedHandle) -> Option<String> {
        let mut size = 0u32;
        // SAFETY: a size query with no buffer; it fails and reports the size it needs.
        unsafe {
            NtQueryInformationProcess(
                process.as_raw_handle(),
                ProcessCommandLineInformation,
                std::ptr::null_mut(),
                0,
                &mut size,
            )
        };
        if !(size_of::<UNICODE_STRING>()..=MAX_TEXT).contains(&(size as usize)) {
            return None;
        }
        // u64 elements keep the UNICODE_STRING header aligned.
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: a buffer of at least `size` bytes.
        let status = unsafe {
            NtQueryInformationProcess(
                process.as_raw_handle(),
                ProcessCommandLineInformation,
                buf.as_mut_ptr().cast(),
                size,
                &mut size,
            )
        };
        if status < 0 {
            return None;
        }
        // SAFETY: on success the buffer starts with a UNICODE_STRING whose text lies inside it.
        let text = unsafe {
            let s = &*buf.as_ptr().cast::<UNICODE_STRING>();
            if s.Buffer.is_null() {
                return None;
            }
            std::slice::from_raw_parts(s.Buffer, usize::from(s.Length) / 2)
        };
        Some(String::from_utf16_lossy(text))
    }

    /// The environment as it is now: a process may change its own after it started.
    pub(super) fn environment(process: &OwnedHandle) -> Option<Vec<String>> {
        if cfg!(not(target_pointer_width = "64")) {
            return None;
        }
        // SAFETY: plain data the call fills in.
        let mut basic: PROCESS_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a process handle opened with query access and a buffer of the stated size.
        let status = unsafe {
            NtQueryInformationProcess(
                process.as_raw_handle(),
                ProcessBasicInformation,
                (&mut basic as *mut PROCESS_BASIC_INFORMATION).cast(),
                size_of::<PROCESS_BASIC_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        if status != 0 || basic.PebBaseAddress.is_null() {
            return None;
        }
        let parameters = word(&read(process, basic.PebBaseAddress as usize + PEB_PARAMETERS, 8)?, 0);
        let block = read(process, parameters, PARAMS_READ)?;
        let size = word(&block, PARAMS_ENVIRONMENT_SIZE);
        if size > MAX_TEXT {
            return None;
        }
        let text = utf16(&read(process, word(&block, PARAMS_ENVIRONMENT), size)?);
        Some(text.split(|&c| c == 0).take_while(|e| !e.is_empty()).map(String::from_utf16_lossy).collect())
    }

    fn word(bytes: &[u8], at: usize) -> usize {
        u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes")) as usize
    }

    fn utf16(bytes: &[u8]) -> Vec<u16> {
        bytes.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect()
    }

    /// Exactly `len` bytes at `at` in the process, or nothing.
    fn read(process: &OwnedHandle, at: usize, len: usize) -> Option<Vec<u8>> {
        let mut buffer = vec![0u8; len];
        let mut got = 0;
        // SAFETY: a process handle opened with VM_READ access and a buffer of `len` bytes.
        let ok = unsafe {
            ReadProcessMemory(process.as_raw_handle(), at as *const _, buffer.as_mut_ptr().cast(), len, &mut got)
        };
        (ok != 0 && got == len).then_some(buffer)
    }

    /// Owned handles to a program and its current descendants, retained even if its launcher exits.
    pub struct ProcessTree {
        processes: Vec<OwnedHandle>,
    }

    impl ProcessTree {
        pub fn capture(pid: u32) -> Self {
            let Some(root) = open_with(pid, PROCESS_TERMINATE) else { return Self { processes: Vec::new() } };
            let children = descendants_with(pid, PROCESS_TERMINATE);
            Self { processes: std::iter::once(root).chain(children).collect() }
        }

        pub fn is_running(&self) -> bool {
            self.processes.iter().any(|process| {
                // SAFETY: an owned process handle opened with SYNCHRONIZE access.
                unsafe {
                    WaitForSingleObject(process.as_raw_handle(), 0) == windows_sys::Win32::Foundation::WAIT_TIMEOUT
                }
            })
        }

        /// Requests termination children first; poll `is_running` until termination completes.
        pub fn terminate(&self) {
            for process in self.processes.iter().rev() {
                // SAFETY: an owned process handle opened with TERMINATE access, never a reused pid.
                unsafe { TerminateProcess(process.as_raw_handle(), 1) };
            }
        }
    }

    /// Every process `root` started, directly or not, opened so it can be waited for. A
    /// parent's id is reused once it is gone, so a process counts only if it started after
    /// its parent.
    pub(super) fn descendants(root: u32) -> Vec<OwnedHandle> {
        descendants_with(root, 0)
    }

    fn descendants_with(root: u32, access: u32) -> Vec<OwnedHandle> {
        let Some(root_started) = open(root).as_ref().and_then(started) else { return Vec::new() };
        let processes = processes();
        let mut seen = HashSet::from([root]);
        let mut parents = vec![(root, root_started)];
        let mut found = Vec::new();
        while let Some((parent, parent_started)) = parents.pop() {
            for &(pid, ppid) in &processes {
                if ppid != parent || !seen.insert(pid) {
                    continue;
                }
                let Some(handle) = open_with(pid, access) else { continue };
                if let Some(at) = started(&handle).filter(|&at| at >= parent_started) {
                    parents.push((pid, at));
                    found.push(handle);
                }
            }
        }
        found
    }

    pub(super) fn wait_all(processes: &[OwnedHandle], within: Duration) {
        let until = Instant::now() + within;
        for process in processes {
            let left = until.saturating_duration_since(Instant::now());
            // SAFETY: a live process handle opened with SYNCHRONIZE access.
            unsafe { WaitForSingleObject(process.as_raw_handle(), left.as_millis().min(u32::MAX as u128 - 1) as u32) };
        }
    }

    /// (process id, parent process id) of every running process.
    fn processes() -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        // SAFETY: a snapshot handle owned here and an entry sized as the API requires.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
                return out;
            }
            let snapshot = OwnedHandle::from_raw_handle(snapshot);
            let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut more = Process32FirstW(snapshot.as_raw_handle(), &mut entry);
            while more != 0 {
                out.push((entry.th32ProcessID, entry.th32ParentProcessID));
                more = Process32NextW(snapshot.as_raw_handle(), &mut entry);
            }
        }
        out
    }

    fn open(pid: u32) -> Option<OwnedHandle> {
        open_with(pid, 0)
    }

    pub(super) fn open_with(pid: u32, access: u32) -> Option<OwnedHandle> {
        // SAFETY: plain call; a non-null result is a process handle owned by the caller.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | access, 0, pid) };
        // SAFETY: as above.
        (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    /// When the process started, in 100 ns ticks since 1601.
    fn started(process: &OwnedHandle) -> Option<u64> {
        let (mut created, mut exited, mut kernel, mut user) =
            (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        // SAFETY: a live process handle opened with query access; four out-parameters.
        let ok = unsafe { GetProcessTimes(process.as_raw_handle(), &mut created, &mut exited, &mut kernel, &mut user) };
        (ok != 0).then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

/// A kernel job object over one launched process tree. Everything a launch starts joins
/// the job by inheritance, so [`Job::terminate`] ends the whole tree — also processes
/// started after the launch's snapshot was taken, orphans of a launcher that already
/// exited (where a `taskkill /T /F` from the tracked pid no longer finds them), and
/// processes born in the window a process-enumeration kill would miss. Spawns assign
/// their root right after it starts; when the assignment fails (an enclosing job that
/// disallows nesting, an already-exited pid), callers fall back to `taskkill /T /F`.
#[cfg(windows)]
mod windows_job {
    use std::mem::size_of;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_LIMIT_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        IO_COUNTERS, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    /// A job object holding one launch's processes. The handle is kept open for the
    /// launch's lifetime: `KILL_ON_JOB_CLOSE` ends anything still in the job when the
    /// launch record (a run entry, a debug session) is finally dropped.
    pub struct Job(OwnedHandle);

    impl Job {
        /// Takes the just-started `child` into a new job, so everything it starts is in
        /// there too. `None` when the job could not be made or the process rejected the
        /// assignment (callers fall back to `taskkill /T /F` from the child's pid).
        pub fn for_child(child: &std::process::Child) -> Option<Job> {
            // SAFETY: the child's own handle is a live process handle.
            Self::from_handle(child.as_raw_handle(), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
        }

        /// [`Job::for_child`] whose processes outlive the handle: a daemon the child
        /// leaves behind on purpose keeps running.
        pub(super) fn tracking(child: &std::process::Child) -> Option<Job> {
            use std::os::windows::io::AsRawHandle;
            Self::from_handle(child.as_raw_handle(), 0)
        }

        /// [`Job::for_child`] for a process known by its id (a PTY child, a follow-up run,
        /// a `tokio` child). `None` when the id no longer names an openable process — a
        /// caller that holds the child cannot have had it reaped, so this is a dead or
        /// already-gone launch.
        pub fn for_pid(pid: u32) -> Option<Job> {
            // SAFETY: plain call; a non-null result is a process handle owned by the caller.
            // Assignment needs `SET_QUOTA | TERMINATE` on the process.
            let handle = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
            if handle.is_null() {
                return None;
            }
            // SAFETY: the handle was just opened and is owned here.
            let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
            Self::from_handle(handle.as_raw_handle(), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
        }

        fn from_handle(handle: RawHandle, limit_flags: u32) -> Option<Job> {
            // SAFETY: plain calls; a non-null result is a job handle owned by the caller.
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() || job == INVALID_HANDLE_VALUE {
                return None;
            }
            // SAFETY: the job handle is owned here and `limits` is sized as the API requires.
            let job = unsafe { OwnedHandle::from_raw_handle(job) };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
                BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                    PerProcessUserTimeLimit: 0,
                    PerJobUserTimeLimit: 0,
                    LimitFlags: limit_flags,
                    MinimumWorkingSetSize: 0,
                    MaximumWorkingSetSize: 0,
                    ActiveProcessLimit: 0,
                    Affinity: 0,
                    PriorityClass: 0,
                    SchedulingClass: 0,
                },
                IoInfo: IO_COUNTERS {
                    ReadOperationCount: 0,
                    WriteOperationCount: 0,
                    OtherOperationCount: 0,
                    ReadTransferCount: 0,
                    WriteTransferCount: 0,
                    OtherTransferCount: 0,
                },
                ProcessMemoryLimit: 0,
                JobMemoryLimit: 0,
                PeakProcessMemoryUsed: 0,
                PeakJobMemoryUsed: 0,
            };
            // SAFETY: the job handle is owned here and `limits` is sized as the API requires.
            let ok = unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    &mut limits as *mut _ as *const _,
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return None;
            }
            // SAFETY: the process handle belongs to the just-spawned child and outlives
            // this call; the job handle is owned here.
            let ok = unsafe { AssignProcessToJobObject(job.as_raw_handle(), handle) };
            if ok == 0 {
                return None;
            }
            Some(Job(job))
        }

        /// Adds another just-started root of the same launch to the job (a Go build's
        /// follow-up run, a JVM a debug session starts itself). `false` when it did not
        /// take; the process then relies on its own kill.
        pub fn assign_pid(&self, pid: u32) -> bool {
            // SAFETY: plain call; the handle is opened only to assign it, and the job
            // handle is owned and valid.
            let handle = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
            if handle.is_null() {
                return false;
            }
            // SAFETY: both handles are valid for the duration of the call.
            let ok = unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), handle) };
            // SAFETY: the process handle was opened above and is owned here.
            unsafe { drop(OwnedHandle::from_raw_handle(handle)) };
            ok != 0
        }

        /// Whether the running process belongs to this specific launch's job.
        pub fn contains_pid(&self, pid: u32) -> bool {
            // SAFETY: a non-null result is a process handle owned by this call.
            let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if handle.is_null() {
                return false;
            }
            // SAFETY: the process handle was just opened above and the job handle is owned here.
            let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
            let mut contained = 0;
            // SAFETY: both handles remain valid and `contained` is a writable BOOL.
            (unsafe { IsProcessInJob(handle.as_raw_handle(), self.0.as_raw_handle(), &mut contained) }) != 0
                && contained != 0
        }

        /// Terminates every process in the job. `false` when the call failed (the job
        /// handle is invalid): callers then fall back to `taskkill /T /F`. Termination is
        /// asynchronous; poll [`Job::is_running`] (bounded by [`TREE_EXIT_WAIT`]) until
        /// the tree is gone.
        pub fn terminate(&self) -> bool {
            // SAFETY: a job handle owned here.
            unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) != 0 }
        }

        /// Whether any process of the launch is still in the job. When the job's state
        /// cannot be read, reports gone: waits on this must not wedge, and a kill via
        /// [`Job::terminate`] does not depend on the answer.
        pub fn is_running(&self) -> bool {
            // A list of one is the common case; `ERROR_MORE_DATA` says the real list is
            // longer, which means there are processes.
            let mut list = JOBOBJECT_BASIC_PROCESS_ID_LIST {
                NumberOfAssignedProcesses: 0,
                NumberOfProcessIdsInList: 0,
                ProcessIdList: [0],
            };
            let mut returned = 0u32;
            // SAFETY: the job handle is owned here and `list` is sized as the API requires.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.0.as_raw_handle(),
                    JobObjectBasicProcessIdList,
                    &mut list as *mut _ as *mut _,
                    size_of::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() as u32,
                    &mut returned,
                )
            };
            if ok != 0 {
                list.NumberOfProcessIdsInList > 0
            } else {
                std::io::Error::last_os_error().raw_os_error() == Some(ERROR_MORE_DATA as i32)
            }
        }
    }
}

/// Gives `cmd` the host's environment back when the IDE runs from an AppImage. `AppRun` and
/// its hooks point `LD_LIBRARY_PATH`, `PATH`, `XDG_DATA_DIRS`, `GIO_MODULE_DIR`, `GTK_PATH`,
/// `GST_PLUGIN_*`, ... into the mounted image for the IDE itself; a host program that
/// inherits them loads the image's (older) libraries and plugins next to its own, e.g.
/// `curl: symbol lookup error ... nghttp2_...`. The IDE process keeps its environment
/// (WebKit and GTK still need it). Then applies the [`set_env_overlay`] variables and
/// those of a manual HTTP proxy ([`crate::proxy_settings::ProxySettings::child_env`]),
/// and the login shell's variables this process lacks ([`shell_env`]: an app started from
/// Finder/Dock doesn't have what rc files export, such as `GOPATH`, `JAVA_HOME` or
/// `MAVEN_OPTS`). A child whose `current_dir` is inside a project also gets the project's
/// environment ([`crate::project_env`]), so set it first. Variables the call site has
/// already set are kept.
pub fn host_env(cmd: &mut Command) -> &mut Command {
    host_env_with(cmd, NO_NAMES)
}

/// [`host_env`] for a child that gets the variables `later` names after it. A proxy variable among
/// those, or set on `cmd` already, leaves the manual proxy's of that name out in both cases.
pub fn host_env_with<K: AsRef<OsStr>>(cmd: &mut Command, later: impl IntoIterator<Item = K>) -> &mut Command {
    let dir = cmd.get_current_dir().map(Path::to_path_buf);
    let shell: Vec<_> = shell_env_for(dir.as_deref()).collect();
    // A caller may have added the shell's already: those are no choice made for this child.
    let from_shell = |k: &OsStr, v: Option<&OsStr>| shell.iter().any(|(n, value)| n == k && v == Some(value));
    let chosen = cmd.get_envs().filter(|(k, v)| !from_shell(k, *v)).map(|(k, _)| k.to_owned());
    let own: Vec<OsString> = chosen.chain(owned(later)).collect();
    let fixes = child_env_changes(dir.as_deref(), &own);
    add_unset(cmd, fixes, shell);
    cmd
}

/// Applies `fixes`, then `shell`, except to the variables `cmd` sets itself.
fn add_unset(cmd: &mut Command, fixes: Vec<(OsString, Option<OsString>)>, shell: Vec<(OsString, OsString)>) {
    if fixes.is_empty() && shell.is_empty() {
        return;
    }
    let explicit: Vec<OsString> = cmd.get_envs().map(|(k, _)| k.to_owned()).collect();
    // The registry calls it `Path`, a call site `PATH`.
    let unset = |key: &OsStr| !explicit.iter().any(|e| same_key(e, key));
    for (key, value) in fixes.into_iter().filter(|(k, _)| unset(k)) {
        match value {
            Some(v) => cmd.env(key, v),
            None => cmd.env_remove(key),
        };
    }
    for (key, value) in shell.into_iter().filter(|(k, _)| unset(k)) {
        cmd.env(key, value);
    }
}

/// The [`host_env`] changes as `(name, value)` pairs, `None` meaning "remove", for spawners
/// that are not a `std::process::Command` (a PTY `CommandBuilder`). Apply before the call
/// site's own variables. Empty outside an AppImage without an overlay.
pub fn host_env_fixes() -> Vec<(OsString, Option<OsString>)> {
    child_env_changes(None, &[])
}

/// [`host_env_fixes`] for a child started in `dir`, the environment of the project holding it included.
pub fn host_env_fixes_in(dir: &Path) -> Vec<(OsString, Option<OsString>)> {
    child_env_changes(Some(dir), &[])
}

/// This process's environment as a child should inherit it (see [`host_env`]), for call
/// sites that build a child's environment from the IDE's own instead of inheriting it.
pub fn host_vars() -> impl Iterator<Item = (OsString, OsString)> {
    apply_changes(std::env::vars_os().collect(), &child_env_changes(None, &[])).into_iter()
}

/// [`host_vars`] for a child started in `dir`.
pub fn host_vars_in(dir: &Path) -> impl Iterator<Item = (OsString, OsString)> {
    host_vars_with(dir, NO_NAMES)
}

/// [`host_vars_in`] for starting a child that gets the variables `later` names after them, as [`host_env_with`].
pub fn host_vars_with<K: AsRef<OsStr>>(
    dir: &Path,
    later: impl IntoIterator<Item = K>,
) -> impl Iterator<Item = (OsString, OsString)> {
    let own: Vec<OsString> = owned(later).collect();
    apply_changes(std::env::vars_os().collect(), &child_env_changes(Some(dir), &own)).into_iter()
}

/// The other case of each proxy variable in `own`, with its value, while a manual proxy is set: for a program that
/// another process starts over its own environment, from which ours can't be removed.
pub fn manual_proxy_twins<'a>(own: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<(String, String)> {
    if cfg!(windows) || !crate::proxy_settings::proxy().manual() {
        return Vec::new();
    }
    let own: Vec<_> = own.into_iter().collect();
    let names = crate::proxy_settings::PROXY_ENV.into_iter().chain(["NO_PROXY", "no_proxy"]);
    let value = |name: &str| own.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| (*v).to_owned());
    let unset = names.filter(|name| !own.iter().any(|(k, _)| k == name));
    unset.filter_map(|name| Some((name.to_owned(), value(name)?))).collect()
}

fn owned<K: AsRef<OsStr>>(names: impl IntoIterator<Item = K>) -> impl Iterator<Item = OsString> {
    names.into_iter().map(|name| name.as_ref().to_owned())
}

/// Whether `(key, value)` can go into a Windows environment block (`KEY=VALUE\0`
/// entries, then a final `\0`). `CreateProcessW` / `NtCreateUserProcess` returns
/// `ERROR_INVALID_PARAMETER` (os error 87) when an entry has an empty name or an
/// interior NUL. That happens when a `REG_MULTI_SZ` user environment value is
/// loaded into the process or re-read from the registry (#6806): the extra NUL
/// is treated as an entry separator and leaves a fragment with no `=`.
pub fn is_spawnable_env_pair(key: &OsStr, value: &OsStr) -> bool {
    !key.is_empty() && !contains_ascii(key, 0) && !contains_ascii(key, b'=') && !contains_ascii(value, 0)
}

fn contains_ascii(s: &OsStr, byte: u8) -> bool {
    s.as_encoded_bytes().contains(&byte)
}

/// [`host_vars`] without pairs that a Windows PTY spawn would reject.
pub fn spawnable_host_vars() -> impl Iterator<Item = (OsString, OsString)> {
    host_vars().filter(|(k, v)| is_spawnable_env_pair(k, v))
}

/// [`host_vars_with`] without pairs that a Windows PTY spawn would reject.
pub fn spawnable_host_vars_with<K: AsRef<OsStr>>(
    dir: &Path,
    later: impl IntoIterator<Item = K>,
) -> impl Iterator<Item = (OsString, OsString)> {
    host_vars_with(dir, later).filter(|(k, v)| is_spawnable_env_pair(k, v))
}

/// [`std::env::var_os`] as a child should see it (see [`host_env`]), the login shell's value
/// included when this process lacks the variable.
pub fn host_var_os(key: impl AsRef<OsStr>) -> Option<OsString> {
    host_var_os_for(None, key.as_ref())
}

/// [`host_var_os`] for a child started in `dir`.
pub fn host_var_os_in(dir: &Path, key: impl AsRef<OsStr>) -> Option<OsString> {
    host_var_os_for(Some(dir), key.as_ref())
}

fn host_var_os_for(dir: Option<&Path>, key: &OsStr) -> Option<OsString> {
    match child_env_changes(dir, &[]).into_iter().find(|(k, _)| same_key(k, key)) {
        Some((_, fixed)) => fixed,
        // Not in the overlay or the project's environment either: both are in the changes.
        None => std::env::var_os(key)
            .or_else(|| login_env()?.iter().find(|(k, _)| k == key).map(|(_, value)| value.clone())),
    }
}

/// `vars` with `changes` applied (`None` removes), new names appended.
fn apply_changes(
    mut vars: Vec<(OsString, OsString)>,
    changes: &[(OsString, Option<OsString>)],
) -> Vec<(OsString, OsString)> {
    for (key, value) in changes {
        let at = vars.iter().position(|(k, _)| same_key(k, key));
        match (at, value) {
            (Some(i), Some(v)) => vars[i].1 = v.clone(),
            (Some(i), None) => {
                vars.remove(i);
            }
            (None, Some(v)) => vars.push((key.clone(), v.clone())),
            (None, None) => {}
        }
    }
    vars
}

/// The registry's changes (Windows), the AppImage fixes, the overlay, the manual proxy's,
/// then those of the project holding `dir` (a later one wins); one entry per name. The child sets
/// its `own` variables itself.
fn child_env_changes(dir: Option<&Path>, own: &[OsString]) -> Vec<(OsString, Option<OsString>)> {
    let mut changes = registry_env_changes();
    changes.extend(appimage_fixes());
    let overlay = env_overlay();
    changes.retain(|(k, _)| !overlay.iter().any(|(o, _)| same_key(o, k)));
    changes.extend(overlay.iter().cloned());
    // A manual HTTP proxy reaches tools that read `HTTP_PROXY` (language servers, git, curl).
    let project = dir.map(crate::project_env::for_dir).unwrap_or_default();
    let mut proxy = crate::proxy_settings::proxy().child_env();
    // Tools read either case of a name, so ours would win over the user's. Removed, not left out:
    // the inherited value that ours hid must not come back.
    for (name, value) in &mut proxy {
        if own.iter().chain(project.iter().map(|(k, _)| k)).any(|n| n.eq_ignore_ascii_case(&*name)) {
            *value = None;
        }
    }
    changes.retain(|(k, _)| !proxy.iter().any(|(p, _)| same_key(p, k)));
    changes.extend(proxy);
    changes.retain(|(k, _)| !project.iter().any(|(p, _)| same_key(p, k)));
    changes.extend(project.iter().cloned());
    changes
}

/// Whether two variable names are the same variable: Windows ignores case (`Path` is `PATH`).
pub(crate) fn same_key(a: &OsStr, b: &OsStr) -> bool {
    if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
}

/// What changed in the environment Windows gives new programs (the registry's machine and
/// user variables) since this process started. A program installed meanwhile (Node.js, a
/// JDK) adds its folder to `Path`; a child of the IDE must find it, as a program started
/// from Explorer would, without restarting the IDE. Empty elsewhere.
fn registry_env_changes() -> Vec<(OsString, Option<OsString>)> {
    #[cfg(windows)]
    {
        registry_env::changes()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Remembers the registry environment this process starts with, so that later changes reach
/// new children. Call at startup (otherwise the first child spawn records it). Does nothing
/// outside Windows.
pub fn record_startup_registry_env() {
    #[cfg(windows)]
    registry_env::record();
}

/// The entry of a `PATH`-like list as compared: without a trailing separator, and on
/// Windows without case.
#[cfg_attr(not(windows), allow(dead_code))]
fn path_entry_key(dir: &Path) -> String {
    let text = dir.to_string_lossy();
    let text = text.trim_end_matches(['\\', '/']);
    if cfg!(windows) { text.to_ascii_lowercase() } else { text.to_owned() }
}

/// `old` → `fresh` applied to this process's `PATH`-like list `process`: entries that
/// `fresh` dropped are removed and those it added are appended, so what the IDE put on
/// `PATH` itself (managed tools, the user's `Path`) stays where it is.
#[cfg_attr(not(windows), allow(dead_code))]
fn rebase_path_list(process: &OsStr, old: &OsStr, fresh: &OsStr) -> OsString {
    let entries = |list: &OsStr| -> Vec<std::path::PathBuf> {
        std::env::split_paths(list).filter(|d| !d.as_os_str().is_empty()).collect()
    };
    let old: Vec<String> = entries(old).iter().map(|d| path_entry_key(d)).collect();
    let fresh = entries(fresh);
    let fresh_keys: Vec<String> = fresh.iter().map(|d| path_entry_key(d)).collect();
    let mut out: Vec<std::path::PathBuf> = entries(process)
        .into_iter()
        .filter(|d| {
            let key = path_entry_key(d);
            !old.contains(&key) || fresh_keys.contains(&key)
        })
        .collect();
    for (dir, key) in fresh.into_iter().zip(fresh_keys) {
        if !old.contains(&key) && !out.iter().any(|d| path_entry_key(d) == key) {
            out.push(dir);
        }
    }
    std::env::join_paths(out).unwrap_or_else(|_| process.to_owned())
}

/// The changes that bring this process's environment (`process`) from the registry
/// environment it started with (`old`) to the current one (`fresh`): new and changed
/// variables; removed ones while this process still has the value it started with; and
/// `PATH` rebased ([`rebase_path_list`]).
#[cfg_attr(not(windows), allow(dead_code))]
fn registry_diff(
    process: &dyn Fn(&OsStr) -> Option<OsString>,
    old: &[(OsString, OsString)],
    fresh: &[(OsString, OsString)],
) -> Vec<(OsString, Option<OsString>)> {
    let get =
        |vars: &[(OsString, OsString)], k: &OsStr| vars.iter().find(|(n, _)| same_key(n, k)).map(|(_, v)| v.clone());
    let mut out = Vec::new();
    for (key, value) in fresh {
        let before = get(old, key);
        if before.as_ref() == Some(value) {
            continue;
        }
        let current = process(key);
        if key.eq_ignore_ascii_case("PATH") {
            let current = current.unwrap_or_default();
            let rebased = rebase_path_list(&current, before.as_deref().unwrap_or_default(), value);
            if rebased != current {
                out.push((key.clone(), Some(rebased)));
            }
        } else if current.as_ref() != Some(value) {
            out.push((key.clone(), Some(value.clone())));
        }
    }
    for (key, value) in old {
        if get(fresh, key).is_none() && process(key).as_ref() == Some(value) {
            out.push((key.clone(), None));
        }
    }
    out
}

/// Read on every call, not cached: startup rewrites `PATH` (login shell, managed tools).
fn appimage_fixes() -> Vec<(OsString, Option<OsString>)> {
    if !cfg!(target_os = "linux") || std::env::var_os("APPDIR").is_none() {
        return Vec::new();
    }
    appimage_env_fixes(&std::env::vars_os().collect::<Vec<_>>())
}

/// Variables the AppImage runtime sets to describe the IDE's own launch.
const APPIMAGE_LAUNCH_VARS: [&str; 4] = ["APPDIR", "APPIMAGE", "ARGV0", "OWD"];

/// What to change in `vars` (an environment) so a child sees the host's environment rather
/// than the AppImage's: every `:`-separated entry inside `$APPDIR` — or inside *any*
/// AppImage mount, since an in-app update restart inherits the previous mount's entries
/// alongside the new one — is dropped (a saved `<NAME>_ORIG` wins when present),
/// variables left empty are removed, and so are the runtime's own launch variables.
/// Nothing changes when `APPDIR` is not set.
fn appimage_env_fixes(vars: &[(OsString, OsString)]) -> Vec<(OsString, Option<OsString>)> {
    let get = |name: &str| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v);
    let Some(appdir) =
        get("APPDIR").and_then(|v| v.to_str()).map(|v| v.trim_end_matches('/')).filter(|v| !v.is_empty())
    else {
        return Vec::new();
    };
    let inside = |entry: &str| {
        let own = entry.strip_prefix(appdir).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        // AppImages extract to `/tmp/.mount_<name>`; an entry under another mount is
        // another image's (e.g. the pre-update one a restart inherited), never the host's.
        own || entry.starts_with("/tmp/.mount_")
    };
    let mut fixes = Vec::new();
    for (key, value) in vars {
        let (Some(name), Some(value)) = (key.to_str(), value.to_str()) else { continue };
        let fixed = if APPIMAGE_LAUNCH_VARS.contains(&name) {
            None
        } else if value.split(':').any(inside) {
            match get(&format!("{name}_ORIG")) {
                Some(orig) => Some(orig.clone()),
                None => {
                    let kept: Vec<&str> = value.split(':').filter(|e| !e.is_empty() && !inside(e)).collect();
                    Some(OsString::from(kept.join(":")))
                }
            }
        } else if name == "GTK_THEME" && value.is_empty() {
            // linuxdeploy-plugin-gtk exports `GTK_THEME="$APPIMAGE_GTK_THEME"`, usually empty.
            None
        } else {
            continue;
        };
        fixes.push((key.clone(), fixed.filter(|v| !v.is_empty())));
    }
    fixes
}

type Vars = Arc<Vec<(OsString, OsString)>>;
type Changes = Arc<Vec<(OsString, Option<OsString>)>>;

static SHELL_ENV: RwLock<Option<Vars>> = RwLock::new(None);
static OVERLAY: RwLock<Option<Changes>> = RwLock::new(None);

/// Records the login shell's environment: read at startup off the main thread, and again
/// by Reload Environment.
pub fn set_shell_env(vars: Vec<(OsString, OsString)>) {
    *SHELL_ENV.write() = Some(Arc::new(vars));
}

/// The login shell's environment as last read, all of it (`None` until it has been read).
pub fn login_env() -> Option<Vars> {
    SHELL_ENV.read().clone()
}

/// The login shell's variables this process lacks: an app started from Finder/Dock gets only
/// PATH from the shell, not what rc files export (API keys and provider switches, SDK homes...).
/// Apply before a call site's own variables so those win. Empty until the shell has been read.
/// Names the overlay sets are left out: [`host_env`] gives them their value.
pub fn shell_env() -> impl Iterator<Item = (OsString, OsString)> {
    shell_env_for(None)
}

/// [`shell_env`] for a child started in `dir`: names the environment of the project holding
/// it sets are left out too.
pub fn shell_env_in(dir: &Path) -> impl Iterator<Item = (OsString, OsString)> {
    shell_env_for(Some(dir))
}

fn shell_env_for(dir: Option<&Path>) -> impl Iterator<Item = (OsString, OsString)> {
    let overlay = env_overlay();
    let project = dir.map(crate::project_env::for_dir).unwrap_or_default();
    let vars = login_env().unwrap_or_default();
    let lacking: Vec<_> = vars
        .iter()
        .filter(|(k, _)| {
            std::env::var_os(k).is_none()
                && !overlay.iter().any(|(o, _)| same_key(o, k))
                && !project.iter().any(|(p, _)| same_key(p, k))
        })
        .cloned()
        .collect();
    lacking.into_iter()
}

/// Variables every child process gets on top of this process's environment (`None`: removed)
/// unless its call site sets them: an environment re-read after startup (this process's own
/// can't change safely once threads run) and the project's (`remoteEnv`). Replaces the
/// previous overlay; children already running keep what they started with.
pub fn set_env_overlay(changes: Vec<(OsString, Option<OsString>)>) {
    *OVERLAY.write() = Some(Arc::new(changes));
}

/// The current [`set_env_overlay`] variables.
pub fn env_overlay() -> Changes {
    OVERLAY.read().clone().unwrap_or_default()
}

const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// File names an executable `name` may have on disk. Unix: the name itself. Windows: the
/// name when it already ends in a `PATHEXT` extension, else the name with each
/// extension (an extensionless file is not executable there).
pub fn executable_names(name: &str, windows: bool, pathext: Option<&str>) -> Vec<String> {
    if !windows {
        return vec![name.to_owned()];
    }
    let exts: Vec<&str> = pathext
        .filter(|p| !p.trim().is_empty())
        .unwrap_or(DEFAULT_PATHEXT)
        .split(';')
        .map(str::trim)
        .filter(|e| e.starts_with('.') && e.len() > 1)
        .collect();
    let lower = name.to_ascii_lowercase();
    if exts.iter().any(|e| lower.ends_with(&e.to_ascii_lowercase())) {
        return vec![name.to_owned()];
    }
    exts.iter().map(|e| format!("{name}{}", e.to_ascii_lowercase())).collect()
}

/// File name of a build's wrapper script: `gradlew` and `mvnw` are `gradlew.bat` and `mvnw.cmd` on
/// Windows (a POSIX script cannot be started there); any other name is returned as is.
pub fn wrapper_file(name: &'static str, windows: bool) -> &'static str {
    match (name, windows) {
        ("gradlew", true) => "gradlew.bat",
        ("mvnw", true) => "mvnw.cmd",
        _ => name,
    }
}

/// First `search` directory holding `name` (see [`executable_names`]).
pub fn find_executable_in(
    name: &str,
    search: &OsStr,
    windows: bool,
    pathext: Option<&str>,
) -> Option<std::path::PathBuf> {
    let names = executable_names(name, windows, pathext);
    std::env::split_paths(search)
        .filter(|d| !d.as_os_str().is_empty())
        .find_map(|dir| names.iter().map(|n| dir.join(n)).find(|p| p.is_file()))
}

/// Whether `program` is a script to start as `/bin/sh <program>`: on Unix, a `#!` script
/// without the execute bit — a `mvnw` / `gradlew` committed from Windows or unpacked from a
/// zip — which `exec` refuses with `EACCES`. The file's mode is left alone, as other IDEs do.
pub fn needs_sh(program: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;
        let mut magic = [0u8; 2];
        program.is_absolute()
            && std::fs::metadata(program).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 == 0)
            && std::fs::File::open(program).and_then(|mut f| f.read_exact(&mut magic)).is_ok()
            && &magic == b"#!"
    }
    #[cfg(not(unix))]
    {
        let _ = program;
        false
    }
}

/// [`find_executable_in`] for this platform (`PATHEXT` from the environment).
pub fn find_executable(name: &str, search: &OsStr) -> Option<std::path::PathBuf> {
    let pathext = host_var_os("PATHEXT");
    find_executable_in(name, search, cfg!(windows), pathext.as_deref().and_then(|p| p.to_str()))
}

/// The user's own `PATH` entries on Windows (`HKCU\Environment`), the part of the
/// merged `PATH` a process may not inherit — an IDE started before the variable was
/// edited, or as a different user, sees only the machine entries. `%VAR%` references
/// (`REG_EXPAND_SZ`) are expanded against the current environment. `None` elsewhere:
/// there a login shell already supplies the user's whole `PATH`.
#[cfg(windows)]
pub fn user_path() -> Option<OsString> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, wide("Environment").as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS {
            return None;
        }
        let value = read_registry_string(key, &wide("Path"));
        RegCloseKey(key);
        value.filter(|v| !v.trim().is_empty()).map(OsString::from)
    }
}

/// The string of value `name` under open `key`: `REG_SZ` as-is, `REG_EXPAND_SZ` expanded
/// against the current environment. `None` when the value is missing or unreadable.
///
/// A `REG_EXPAND_SZ` value's first size query reports the unexpanded size, so a value
/// that grows when expanded is re-read at the size the failed call reports. And the
/// terminating NUL can leak into the read buffer with a stray UTF-16 unit behind it —
/// seen with a `REG_EXPAND_SZ` user `Path`, where it made `env::set_var("PATH", …)`
/// panic with "strings passed to WinAPI cannot contain NULs" — so the text is cut at
/// the first NUL, not just stripped of trailing ones.
#[cfg(windows)]
fn read_registry_string(key: windows_sys::Win32::System::Registry::HKEY, name: &[u16]) -> Option<String> {
    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW};

    const FLAGS: u32 = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut kind = 0u32;
    let mut len = 0u32;
    // SAFETY: `name` is NUL-terminated and the size query writes only `kind` and `len`.
    let status =
        unsafe { RegGetValueW(key, std::ptr::null(), name.as_ptr(), FLAGS, &mut kind, std::ptr::null_mut(), &mut len) };
    if status != ERROR_SUCCESS || len == 0 {
        return None;
    }
    let buf = loop {
        let mut buf = vec![0u16; len as usize / 2 + 1];
        // SAFETY: as above; the buffer holds at least the `len` bytes the call may write.
        let status = unsafe {
            RegGetValueW(key, std::ptr::null(), name.as_ptr(), FLAGS, &mut kind, buf.as_mut_ptr() as *mut _, &mut len)
        };
        if status == ERROR_SUCCESS {
            break buf;
        }
        if status != ERROR_MORE_DATA || len == 0 {
            return None;
        }
    };
    let text = String::from_utf16_lossy(&buf);
    let end = text.find('\0').unwrap_or(text.len());
    Some(text[..end].to_owned())
}

/// The user's own `PATH` entries; `None` outside Windows (see the Windows impl).
#[cfg(not(windows))]
pub fn user_path() -> Option<OsString> {
    None
}

/// `path` followed by the [`user_path`] entries it lacks.
pub fn with_user_path(path: &OsStr) -> OsString {
    user_path().map_or_else(|| path.to_owned(), |user| append_path_entries(path, &user))
}

fn append_path_entries(path: &OsStr, extra: &OsStr) -> OsString {
    let mut dirs: Vec<std::path::PathBuf> = std::env::split_paths(path).filter(|d| !d.as_os_str().is_empty()).collect();
    for dir in std::env::split_paths(extra).filter(|d| !d.as_os_str().is_empty()) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).unwrap_or_else(|_| path.to_owned())
}

#[cfg(test)]
mod tests;

#[cfg(all(test, unix))]
mod kill_tests {
    use super::*;
    use std::path::Path;
    use std::time::Instant;

    /// Runs `script` in `sh` as its own group's leader and waits for it to write `ready`.
    fn start(script: &str, ready: &Path) -> Child {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(script);
        let child = own_group(&mut cmd).spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready.exists() {
            assert!(Instant::now() < deadline, "the script never got ready");
            std::thread::sleep(Duration::from_millis(10));
        }
        child
    }

    fn assert_gone(pid: libc::pid_t) {
        let deadline = Instant::now() + Duration::from_secs(5);
        // SAFETY: signal 0 only checks that the process exists.
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(Instant::now() < deadline, "process {pid} survived");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn kill_tree_kills_what_the_child_started() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let script = format!("sleep 30 & echo $! > '{0}.tmp' && mv '{0}.tmp' '{0}'; wait", pid_file.display());
        let mut child = start(&script, &pid_file);
        let grandchild: libc::pid_t = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        kill_tree(&mut child);
        assert!(child.try_wait().unwrap().is_some(), "the child is reaped");
        assert_gone(grandchild);
    }

    #[test]
    fn terminate_tree_lets_the_child_clean_up() {
        let dir = tempfile::tempdir().unwrap();
        let (ready, cleaned) = (dir.path().join("ready"), dir.path().join("cleaned"));
        let script = format!(
            "trap 'touch \"{}\"; exit 0' TERM; touch \"{}\"; sleep 30 & wait",
            cleaned.display(),
            ready.display()
        );
        let mut child = start(&script, &ready);
        terminate_tree(&mut child, Duration::from_millis(500));
        assert!(cleaned.exists(), "the SIGTERM handler ran before the SIGKILL");
        assert!(child.try_wait().unwrap().is_some(), "the child is reaped");
    }

    #[test]
    fn terminate_tree_still_kills_a_child_that_ignores_sigterm() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let script = format!("trap '' TERM; touch \"{}\"; while :; do sleep 1; done", ready.display());
        let mut child = start(&script, &ready);
        let started = Instant::now();
        terminate_tree(&mut child, Duration::from_millis(50));
        assert!(child.try_wait().unwrap().is_some(), "the child is reaped");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

#[cfg(all(test, windows))]
mod job_tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    use std::time::Instant;

    /// By its path: `cargo test` adds a folder per native library to PATH, and cmd reads none longer than 8191.
    const PING: &str = r"%SystemRoot%\System32\ping.exe -n 60 127.0.0.1 >NUL";

    /// `cmd` that keeps a `ping` grandchild for a minute, like a launcher that started an
    /// application: the job must reach both.
    fn launch_tree() -> (std::process::Child, Job, ProcessTree) {
        let mut cmd = Command::new("cmd");
        cmd.args(["/D", "/S", "/C", PING]).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
        let child = cmd.spawn().unwrap();
        let job = Job::for_child(&child).expect("the job takes the launch");
        let tree = ProcessTree::capture(child.id());
        assert!(tree.is_running(), "cmd started a grandchild the job inherits");
        (child, job, tree)
    }

    /// Termination is asynchronous: the job reports its processes gone while their
    /// handles still wait, so wait on the handles (the reused-pid-proof oracle).
    fn assert_gone(tree: &ProcessTree) {
        let until = Instant::now() + Duration::from_secs(10);
        while tree.is_running() {
            assert!(Instant::now() < until, "the tree survived the job");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn job_terminates_the_tree_the_root_started() {
        let (mut child, job, tree) = launch_tree();
        assert!(job.is_running());
        assert!(job.terminate(), "TerminateJobObject succeeds");
        // The captured tree's handles survive the root's death, so the wait below is the
        // grandchild's, not a reused pid's.
        assert_gone(&tree);
        assert!(!job.is_running());
        let _ = child.wait();
    }

    #[test]
    fn a_later_spawned_root_joins_the_job() {
        let (mut first, job, _) = launch_tree();
        let mut cmd = Command::new("cmd");
        cmd.args(["/D", "/S", "/C", PING]).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
        let mut second = cmd.spawn().unwrap();
        let second_tree = ProcessTree::capture(second.id());
        assert!(job.assign_pid(second.id()), "the follow-up run joins the job");
        assert!(job.terminate());
        assert_gone(&second_tree);
        let _ = first.wait();
        let _ = second.wait();
    }

    #[test]
    fn a_dead_pid_makes_no_job() {
        // An id of a process this test cannot open (or that does not exist) gives no job,
        // which is the callers' cue for the `taskkill /T /F` fallback.
        assert!(Job::for_pid(u32::MAX).is_none());
    }
}
