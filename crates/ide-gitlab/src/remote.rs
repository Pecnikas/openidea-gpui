//! Git remote URLs of GitLab projects: `git@host:group/sub/project.git`,
//! `ssh://git@host:2222/group/project.git`, `https://host[/prefix]/group/project.git`.

use crate::account::host_of;

/// A remote taken apart: the host and the path after it (with any server prefix still on).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitLabRemote {
    /// Lower case, no port.
    pub host: String,
    /// `group/sub/project`, without `.git`.
    pub path: String,
    /// The remote used HTTP(S) (the path may then start with the server's prefix).
    pub http: bool,
    /// Over HTTP(S), the port the remote names or its scheme's default.
    pub port: Option<u16>,
}

/// Any remote URL with a host and at least `namespace/project`.
pub fn parse_remote(url: &str) -> Option<GitLabRemote> {
    let url = url.trim();
    let (authority, path, http) = if let Some((scheme, rest)) = url.split_once("://") {
        let scheme = scheme.to_ascii_lowercase();
        if !["https", "http", "ssh", "git", "git+ssh", "ssh+git"].contains(&scheme.as_str()) {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        (authority, path, scheme.starts_with("http"))
    } else {
        // scp-like `user@host:path`; a Windows path (`C:\…`) or a local path has no host.
        let colon = url.find(':')?;
        if url[..colon].contains('/') || colon < 2 {
            return None;
        }
        (&url[..colon], &url[colon + 1..], false)
    };
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (host, port) = match host.rsplit_once(':') {
        Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) => (h, port.parse::<u16>().ok()),
        _ => (host, None),
    };
    let port = match (http, port) {
        (false, _) => None,
        (true, Some(port)) => Some(port),
        (true, None) => Some(if url[..5].eq_ignore_ascii_case("https") { 443 } else { 80 }),
    };
    let host = host.to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path).trim_end_matches('/');
    if path.split('/').filter(|s| !s.is_empty()).count() < 2 {
        return None;
    }
    Some(GitLabRemote { host, path: path.to_owned(), http, port })
}

impl GitLabRemote {
    /// This remote as a project of `server`. Over HTTP(S) the remote must name the server's
    /// host and port and sit under its path prefix (whole path segments), which is stripped;
    /// over SSH only the host counts, `altssh.` / `ssh.` prefixes aside.
    pub fn relative_to(&self, server: &str) -> Option<GitLabRemote> {
        let server_url = url::Url::parse(server).ok()?;
        let server_host = host_of(server);
        if server_host.is_empty() {
            return None;
        }
        let path = if self.http {
            if self.host != server_host || self.port != server_url.port_or_known_default() {
                return None;
            }
            let prefix = server_url.path().trim_matches('/');
            if prefix.is_empty() {
                self.path.clone()
            } else {
                self.path.strip_prefix(prefix)?.strip_prefix('/')?.to_owned()
            }
        } else {
            let bare = |h: &str| -> String {
                h.strip_prefix("altssh.").or_else(|| h.strip_prefix("ssh.")).unwrap_or(h).to_owned()
            };
            if bare(&self.host) != bare(&server_host) {
                return None;
            }
            self.path.clone()
        };
        (path.split('/').filter(|s| !s.is_empty()).count() >= 2).then(|| GitLabRemote {
            host: self.host.clone(),
            path,
            http: self.http,
            port: self.port,
        })
    }
}

/// `https://server/group/project`.
pub fn project_web_url(server: &str, path: &str) -> String {
    format!("{}/{}", server.trim_end_matches('/'), path.trim_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(host: &str, path: &str, http: bool) -> Option<GitLabRemote> {
        let port = http.then_some(443);
        Some(GitLabRemote { host: host.into(), path: path.into(), http, port })
    }

    #[test]
    fn every_remote_form_is_taken_apart() {
        assert_eq!(parse_remote("git@gitlab.com:group/sub/app.git"), r("gitlab.com", "group/sub/app", false));
        assert_eq!(
            parse_remote("ssh://git@GitLab.Example.com:2222/team/app.git"),
            r("gitlab.example.com", "team/app", false)
        );
        assert_eq!(parse_remote("https://oauth2:tok@gitlab.com/me/app.git/"), r("gitlab.com", "me/app", true));
        let on_port = GitLabRemote { port: Some(8443), ..r("example.com", "gitlab/me/app", true).unwrap() };
        assert_eq!(parse_remote("https://example.com:8443/gitlab/me/app"), Some(on_port));
        assert_eq!(parse_remote("http://example.com/me/app").unwrap().port, Some(80));
        assert_eq!(parse_remote("/srv/git/app.git"), None);
        assert_eq!(parse_remote("C:\\repos\\app"), None);
        assert_eq!(parse_remote("https://gitlab.com/onlyone"), None);
        assert_eq!(parse_remote("file:///srv/a/b"), None);
    }

    #[test]
    fn server_prefixes_and_ssh_hosts_match() {
        let http = parse_remote("https://example.com/gitlab/team/app.git").unwrap();
        assert_eq!(http.relative_to("https://example.com/gitlab").unwrap().path, "team/app");
        assert!(http.relative_to("https://other.example").is_none());
        let ssh = parse_remote("git@example.com:team/app.git").unwrap();
        assert_eq!(ssh.relative_to("https://example.com/gitlab").unwrap().path, "team/app");
        let alt = parse_remote("ssh://git@altssh.gitlab.com:443/me/app.git").unwrap();
        assert_eq!(alt.relative_to("https://gitlab.com").unwrap().path, "me/app");
        assert_eq!(project_web_url("https://gitlab.com/", "me/app"), "https://gitlab.com/me/app");
    }

    #[test]
    fn an_http_remote_matches_only_the_server_on_its_port_and_under_its_whole_prefix() {
        let on_9443 = parse_remote("https://example.com:9443/team/app.git").unwrap();
        assert!(on_9443.relative_to("https://example.com:8443").is_none());
        assert_eq!(on_9443.relative_to("https://example.com:9443").unwrap().path, "team/app");
        let default = parse_remote("https://example.com/team/app.git").unwrap();
        assert!(default.relative_to("https://example.com:8443").is_none());
        assert_eq!(default.relative_to("https://example.com:443/").unwrap().path, "team/app");
        let gitlab = parse_remote("https://example.com/gitlab/team/app.git").unwrap();
        assert!(gitlab.relative_to("https://example.com/git").is_none());
        assert_eq!(gitlab.relative_to("https://example.com/gitlab/").unwrap().path, "team/app");
        let ssh = parse_remote("ssh://git@example.com:2222/team/app.git").unwrap();
        assert_eq!(ssh.relative_to("https://example.com:8443/git").unwrap().path, "team/app");
        let alias = parse_remote("https://altssh.example.com/team/app.git").unwrap();
        assert!(alias.relative_to("https://example.com").is_none());
    }
}
