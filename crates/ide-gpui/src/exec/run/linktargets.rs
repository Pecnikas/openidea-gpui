//! Following links of the console to files, tests and compared values.

use super::*;

pub(crate) fn show(
    workspace: WeakEntity<Workspace>,
    window: Option<AnyWindowHandle>,
    path: PathBuf,
    pos: Option<Pos>,
    focus: bool,
    cx: &mut App,
) {
    cx.defer(move |cx| {
        let (Some(window), Some(entity)) = (window, workspace.upgrade()) else { return };
        window
            .update(cx, |_, window, cx| {
                entity.update(cx, |w, cx| match focus {
                    true => w.open_file(path, pos, window, cx),
                    false => w.editors().clone().update(cx, |e, cx| e.peek_at(path, pos, window, cx)),
                })
            })
            .ok();
    });
}

/// Opens the values of a failed assertion in the diff viewer.
pub(super) fn show_values(
    workspace: &WeakEntity<Workspace>,
    window: Option<AnyWindowHandle>,
    test: &str,
    values: crate::testing::testcompare::Comparison,
    cx: &mut App,
) {
    let (workspace, path) = (workspace.clone(), PathBuf::from(format!("{test}.txt")));
    cx.defer(move |cx| {
        let (Some(window), Some(workspace)) = (window, workspace.upgrade()) else { return };
        let shown = window.update(cx, |_, window, cx| {
            workspace.update(cx, |w, cx| w.compare_test_values(path, values, window, cx));
        });
        shown.ok();
    });
}

/// Opens what the user clicked in the output: a URL in the browser, a file at its line. A frame of a JVM stack or a
/// path that is not under the run directory is looked up in the project index.
pub(crate) fn open_link(
    link: Link,
    workspace: &WeakEntity<Workspace>,
    window: Option<AnyWindowHandle>,
    backend: &Backend,
    cwd: Option<PathBuf>,
    cx: &mut App,
) {
    open_link_with(link, true, workspace, window, backend, cwd, cx)
}

/// [`open_link`]; without `focus` the keyboard focus stays where it is.
/// How long a clicked link waits for a scan of the project to find its file; later than that it would surprise.
const LINK_WAIT: Duration = Duration::from_secs(10);

/// Opens the source of a JVM test: the file of its class in the project, at the test's declaration.
pub(crate) fn open_jvm_test(
    class: &str,
    test: Option<String>,
    focus: bool,
    workspace: &WeakEntity<Workspace>,
    window: Option<AnyWindowHandle>,
    backend: &Backend,
    cx: &mut App,
) {
    let class = class.to_owned();
    let found = backend.call(cx, move |host, w| async move {
        let outer = class.split('$').next().unwrap_or(&class).replace('.', "/");
        for ext in ["java", "kt", "groovy", "scala"] {
            let wanted = format!("{outer}.{ext}");
            let name = wanted.rsplit('/').next().unwrap_or_default().to_owned();
            let paths = ops::nav::find_files_named(&host, &w, name).await?;
            // The package's own file only: another package may have a class of the same name.
            let path = links::best_match(paths.into_iter().map(|p| p.0).collect(), &wanted)
                .filter(|p| p.to_string_lossy().replace('\\', "/").ends_with(&wanted));
            if let Some(path) = path {
                let text = ops::fs::fs_read_text(&host, &w, path.clone()).await.unwrap_or_default();
                return Ok(Some((path, testtree::jvm_test_line(&text, &class, test.as_deref()))));
            }
        }
        Ok(None)
    });
    let workspace = workspace.clone();
    cx.spawn(async move |cx| {
        if let Ok(Some((path, line))) = found.await {
            cx.update(|cx| show(workspace, window, path, line.map(|l| Pos::new(l - 1, 0)), focus, cx));
        }
    })
    .detach();
}

pub(super) fn open_link_with(
    link: Link,
    focus: bool,
    workspace: &WeakEntity<Workspace>,
    window: Option<AnyWindowHandle>,
    backend: &Backend,
    cwd: Option<PathBuf>,
    cx: &mut App,
) {
    let target = match link {
        Link::Url { url, .. } => return crate::plugins::links::open(&url, Some(workspace), cx),
        Link::File { target, .. } => target,
        Link::Class { name, logged, .. } => {
            return crate::exec::loggerlinks::open((name, logged), focus, workspace, window, backend, cx);
        }
        Link::Plugin { run, .. } => {
            workspace.update(cx, |w, cx| w.run_plugin(run, cx)).ok();
            return;
        }
    };
    let root = workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
    let base = match (cwd, root) {
        (Some(cwd), Some(root)) => Some(ide_core::host_path::join(&root, cwd)),
        (cwd, root) => cwd.or(root),
    };
    let pos = target.line.map(|l| Pos::new(l.saturating_sub(1), target.col.unwrap_or(1).saturating_sub(1)));
    let direct = links::join_path(&base.unwrap_or_default(), &target.path);
    if !target.by_name && backend.exists(&direct) {
        return show(workspace.clone(), window, direct, pos, focus, cx);
    }
    let Some(name) = Path::new(&target.path).file_name().map(|n| n.to_string_lossy().into_owned()) else { return };
    let found = backend.call(cx, move |host, w| async move {
        let asked = Instant::now();
        loop {
            // A scan of the project may not have reached the file yet.
            let scanning = ops::nav::index_status(&host, &w)?.indexing && asked.elapsed() < LINK_WAIT;
            let paths = ops::nav::find_files_named(&host, &w, name.clone()).await?;
            let path = links::best_match(paths.into_iter().map(|p| p.0).collect(), &target.path);
            if path.is_some() || !scanning {
                return Ok(path);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    let workspace = workspace.clone();
    cx.spawn(async move |cx| {
        if let Ok(Some(path)) = found.await {
            cx.update(|cx| show(workspace, window, path, pos, focus, cx));
        }
    })
    .detach();
}
