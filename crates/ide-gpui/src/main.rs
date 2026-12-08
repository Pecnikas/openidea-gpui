use futures::StreamExt as _;
use ide_gpui::backend::{Backend, Dirs, IDENTITY};
use ide_gpui::instance::{self, Claim};
use ide_gpui::workspace::Workspace;
use std::path::PathBuf;

fn main() {
    // Started by `ssh` or `git` as their askpass program: hand the prompt to the running app and print its answer.
    if let Some(code) = ide_ssh::askpass::run_helper() {
        std::process::exit(code);
    }
    let raw: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    if let Some(project) = ide_mcp::stdio_request(&raw) {
        let data = Dirs::from_env().data;
        std::process::exit(ide_mcp::stdio::run(&ide_mcp::discovery_path(&data), project));
    }
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).init();
    // A Finder launch has no shell PATH. Both calls change the environment, so they run before any thread starts.
    ide_gpui::signals::restore_defaults();
    ide_gpui::daemons::mark_process();
    let dirs = Dirs::from_env();
    let args: Vec<PathBuf> =
        std::env::args_os().skip(1).map(PathBuf::from).map(|p| std::path::absolute(&p).unwrap_or(p)).collect();
    let instance = match instance::claim(&dirs.data, &args) {
        Claim::Forwarded => return,
        Claim::Primary(primary) => {
            let (tx, rx) = futures::channel::mpsc::unbounded();
            primary.serve(move |args| tx.unbounded_send(args).unwrap_or_default());
            Some(rx)
        }
        Claim::Alone => None,
    };
    ide_tools::drop_moved_venvs(&dirs.data.join("tools"));
    let refresh_shell_path = ide_host::shell_env::inherit_login_shell_path(IDENTITY);
    ide_tools::extend_process_path(&dirs.data);
    if let Some(refresh) = refresh_shell_path {
        refresh();
    }
    gpui_kit::application().with_assets(ide_gpui::icons::Assets).run(move |cx| {
        gpui_kit::init(cx);
        if let Err(e) = Backend::init(cx, dirs) {
            eprintln!("cannot start the backend: {e}");
            cx.quit();
            return;
        }
        ide_gpui::theme::init(cx);
        ide_gpui::look::show_splash(cx);
        ide_gpui::keymap::bind(cx);
        let core = Backend::core(cx);
        let ended = ide_gpui::signals::on_terminate(move || {
            futures::executor::block_on(core.shutdown(ide_gpui::backend::SHUTDOWN_LIMIT));
            std::process::exit(143);
        });
        if let Err(e) = ended {
            tracing::warn!("cannot handle SIGTERM: {e}");
        }
        cx.set_menus(ide_gpui::menus::menus());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                Workspace::shutdown_and_quit(cx);
            }
        })
        .detach();
        ide_gpui::commands::open_arguments(args, cx);
        ide_gpui::mcp::startup(&Backend::core(cx).host());
        if ide_gpui::whatsnew::check_after_update(&Backend::core(cx).host()) {
            Workspace::show_whats_new_in_first(cx);
        }
        if let Some(mut rx) = instance {
            cx.spawn(async move |cx: &mut gpui_kit::AsyncApp| {
                while let Some(args) = rx.next().await {
                    cx.update(|cx| ide_gpui::commands::open_forwarded(args, cx));
                }
            })
            .detach();
        }
        if let Some(file) = std::env::var_os(ide_gpui::commands::ENV_COMMANDS).map(PathBuf::from) {
            ide_gpui::commands::watch(file, cx);
        }
        cx.activate(true);
    });
}
