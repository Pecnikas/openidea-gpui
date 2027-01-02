//! Reopen a trusted local folder using the Dev Containers CLI. Project lifecycle commands are
//! local code execution, so both the desktop project and this remote location require consent.

use super::client;
use super::ssh;
use super::transport::{Connected, Port, Transport, Tunnel};
use ide_core::{IdeError, IdeResult};
use ide_host::devcontainer_built::{DevContainerConfigChange, config_change, remember_built, remove_container};
use ide_host::{Host, ops::devcontainer as checks};
use ide_jsonrpc::Peer;
use ide_remote::container_tunnel::{self, Exec};
use ide_remote::devcontainer::{self, Up};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;
use tokio::process::Command;

/// How long building and starting a dev container may take.
const UP_LIMIT: Duration = Duration::from_secs(1200);

pub struct Container {
    docker: PathBuf,
    /// Where this machine keeps the limits set for its dev containers.
    local_data: PathBuf,
    folder: PathBuf,
    exec: Arc<Exec>,
    _attached: ide_host::devcontainer::AttachedContainer,
}

impl Container {
    pub async fn listeners(&self) -> IdeResult<BTreeSet<u16>> {
        let output = docker(&self.docker)
            .args(["exec", self.exec.container(), "sh", "-c", ssh::PORTS])
            .kill_on_drop(true)
            .output()
            .await?;
        if !output.status.success() {
            return Err(IdeError::unavailable("Cannot list container ports."));
        }
        Ok(ssh::parse_ports(&String::from_utf8_lossy(&output.stdout)))
    }

    pub async fn forward(&self, port: &Port) -> IdeResult<Tunnel> {
        container_tunnel::Tunnel::listen(self.exec.clone(), port.1, &port.0, port.1).await.map(Tunnel::Container)
    }

    pub fn oom(&self) -> Option<String> {
        let endpoint = ide_docker::DockerEndpoint::Default;
        checks::inspect_container_oom(&self.local_data, &endpoint, &self.folder, "", self.exec.container())
            .map(|report| report.message)
    }
}

/// The files of `folder`'s dev container that changed since it was built: opening the folder starts the old one as it is.
/// `None` also when Docker can't tell: connecting reports what is wrong with it.
pub fn changed(host: &Host, folder: &Path) -> Option<DevContainerConfigChange> {
    config_change(&host.local_data_dir, &ide_docker::DockerEndpoint::Default, folder, "").ok().flatten()
}

/// Removes `container` of `folder`, so that connecting builds a new one. Refused while a window is open in it.
pub fn remove(host: &Host, folder: &Path, container: &str) -> IdeResult<()> {
    if !host.trust.trusted(folder)? {
        return Err(IdeError::unavailable(format!("Trust {} before rebuilding its container.", folder.display())));
    }
    if host.dev_containers_attached.contains(container) {
        return Err(IdeError::unavailable("The dev container is open in a window. Close that window to rebuild it."));
    }
    remove_container(&host.local_data_dir, &ide_docker::DockerEndpoint::Default, folder, "", container)
}

fn server_args(up: &Up, bin: &str) -> Vec<String> {
    let mut args = ["exec", "-i", "-u", &up.user, "-w", &up.folder].map(String::from).to_vec();
    for setting in [
        format!("{}={}", ide_host::trust::TRUSTED_ROOT_ENV, up.folder),
        format!("{}=1", ide_host::environment::LIFECYCLE_DONE_ENV),
    ] {
        args.extend(["-e".into(), setting]);
    }
    args.extend([up.container.clone(), bin.into(), "--attach".into(), up.folder.clone()]);
    args
}

/// `docker`, readied like every child (on Windows: no console window).
fn docker(docker: &Path) -> Command {
    let mut cmd = Command::new(docker);
    ide_core::process::prepare(cmd.as_std_mut());
    cmd
}

fn command(docker: &Path, up: &Up) -> Command {
    let mut cmd = self::docker(docker);
    cmd.args(["exec", "-i", "-u", &up.user, &up.container, "sh", "-c"]).kill_on_drop(true);
    cmd
}

async fn ensure_server(
    docker: &Path,
    up: &Up,
    data: &Path,
    source: &ide_tools::server::ReleaseSource,
) -> IdeResult<String> {
    let output = command(docker, up).arg("uname -sm; command -v openidea-server || true").output().await?;
    let probe = String::from_utf8_lossy(&output.stdout);
    let mut lines = probe.lines();
    let uname = lines.next().unwrap_or_default();
    let installed = lines.find(|s| client::absolute(s)).map(String::from);
    let version = async |bin: String| {
        let output = command(docker, up).args(["\"$1\" --version", "sh", &bin]).output().await?;
        Ok(if output.status.success() { String::from_utf8_lossy(&output.stdout).into_owned() } else { String::new() })
    };
    // The build this app brings may not start in the image (musl, an older glibc), and it is always at hand here
    // because it is fetched before the container is built: the image's own server of this protocol comes first.
    if std::env::var_os(ssh::SERVER_BINARY_VARIABLE).is_none()
        && let Some(bin) = &installed
        && ssh::speaks_protocol(&version(bin.clone()).await?)
    {
        return Ok(bin.clone());
    }
    let path = match ssh::choose_server(data, uname, installed, version, source).await? {
        ssh::Choice::Installed(bin) => return Ok(bin),
        ssh::Choice::Upload(path) => path,
    };
    let bytes = tokio::fs::read(path).await?;
    let build = blake3::hash(&bytes).to_hex();
    let mut child = command(docker, up)
        .args([ssh::INSTALL, "sh", build.as_str()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stream = child.stdin.take().ok_or_else(|| IdeError::internal("Missing container input"))?;
    stream.write_all(&bytes).await?;
    drop(stream);
    let out = child.wait_with_output().await?;
    let bin = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.status.success() || !client::absolute(&bin) {
        return Err(IdeError::unavailable("Failed installing openidea-server in the container."));
    }
    Ok(bin)
}

/// The containers' platform as `uname -sm` names it: the local Docker daemon's.
fn daemon_platform(docker: &Path) -> Option<String> {
    let output =
        std::process::Command::new(docker).args(["info", "--format", "{{.OSType}} {{.Architecture}}"]).output().ok()?;
    match String::from_utf8_lossy(&output.stdout).split_whitespace().collect::<Vec<_>>()[..] {
        ["linux", arch] if output.status.success() => Some(format!("Linux {arch}")),
        _ => None,
    }
}

/// A build can take many minutes: the server it needs is found, or downloaded, first.
fn server_before_build(
    docker: &Path,
    data: &Path,
    source: &ide_tools::server::ReleaseSource,
    cancel: &ide_core::CancellationToken,
) -> IdeResult<()> {
    if let Some(server) = daemon_platform(docker).and_then(|platform| ssh::server_binary(data, &platform)) {
        server.fetch(data, source, cancel)?;
    }
    Ok(())
}

pub async fn connect(
    host: &Host,
    folder: PathBuf,
    location: String,
    data: PathBuf,
    remote: &Arc<Host>,
    window: &str,
) -> IdeResult<Connected> {
    client::check_trust(&host.trust, &location)?;
    let local = folder.clone();
    let trust = host.trust.clone();
    let tools = host.local_data_dir.clone();
    let server_data = data.clone();
    let cancel = ide_core::CancellationToken::new();
    let _stop = cancel.clone().drop_guard();
    let (docker, up, config) = tokio::task::spawn_blocking(move || -> IdeResult<_> {
        if !trust.trusted(&local)? {
            return Err(IdeError::invalid("Trust this local project before building its development container."));
        }
        let config = ide_workspace::devcontainer::load(&local)
            .map_err(IdeError::invalid)?
            .ok_or_else(|| IdeError::not_found("No devcontainer.json in this project."))?;
        let docker = ide_docker::docker_executable().ok_or_else(|| {
            IdeError::unavailable("Docker or Podman not found. Install one and make sure its command is on PATH.")
        })?;
        let endpoint = ide_docker::DockerEndpoint::Default;
        if !ide_docker::endpoint_is_local(&endpoint)? {
            return Err(IdeError::invalid("The Docker daemon must be local to mount the project folder."));
        }
        let limits = checks::check_requirements(&local, "", &endpoint)?;
        if !limits.met {
            return Err(IdeError::unavailable(
                limits.shortfalls.into_iter().map(|s| s.message).collect::<Vec<_>>().join(" "),
            ));
        }
        server_before_build(&docker, &server_data, &Default::default(), &cancel)?;
        let cli = ide_host::devcontainer::cli(&tools)?;
        let target = devcontainer::Target::new(local, None);
        let up = remember_built(&tools, &endpoint, target.folder(), "", || {
            devcontainer::up(&cli, &docker, &target, &[], UP_LIMIT, &mut |_| {}, &cancel)
        })?;
        if let Err(e) = checks::apply_saved_override(&tools, &endpoint, target.folder(), "", &up.container) {
            ide_core::warn_with_output!(e.message, "cannot apply the saved limits of the dev container");
        }
        Ok((docker, up, config))
    })
    .await
    .map_err(|e| IdeError::internal(e.to_string()))??;
    let attached = host.dev_containers_attached.hold(&up.container);
    let bin = ensure_server(&docker, &up, &data, &Default::default()).await?;
    let args = server_args(&up, &bin);
    client::open(remote, window, &up.folder, |handler| {
        Peer::spawn(&docker.to_string_lossy(), &args, &std::env::temp_dir(), &[], handler, Box::new(|_| {}))
            .map_err(|e| IdeError::unavailable(format!("Cannot start the container server: {e}")))
    })
    .await?;
    let root = up.folder.clone();
    let exec = Arc::new(Exec::new(docker.clone(), up, bin));
    let session = Transport::Container(Arc::new(Container {
        docker,
        local_data: host.local_data_dir.clone(),
        folder,
        exec,
        _attached: attached,
    }));
    let mut tunnels = BTreeMap::new();
    for port in config
        .forward_ports
        .into_iter()
        .map(Port::local)
        .chain(config.forward_host_ports.into_iter().map(|(host, port)| Port(host, port)))
    {
        match session.forward(&port).await {
            Ok(tunnel) => {
                tunnels.insert(port, tunnel);
            }
            Err(e) => tracing::warn!("Container port forwarding failed: {}", e.message),
        }
    }
    Ok(Connected { root, transport: session, tunnels })
}

// For the tests that run a server host in this process: Unix only.
#[cfg(all(test, unix))]
impl Container {
    /// A container session that runs nothing: for views that only need one to exist.
    pub fn for_test(host: &Host) -> Self {
        let up = Up { container: "test".into(), user: "dev".into(), folder: "/work".into() };
        Self {
            docker: "docker".into(),
            local_data: host.local_data_dir.clone(),
            folder: PathBuf::new(),
            exec: Arc::new(Exec::new("docker".into(), up, "/bin/true".into())),
            _attached: host.dev_containers_attached.hold("test"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_container_without_a_server_to_install_fails_before_its_build() {
        if std::env::var_os("OPENIDEA_SERVER_BINARY").is_some() {
            ide_core::needs::skipped("no-server-binary", "OPENIDEA_SERVER_BINARY names the server");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        // An architecture this machine has no local server build for.
        let arch = if std::env::consts::ARCH == "aarch64" { "x86_64" } else { "aarch64" };
        let docker = tmp.path().join("docker");
        ide_core::script::write_executable_script(&docker, format!("#!/bin/sh\necho 'linux {arch}'\n"));
        assert_eq!(daemon_platform(&docker).as_deref(), Some(format!("Linux {arch}").as_str()));

        let unpublished = ide_tools::server::ReleaseSource {
            base: format!("file://{}", tmp.path().join("releases").display()),
            ..Default::default()
        };
        let cancel = ide_core::CancellationToken::new();
        let e = server_before_build(&docker, &tmp.path().join("data"), &unpublished, &cancel).unwrap_err();
        assert!(e.message.contains(&format!("for linux-{arch}")), "{e}");
        assert!(e.message.contains("OPENIDEA_SERVER_BINARY"), "{e}");

        let cached = ide_tools::server::cached_path(&tmp.path().join("data"), env!("CARGO_PKG_VERSION"), "linux", arch);
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        std::fs::write(&cached, b"server").unwrap();
        server_before_build(&docker, &tmp.path().join("data"), &unpublished, &cancel).unwrap();

        std::fs::write(&docker, "#!/bin/sh\nexit 1\n").unwrap();
        assert_eq!(daemon_platform(&docker), None, "the build itself reports a daemon that does not answer");
        server_before_build(&docker, tmp.path(), &unpublished, &cancel).unwrap();
    }

    /// An installed server of another protocol is passed over: what this app has for the container is uploaded.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_older_server_in_the_container_is_passed_over() {
        if std::env::var_os("OPENIDEA_SERVER_BINARY").is_some() {
            ide_core::needs::skipped("no-server-binary", "OPENIDEA_SERVER_BINARY names the server");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let (bin, home, data) = (tmp.path().join("bin"), tmp.path().join("home"), tmp.path().join("data"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        // An architecture this machine has no local server build for.
        let (uname, arch) = match std::env::consts::ARCH {
            "aarch64" => ("Linux x86_64", "x86_64"),
            _ => ("Linux aarch64", "aarch64"),
        };
        let write = |path: &Path, text: String| ide_core::script::write_executable_script(path, text);
        write(&bin.join("uname"), format!("#!/bin/sh\necho '{uname}'\n"));
        let installed = bin.join("openidea-server");
        let says = |protocol: u32| format!("#!/bin/sh\necho 'openidea-server 0.4.0 (protocol {protocol})'\n");
        write(&installed, says(6));
        // `docker exec -i -u dev c sh -c …` runs here, with the container's own home and programs.
        let docker = tmp.path().join("docker");
        let (path, home_of) = (bin.display(), home.display());
        write(&docker, format!("#!/bin/sh\nshift 5\nexport HOME='{home_of}' PATH='{path}':\"$PATH\"\nexec \"$@\"\n"));
        let up = Up { container: "c".into(), user: "dev".into(), folder: "/work".into() };
        let unpublished = ide_tools::server::ReleaseSource {
            base: format!("file://{}", tmp.path().join("releases").display()),
            ..Default::default()
        };
        let none = ensure_server(&docker, &up, &data, &unpublished).await.unwrap_err();
        assert!(none.message.contains(&format!("for linux-{arch}")), "the old one is not taken instead: {none}");
        write(&installed, says(ide_host::rpc::PROTOCOL_VERSION));
        let taken = ensure_server(&docker, &up, &data, &unpublished).await.unwrap();
        assert_eq!(Path::new(&taken), installed, "one of this protocol saves the download");

        write(&installed, says(6));
        let cached = ide_tools::server::cached_path(&data, env!("CARGO_PKG_VERSION"), "linux", arch);
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        std::fs::write(&cached, b"server").unwrap();
        let uploaded = ensure_server(&docker, &up, &data, &unpublished).await.unwrap();
        assert!(Path::new(&uploaded).starts_with(&home), "{uploaded}");
        assert_eq!(std::fs::read(&uploaded).unwrap(), b"server");

        // What `server_before_build` leaves in the cache before every build does not hide the image's own server.
        write(&installed, says(ide_host::rpc::PROTOCOL_VERSION));
        let own = ensure_server(&docker, &up, &data, &unpublished).await.unwrap();
        assert_eq!(Path::new(&own), installed, "the image's server of this protocol is used, not the cached build");
    }

    /// `docker` is readied like every child (on Windows: no console window): it gets the environment overlay.
    #[cfg(unix)]
    #[tokio::test]
    async fn docker_runs_prepared() {
        ide_core::process::set_env_overlay(vec![("OPENIDEA_TEST_PREPARED".into(), Some("yes".into()))]);
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("docker");
        ide_core::script::write_executable_script(&bin, "#!/bin/sh\necho \"prepared=$OPENIDEA_TEST_PREPARED\"\n");
        let up = Up { container: "c".into(), user: "dev".into(), folder: "/work".into() };
        for mut cmd in [docker(&bin), command(&bin, &up)] {
            let out = cmd.output().await.unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "prepared=yes");
        }
    }

    #[test]
    fn container_attach_uses_workspace_as_one_argument_and_skips_completed_lifecycle() {
        let up = Up { container: "a".repeat(64), user: "dev".into(), folder: "/work/demo project".into() };
        let args = server_args(&up, "/opt/openidea-server");
        assert_eq!(&args[args.len() - 3..], ["/opt/openidea-server", "--attach", "/work/demo project"]);
        assert!(args.contains(&format!("{}=1", ide_host::environment::LIFECYCLE_DONE_ENV)));
        assert!(args.contains(&format!("{}={}", ide_host::trust::TRUSTED_ROOT_ENV, up.folder)));
    }
}
