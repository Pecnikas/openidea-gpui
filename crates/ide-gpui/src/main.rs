// A release build on Windows is a GUI program: no console window opens with it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(unix)]
use futures::StreamExt as _;
#[cfg(unix)]
use ide_gpui::app::instance::{self, Claim};
use ide_gpui::app::log;
#[cfg(unix)]
use ide_gpui::backend::Core;
use ide_gpui::backend::{Backend, Dirs, IDENTITY};
use ide_gpui::shell::workspace::Workspace;
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::{Arc, OnceLock};

fn main() {
    // Started by the app itself to send Ctrl+C to the console of a run it stops.
    #[cfg(windows)]
    if let Some(code) = ide_run::run_interrupt_helper() {
        std::process::exit(code);
    }
    #[cfg(windows)]
    let attached = console::attach();
    // Started by `ssh` or `git` as their askpass program: hand the prompt to the running app and print its answer.
    if let Some(code) = ide_ssh::askpass::run_helper() {
        std::process::exit(code);
    }
    let raw: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    if let [_, flag, dir, abis, density, locale] = raw.as_slice()
        && flag == "--openidea-android-apks"
    {
        match ide_gpui::lang::mobile::android::apk::select(std::path::Path::new(dir), abis, density, locale) {
            Ok(names) => println!("{}", names.join("\n")),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if let [_, flag] = raw.as_slice()
        && matches!(flag.as_str(), "--version" | "-V")
    {
        println!("{}", ide_gpui::shell::entry::commands::version());
        return;
    }
    if let [_, flag] = raw.as_slice()
        && matches!(flag.as_str(), "--help" | "-h")
    {
        println!("{}", ide_gpui::shell::entry::commands::USAGE);
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        ide_gpui::lang::mobile::android::apk::register(exe);
    }
    if let Some(project) = ide_mcp::stdio_request(&raw) {
        let data = Dirs::from_env().data;
        std::process::exit(ide_mcp::stdio::run(&ide_mcp::discovery_path(&data), project));
    }
    log::init();
    let _flush = log::FlushAtEnd;
    ide_gpui::app::startup::begin();
    // A Finder launch has no shell PATH. Both calls change the environment, so they run before any thread starts.
    #[cfg(unix)]
    ide_core::process::restore_interrupts();
    ide_core::process::raise_open_file_limit();
    ide_gpui::lang::jvm::build::daemons::mark_process();
    let dirs = Dirs::from_env();
    log::open(&dirs.data);
    let args = match ide_gpui::shell::entry::commands::arguments(std::env::args_os().skip(1).map(PathBuf::from)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}\n\n{}", ide_gpui::shell::entry::commands::USAGE);
            std::process::exit(2);
        }
    };
    if args.first().is_some_and(|p| p == std::path::Path::new("--diff")) {
        if !matches!(args.len(), 3 | 4) {
            eprintln!("Usage: openidea-gpui diff LEFT [ORIGINAL] RIGHT");
            std::process::exit(2);
        }
        if let Some(path) = args[1..].iter().find(|p| !p.is_file()) {
            eprintln!("Cannot compare {}: not a regular file", path.display());
            std::process::exit(2);
        }
    }
    #[cfg(unix)]
    let primary = match instance::claim(&dirs.data, &args) {
        Claim::Forwarded => return,
        Claim::Primary(primary) => Some(primary),
        Claim::Alone => None,
    };
    ide_tools::drop_moved_venvs(&dirs.data.join("tools"));
    let refresh_shell_path = ide_host::shell_env::inherit_login_shell_path(IDENTITY);
    ide_tools::extend_process_path(&dirs.data);
    ide_core::locale::repair_process_env();
    if let Some(refresh) = refresh_shell_path {
        refresh();
    }
    // Only now may another thread start: the changes of the environment above assume there is none.
    log::start_writer();
    #[cfg(unix)]
    let core = Arc::new(OnceLock::<Arc<Core>>::new());
    #[cfg(unix)]
    let instance = primary.map(|primary| {
        let (tx, rx) = futures::channel::mpsc::unbounded();
        let core = core.clone();
        // While the app quits, a launch opens its own window: the folders it hands over would have none.
        primary.serve(move |args| core.get().is_none_or(|c| !c.quitting()) && tx.unbounded_send(args).is_ok());
        rx
    });
    #[cfg(windows)]
    attached.detach();
    gpui_kit::application().with_assets(ide_gpui::ui::icons::Assets).run(move |cx| {
        // Before the first window: the taskbar groups all windows, and a pinned button, by this id.
        #[cfg(windows)]
        cx.set_app_identity(IDENTITY, "OpenIDEA GPUI");
        gpui_kit::init(cx);
        if let Err(e) = Backend::init(cx, dirs) {
            eprintln!("cannot start the backend: {e}");
            cx.quit();
            return;
        }
        ide_gpui::app::startup::mark("backend");
        ide_gpui::shell::workspace::watch_kept_files(cx);
        #[cfg(unix)]
        core.set(Backend::core(cx)).ok();
        ide_gpui::ui::theme::init(cx);
        ide_gpui::shell::look::show_splash(cx);
        ide_gpui::shell::keymap::bind(cx);
        #[cfg(unix)]
        let ended = {
            let core = Backend::core(cx);
            ide_gpui::app::signals::on_terminate(move || {
                ide_gpui::lang::mobile::logcat::stop_streams(std::time::Duration::from_secs(1));
                futures::executor::block_on(core.shutdown(ide_gpui::backend::SHUTDOWN_LIMIT));
                std::process::exit(143);
            })
        };
        #[cfg(unix)]
        if let Err(e) = ended {
            tracing::warn!("cannot handle SIGTERM: {e}");
        }
        cx.set_menus(ide_gpui::shell::menus::menus());
        ide_gpui::shell::wintabs::init(cx);
        ide_gpui::shell::wintabs::update_dock(&Backend::recent_projects(cx), cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                Workspace::shutdown_and_quit(cx);
            }
        })
        .detach();
        ide_gpui::shell::entry::commands::open_arguments(args, cx);
        ide_gpui::app::startup::mark("window");
        ide_gpui::ai::mcp::startup(&Backend::core(cx).host());
        ide_gpui::shell::entry::filelinks::startup(cx);
        if ide_gpui::shell::whatsnew::check_after_update(&Backend::core(cx).host()) {
            Workspace::show_whats_new_in_first(cx);
        }
        #[cfg(unix)]
        if let Some(mut rx) = instance {
            cx.spawn(async move |cx: &mut gpui_kit::AsyncApp| {
                while let Some(args) = rx.next().await {
                    cx.update(|cx| ide_gpui::shell::entry::commands::open_forwarded(args, cx));
                }
            })
            .detach();
        }
        if let Some(file) = std::env::var_os(ide_gpui::shell::entry::commands::ENV_COMMANDS).map(PathBuf::from) {
            ide_gpui::shell::entry::commands::watch(file, cx);
        }
        cx.activate(true);
    });
}

/// A GUI program started from a console has none: it writes its command-line output (a usage error, a helper's
/// answer) to that console once attached to it, and lets it go before the window opens, so that a Ctrl+C typed there
/// later does not end the IDE. Output redirected to a file or a pipe needs neither.
#[cfg(windows)]
mod console {
    use std::ffi::c_void;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_HANDLES: [u32; 3] = [-10i32 as u32, -11i32 as u32, -12i32 as u32];

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
        fn FreeConsole() -> i32;
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn SetStdHandle(which: u32, handle: *mut c_void) -> i32;
    }

    /// The standard handles that had none before the console came.
    pub struct Attached(Vec<u32>);

    pub fn attach() -> Attached {
        // SAFETY: plain Win32 calls on the process's own standard handles.
        unsafe {
            let unset: Vec<u32> = STD_HANDLES.into_iter().filter(|&h| GetStdHandle(h).is_null()).collect();
            if !unset.contains(&STD_HANDLES[1]) || AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return Attached(Vec::new());
            }
            Attached(unset)
        }
    }

    impl Attached {
        pub fn detach(self) {
            if self.0.is_empty() {
                return;
            }
            // SAFETY: as in `attach`; the handles the console filled in are cleared again.
            unsafe {
                FreeConsole();
                for h in self.0 {
                    SetStdHandle(h, std::ptr::null_mut());
                }
            }
        }
    }
}
