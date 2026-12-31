//! What Dockerfile instructions take: flags, their values and short descriptions.

use super::parse::Kind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlagType {
    Bool,
    Text,
    /// May repeat.
    List,
}

#[derive(Clone, Copy, Debug)]
pub struct FlagSpec {
    pub name: &'static str,
    pub kind: FlagType,
    pub help: &'static str,
}

const fn flag(name: &'static str, kind: FlagType, help: &'static str) -> FlagSpec {
    FlagSpec { name, kind, help }
}

const CHOWN: FlagSpec = flag("chown", FlagType::Text, "Owner of the copied files: `user:group`, by name or number.");
const CHMOD: FlagSpec = flag("chmod", FlagType::Text, "Permissions of the copied files: `755` or `u=rwX,go=rX`.");
const LINK: FlagSpec = flag(
    "link",
    FlagType::Bool,
    "Puts the files in a layer of their own, so the layer is reused when the ones before it change.",
);
const EXCLUDE: FlagSpec =
    flag("exclude", FlagType::List, "Leaves out the files that match the pattern. Can be repeated.");

pub fn flags(kind: Kind) -> &'static [FlagSpec] {
    match kind {
        Kind::From => {
            const { &[flag("platform", FlagType::Text, "Platform of the base image: `linux/arm64`, `$BUILDPLATFORM`.")] }
        }
        Kind::Copy => {
            const {
                &[
                    flag(
                        "from",
                        FlagType::Text,
                        "Copies from a build stage, an image or a named context instead of the build context.",
                    ),
                    CHOWN,
                    CHMOD,
                    LINK,
                    flag(
                        "parents",
                        FlagType::Bool,
                        "Keeps the parent folders of the sources. `/./` in a source marks where they start.",
                    ),
                    EXCLUDE,
                ]
            }
        }
        Kind::Add => {
            const {
                &[
                    flag(
                        "checksum",
                        FlagType::Text,
                        "Checks a downloaded source: `sha256:…`, or a commit for a Git repository.",
                    ),
                    CHOWN,
                    CHMOD,
                    LINK,
                    flag("keep-git-dir", FlagType::Bool, "Keeps the `.git` folder of a Git source."),
                    flag(
                        "unpack",
                        FlagType::Bool,
                        "Whether archives are unpacked: by default local ones are, downloaded ones are not.",
                    ),
                    EXCLUDE,
                ]
            }
        }
        Kind::Run => {
            const {
                &[
                    flag(
                        "mount",
                        FlagType::List,
                        "Mounts a cache, a secret or files for this command only. Can be repeated.",
                    ),
                    flag("network", FlagType::Text, "Network of the command: `default`, `none` or `host`."),
                    flag("security", FlagType::Text, "`sandbox`, or `insecure` for a privileged command."),
                    flag("device", FlagType::List, "Gives the command access to a CDI device. Can be repeated."),
                ]
            }
        }
        Kind::Healthcheck => {
            const {
                &[
                    flag("interval", FlagType::Text, "Time between checks. Default: `30s`."),
                    flag("timeout", FlagType::Text, "Longest time a check can take. Default: `30s`."),
                    flag("start-period", FlagType::Text, "Time to start, when failures do not count. Default: `0s`."),
                    flag(
                        "start-interval",
                        FlagType::Text,
                        "Time between checks during the start period. Default: `5s`.",
                    ),
                    flag(
                        "retries",
                        FlagType::Text,
                        "Failures in a row that make the container unhealthy. Default: `3`.",
                    ),
                ]
            }
        }
        _ => &[],
    }
}

/// How an instruction is written, and what it does.
pub fn help(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Add => (
            "ADD [flags] <source>… <destination>",
            "Copies files into the image. Also downloads URLs and Git repositories, and unpacks local archives.",
        ),
        Kind::Arg => (
            "ARG <name>[=<default>]…",
            "Declares a variable for the build, set with `docker build --build-arg`. Before the first `FROM` it is only \
             visible to `FROM`: repeat `ARG <name>` in a stage to use it there. Not kept in the image's environment.",
        ),
        Kind::Cmd => (
            "CMD [\"program\", \"argument\"]",
            "The default command of a container, or the default arguments of `ENTRYPOINT`. Only the last one counts.",
        ),
        Kind::Copy => (
            "COPY [flags] <source>… <destination>",
            "Copies files from the build context, or from another stage with `--from`, into the image.",
        ),
        Kind::Entrypoint => (
            "ENTRYPOINT [\"program\", \"argument\"]",
            "The program a container runs. `CMD` and the arguments of `docker run` are passed to it.",
        ),
        Kind::Env => (
            "ENV <name>=<value>…",
            "Sets environment variables for the instructions after it, the stages based on this one and the container.",
        ),
        Kind::Expose => (
            "EXPOSE <port>[/<protocol>]…",
            "Documents the ports the container listens on. Publish them with `docker run -p`.",
        ),
        Kind::From => (
            "FROM [--platform=<platform>] <image> [AS <name>]",
            "Starts a build stage from an image, an earlier stage or `scratch` (nothing).",
        ),
        Kind::Healthcheck => (
            "HEALTHCHECK [flags] CMD <command>",
            "The command that tells whether the container works: exit code 0 is healthy, 1 is not. \
             `HEALTHCHECK NONE` turns off the base image's check.",
        ),
        Kind::Label => ("LABEL <name>=<value>…", "Adds metadata to the image."),
        Kind::Maintainer => ("MAINTAINER <name>", "Deprecated. Use `LABEL org.opencontainers.image.authors=<name>`."),
        Kind::Onbuild => {
            ("ONBUILD <instruction>", "An instruction that runs when another image is built from this one.")
        }
        Kind::Run => ("RUN [flags] <command>", "Runs a command and keeps the files it changes as a new layer."),
        Kind::Shell => (
            "SHELL [\"program\", \"argument\"]",
            "The shell for commands not written as a JSON array. Default: `[\"/bin/sh\", \"-c\"]`.",
        ),
        Kind::Stopsignal => (
            "STOPSIGNAL <signal>",
            "The signal that stops the container: a name such as `SIGQUIT` or a number. Default: `SIGTERM`.",
        ),
        Kind::User => ("USER <user>[:<group>]", "The user for the instructions after it and for the container."),
        Kind::Volume => ("VOLUME <path>…", "Marks folders whose data lives outside the container's layer."),
        Kind::Workdir => (
            "WORKDIR <path>",
            "The working folder for the instructions after it and for the container. Created when missing.",
        ),
    }
}

/// Set by BuildKit for `FROM`; a stage has to declare the ones it uses.
pub const PLATFORM_ARGS: [(&str, &str); 11] = [
    ("BUILDPLATFORM", "Platform of the machine that builds, such as `linux/amd64`."),
    ("BUILDOS", "OS of the machine that builds."),
    ("BUILDOSVERSION", "OS version of the machine that builds."),
    ("BUILDARCH", "Architecture of the machine that builds, such as `amd64`."),
    ("BUILDVARIANT", "Architecture variant of the machine that builds, such as `v7`."),
    ("TARGETPLATFORM", "Platform of the image, such as `linux/arm64`."),
    ("TARGETOS", "OS of the image."),
    ("TARGETOSVERSION", "OS version of the image."),
    ("TARGETARCH", "Architecture of the image, such as `arm64`."),
    ("TARGETVARIANT", "Architecture variant of the image, such as `v7`."),
    ("TARGETSTAGE", "Name of the stage being built."),
];

/// Usable in `RUN` without `ARG`.
pub const PROXY_ARGS: [&str; 5] = ["HTTP_PROXY", "HTTPS_PROXY", "FTP_PROXY", "NO_PROXY", "ALL_PROXY"];

pub fn platform_arg(name: &str) -> Option<&'static str> {
    PLATFORM_ARGS.iter().find(|(n, _)| *n == name).map(|(_, help)| *help)
}

pub fn is_proxy_arg(name: &str) -> bool {
    PROXY_ARGS.iter().any(|n| n.eq_ignore_ascii_case(name))
}

pub const MOUNT_TYPES: [(&str, &str); 5] = [
    ("bind", "Files of the build context, a stage or an image."),
    ("cache", "A folder kept between builds, for package managers and compilers."),
    ("secret", "A secret file or variable that does not stay in the image."),
    ("ssh", "The SSH agent, for private repositories."),
    ("tmpfs", "A folder in memory."),
];

/// The keys of `RUN --mount`, and the mount types each belongs to (none: all).
pub const MOUNT_KEYS: [(&str, &[&str], &str); 19] = [
    ("type", &[], "`bind` (the default), `cache`, `secret`, `ssh` or `tmpfs`."),
    ("target", &[], "Where it is mounted."),
    ("source", &["bind", "cache", "secret"], "The path to mount, inside `from`."),
    ("from", &["bind", "cache"], "The stage, image or named context the files come from."),
    ("id", &["cache", "secret", "ssh"], "Name of the cache, secret or SSH agent."),
    ("sharing", &["cache"], "What parallel builds do with the cache: `shared`, `private` or `locked`."),
    ("required", &["secret", "ssh"], "Fail when it is not given."),
    ("env", &["secret"], "Give the secret as this environment variable."),
    ("mode", &["cache", "secret", "ssh"], "Permissions, in octal."),
    ("uid", &["cache", "secret", "ssh"], "Owner."),
    ("gid", &["cache", "secret", "ssh"], "Group."),
    ("size", &["tmpfs"], "Size limit."),
    ("readonly", &["bind", "cache"], "Mount read-only."),
    ("rw", &["bind"], "Allow writes; they are dropped after the command."),
    ("src", &["bind", "cache", "secret"], ""),
    ("dst", &[], ""),
    ("destination", &[], ""),
    ("ro", &["bind", "cache"], ""),
    ("readwrite", &["bind"], ""),
];

pub const SHARING: [&str; 3] = ["shared", "private", "locked"];
pub const NETWORKS: [&str; 3] = ["default", "none", "host"];
pub const SECURITY: [&str; 2] = ["sandbox", "insecure"];
pub const PLATFORMS: [&str; 6] =
    ["$BUILDPLATFORM", "$TARGETPLATFORM", "linux/amd64", "linux/arm64", "linux/arm/v7", "windows/amd64"];

pub const SIGNALS: [&str; 31] = [
    "SIGTERM",
    "SIGINT",
    "SIGQUIT",
    "SIGKILL",
    "SIGHUP",
    "SIGUSR1",
    "SIGUSR2",
    "SIGWINCH",
    "SIGABRT",
    "SIGALRM",
    "SIGBUS",
    "SIGCHLD",
    "SIGCONT",
    "SIGFPE",
    "SIGILL",
    "SIGIO",
    "SIGPIPE",
    "SIGPROF",
    "SIGPWR",
    "SIGSEGV",
    "SIGSTKFLT",
    "SIGSTOP",
    "SIGSYS",
    "SIGTRAP",
    "SIGTSTP",
    "SIGTTIN",
    "SIGTTOU",
    "SIGURG",
    "SIGVTALRM",
    "SIGXCPU",
    "SIGXFSZ",
];

/// `SIGTERM`, `TERM`, `15`, `SIGRTMIN+3`.
pub fn is_signal(text: &str) -> bool {
    if let Ok(number) = text.parse::<u32>() {
        return (1..=64).contains(&number);
    }
    let upper = text.to_ascii_uppercase();
    let name = upper.strip_prefix("SIG").unwrap_or(&upper);
    if let Some(rest) = name.strip_prefix("RTMIN").or_else(|| name.strip_prefix("RTMAX")) {
        return rest.is_empty() || rest[1..].parse::<u32>().is_ok_and(|n| n <= 15);
    }
    matches!(name, "IOT" | "CLD" | "POLL" | "UNUSED") || SIGNALS.iter().any(|s| &s[3..] == name)
}

/// The option closest to `word`, when it looks like a typo of it.
pub fn closest<'a>(word: &str, options: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let lower = word.to_lowercase();
    options
        .into_iter()
        .map(|o| {
            let option = o.to_lowercase();
            let swapped = sorted(&lower) == sorted(&option);
            (distance(&lower, &option) - usize::from(swapped && lower != option), o)
        })
        .filter(|(d, o)| *d <= 2 && *d * 2 < o.chars().count().max(3))
        .min_by_key(|(d, _)| *d)
        .map(|(_, o)| o)
}

fn sorted(s: &str) -> Vec<char> {
    let mut chars: Vec<char> = s.chars().collect();
    chars.sort_unstable();
    chars
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (corner + usize::from(x != *y)).min(row[j] + 1).min(row[j + 1] + 1);
            corner = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typos() {
        let names = || Kind::ALL.map(Kind::name);
        assert_eq!(closest("FORM", names()), Some("FROM"));
        assert_eq!(closest("ENTRIPOINT", names()), Some("ENTRYPOINT"));
        assert_eq!(closest("SERVICE", names()), None);
        assert_eq!(closest("buidl", ["build", "deps"]), Some("build"));
    }

    #[test]
    fn signals() {
        assert!(["SIGTERM", "quit", "9", "SIGRTMIN+3"].into_iter().all(is_signal));
        assert!(!["SIGNOPE", "0", "99"].into_iter().any(is_signal));
    }
}
