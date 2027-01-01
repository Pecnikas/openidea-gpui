# The project's own GitHub Actions runner

One persistent runner in a Docker container takes one job of `.github/workflows/ci.yml`, **Linux (build, ide-host and ide-lsp tests)**: the longest one on GitHub's runners, and mostly building, for which this runner keeps its build folder. All the other jobs run at the same time on GitHub's runners. This one takes a single job at a time, so sending it more would make a run longer.

Every other workflow stays on GitHub's runners: `release.yml` (see below), `e2e.yml` (its languages use the binaries of its build job, and this runner hands out no artifacts), and the ones with a token that can write (`pr-check.yml`, `cancel-on-close.yml`).

## Switch

The job asks for a runner with the labels `self-hosted`, `Linux`, `X64` and `home` while the repository variable `SELFHOSTED_RUNNERS` is `true` (**Settings → Secrets and variables → Actions → Variables**). Without the variable it runs on `ubuntu-24.04` too. The job **Choose the runner** decides.

To try one way or the other without touching the variable, run **CI** by hand and choose `runner`: `auto` (as the variable says), `self-hosted` or `github`.

> **Availability:** `runs-on` cannot fall back to GitHub's runners, and a job for a runner that is offline would wait for 24 hours. When every other job is done, after about an hour, and this one is still in the queue, **Give up on an absent runner** cancels the run, which so never counts as passed. Run it again on GitHub's runners: `gh workflow run ci.yml --ref <branch> -f runner=github`. Delete the variable before taking the machine down for longer.

## Security

The repository is public and the runner keeps its files between jobs:

- **Forks never run here.** The job goes to this runner only for `push`, `workflow_dispatch`, `schedule`, and pull requests whose branch is in this repository. That condition is in the workflow file, and **a pull request from a fork brings its own copy of that file**, so two more things have to hold:
  - **Settings → Actions → General → Approval for running fork pull request workflows from contributors** is set to **Require approval for all external contributors**, and nobody approves a run of a fork that changes `.github/` without reading it.
  - The runner starts `job-started.sh` before every job (`ACTIONS_RUNNER_HOOK_JOB_STARTED`), which refuses every other event. `docker-compose.yml` sets that up; a container started another way needs it too.
- **Read-only token, no secrets:** jobs for this runner have `permissions: contents: read`, check out with `persist-credentials: false` and get no `secrets.*`.
- **Never feed releases:** nothing built here is uploaded for release or nightly workflows. `release.yml` needs Ubuntu 22.04 for older systems anyway.
- **The container is the boundary:** never mount `/var/run/docker.sock` or folders of the host into it (the one read-only hook file aside), and never run it `--privileged`. Workflow steps can become root inside the container.
- **Tests run as an ordinary user** (`openidea-ci`, without sudo), not as the runner's.
- **Shared build state:** branches and pull requests of this repository share one build folder, so only people trusted with `main`'s build should push branches here.
- **Public logs:** GitHub prints the runner's name and the container's host name in every job. Give neither a personal name.
- Keep the Docker host on a network segment away from sensitive devices.

## What a job does

`.github/actions/setup-rust` runs `.github/scripts/selfhosted/setup.sh` here instead of its own steps. Its first run installs what GitHub's `ubuntu-24.04` image has and the container does not: GPUI's libraries, Xvfb, clang, lldb-dap, CMake, SQLite, Subversion, Ruby, PHP, JDK 8 to 25, and, with pinned checksums, Node, Go, Maven, Gradle, Swift and Rust (from `mise.toml`). Later runs only check that they are there. Steps written for GitHub's disposable machines (**Free disk space**, `sysctl`, the caches) do not run here.

Everything a job keeps is in `/var/lib/openidea-ci`, or in `$OPENIDEA_CI_ROOT`:

| Path      | Purpose                                                                                             | Limit                                     |
| --------- | --------------------------------------------------------------------------------------------------- | ----------------------------------------- |
| `target/` | Cargo's build folder, linked into the checkout as `target`, which `actions/checkout` cannot wipe    | 45 GB, or less than 15 GB free on the disk |
| `home/`   | The test user's home. Only the downloads of Cargo, rustup, Maven, Gradle, npm and Go outlive a job  | 2 to 6 GB each                            |
| `tools/`  | Node, Go, Maven, Gradle and Swift                                                                   | one version of each                       |

`target/` is checked at the start and at the end of every job, the downloads at the start. A download folder over its limit is emptied. `target/` loses its incremental data first, then what no build used for three days, and only if that is not enough everything, after which the next job builds from scratch.

- **Memory:** Cargo starts one compiler per 1.5 GB of memory.
- **Debugger:** `ptrace_scope` stays at Ubuntu's default, 1. A debugger may still start a program itself, and the debug session of `everything.rs` passes with it.
- **After a job**, `cleanup.sh` ends every process of the test user and deletes its temporary files. It also runs before the next job, in case the last one was cut off.
- **Docker** is not available to the tests. The ones that need it skip themselves here; on GitHub's runners they run.

To add a program the tests need, add it to `setup.sh`; a tool from an archive needs its version and SHA-256.

## Start

From **Settings → Actions → Runners → New self-hosted runner**, a repository admin takes a registration token, valid for one hour. In `scripts/selfhost-runner/`:

```bash
RUNNER_TOKEN=<token> docker compose up -d   # the first time
docker compose up -d                        # from then on; also after an update of this folder
```

The container saves its credentials in the volume `runner-persist` and needs no token again. The container can also be started another way, as long as it has the label `home` and the hook above.

| Variable             | Default                                     | Description                                                  |
| -------------------- | ------------------------------------------- | ------------------------------------------------------------ |
| `RUNNER_TOKEN`       | _(empty)_                                   | One-time registration token                                  |
| `RUNNER_LABELS`      | `home`                                      | Label next to `self-hosted`, `Linux` and `X64`               |
| `RUNNER_NAME_PREFIX` | `openidea-runner`                           | The runner registers as `<prefix>-1`                         |
| `RUNNER_COUNT`       | `1`                                         | Containers, each with its own folders; each needs about 16 GB of memory and 60 GB of disk |
| `REPO_URL`           | `https://github.com/Pecnikas/openidea-gpui` | Repository                                                   |

## Troubleshooting

- **The job stays queued:** the runner is offline, or busy with another run.
- **The runner is gone from the list:** GitHub removes a runner that was offline for 14 days; delete its saved credentials and register it again:

  ```bash
  docker compose run --rm --entrypoint /bin/bash github-runner -c "rm -rf /persist/slot-1/runner-data/*"
  RUNNER_TOKEN=<token> docker compose up -d
  ```

- **Start over,** without the credentials, downloads and builds: `docker compose down -v`.
- **A program is missing after the container was recreated:** nothing to do. The next job installs the packages again, which takes a few minutes.
