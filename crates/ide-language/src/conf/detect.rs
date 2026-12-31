//! Which language a configuration file is in when its name does not say: `.conf` is used by many programs, and most of
//! their files read well as INI. A wrong guess costs more than none, so each rule needs signs that others do not have.

use super::hocon::{IncludeKind, Member, Object, Part, Root, Value};
use super::{hocon, nginx, systemd};
use std::path::Path;

/// How much of a text is looked at.
const HEAD: usize = 16 * 1024;

/// Top objects of the frameworks that HOCON is most used with.
const HOCON_ROOTS: &[&str] = &["akka", "pekko", "ktor", "play", "slick", "kamon", "lagom"];

/// Directives that say nginx, unlike `include` or `user`.
const NGINX_WORDS: &[&str] = &[
    "access_log",
    "add_header",
    "alias",
    "auth_basic",
    "auth_request",
    "autoindex",
    "client_body_timeout",
    "client_max_body_size",
    "default_type",
    "error_page",
    "expires",
    "fastcgi_index",
    "fastcgi_param",
    "fastcgi_pass",
    "fastcgi_split_path_info",
    "grpc_pass",
    "gzip",
    "gzip_types",
    "keepalive_timeout",
    "least_conn",
    "limit_conn",
    "limit_conn_zone",
    "limit_req",
    "limit_req_zone",
    "listen",
    "location",
    "log_format",
    "map",
    "proxy_buffering",
    "proxy_cache",
    "proxy_cache_path",
    "proxy_connect_timeout",
    "proxy_http_version",
    "proxy_pass",
    "proxy_read_timeout",
    "proxy_redirect",
    "proxy_send_timeout",
    "proxy_set_header",
    "proxy_ssl_verify",
    "real_ip_header",
    "resolver",
    "return",
    "rewrite",
    "root",
    "sendfile",
    "server",
    "server_name",
    "server_tokens",
    "set_real_ip_from",
    "ssl_certificate",
    "ssl_certificate_key",
    "ssl_ciphers",
    "ssl_prefer_server_ciphers",
    "ssl_protocols",
    "ssl_session_cache",
    "ssl_session_timeout",
    "tcp_nodelay",
    "tcp_nopush",
    "try_files",
    "upstream",
    "uwsgi_pass",
    "worker_connections",
    "worker_processes",
];

/// The language id of `path`, with what is known of its text: all, its beginning, or nothing.
pub(crate) fn language(path: &Path, text: Option<&str>) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?;
    let folder = |n: usize| path.ancestors().nth(n).and_then(|d| d.file_name()).and_then(|n| n.to_str()).unwrap_or("");
    // By bytes: the fifth from the end may be inside a letter of a name that is not ASCII.
    let conf = name.len() > 5 && name.as_bytes()[name.len() - 5..].eq_ignore_ascii_case(b".conf");
    let site = matches!(folder(1), "sites-available" | "sites-enabled") && !name.contains('.');
    if let Some(id) = unit(name, folder(1), text.map(head)) {
        return Some(id);
    }
    if !conf && !site {
        return None;
    }
    let text = text.map(head);
    let blank = text.is_none_or(|t| t.trim().is_empty());
    let installed = matches!(folder(1), "conf.d" | "sites-available" | "sites-enabled" | "http.d" | "snippets")
        && folder(2) == "nginx";
    if installed && blank {
        return Some("nginx");
    }
    let text = text.filter(|_| !blank)?;
    let under_nginx = installed || (1..=4).any(|n| folder(n) == "nginx");
    if is_nginx(text, under_nginx) {
        return Some("nginx");
    }
    let resources = (1..=8).any(|n| folder(n) == "resources" && folder(n + 2) == "src");
    (conf && is_hocon(text, resources)).then_some("hocon")
}

/// Units by their extension and drop-ins by their folder. Other programs use some of the extensions as well: `.target`
/// and Avahi's `.service` files are XML, those of D-Bus have a section of their own.
fn unit(name: &str, folder: &str, text: Option<&str>) -> Option<&'static str> {
    let kind = |name: &str| systemd::TYPES.iter().map(|(k, _)| *k).find(|k| name.rsplit('.').next() == Some(k));
    if name.ends_with(".conf") {
        return folder.strip_suffix(".d").and_then(kind).map(|_| "systemd");
    }
    let kind = name.contains('.').then(|| kind(name)).flatten()?;
    let text = text.map(|t| t.trim_start_matches('\u{feff}').trim_start()).filter(|t| !t.is_empty())?;
    if text.starts_with('<') {
        return Some("xml");
    }
    let tree = systemd::parse(text);
    if tree.sections.iter().any(|s| s.name == "D-BUS Service") {
        return Some("ini");
    }
    let known = |name: &str| ["Unit", "Install"].contains(&name) || systemd::TYPES.iter().any(|t| t.1.contains(&name));
    let usual = matches!(kind, "service" | "socket" | "timer");
    (!usual && !tree.sections.iter().any(|s| known(&s.name)) && !tree.sections.is_empty())
        .then_some("ini")
        .or_else(|| (!usual && tree.sections.is_empty() && tree.comments.is_empty()).then_some("plaintext"))
}

/// Whole lines of the beginning of `text`.
fn head(text: &str) -> &str {
    if text.len() <= HEAD {
        return text;
    }
    let mut end = HEAD;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..text[..end].rfind('\n').map_or(end, |i| i + 1)]
}

/// Directives end with `;`, and most of them are nginx's. `expected`: the file lies where its files do.
fn is_nginx(text: &str, expected: bool) -> bool {
    if !text.contains(';') {
        return false;
    }
    let (mut known, mut ended, mut all) = (0, 0, 0);
    let mut stack: Vec<&nginx::Directive> = Vec::new();
    let tree = nginx::parse_plain(text);
    stack.extend(&tree.directives);
    while let Some(directive) = stack.pop() {
        let name = directive.name.value.as_str();
        all += 1;
        if NGINX_WORDS.contains(&name) {
            known += 1;
            ended += usize::from(directive.block.is_none() && directive.span.of(text).ends_with(';'));
        }
        // The entries of a `map` have names of their own.
        if let Some(block) = directive.block.as_ref().filter(|_| name != "map") {
            stack.extend(&block.children);
        }
    }
    let enough = if expected { 1 } else { 2 };
    known >= enough && ended >= 1 && known * 2 >= all
}

/// It reads as HOCON and has something only HOCON has. `expected`: it is a resource of a JVM project.
fn is_hocon(text: &str, expected: bool) -> bool {
    let tree = hocon::parse(text);
    // The beginning of a longer text leaves brackets open.
    let problems = tree.problems.iter().filter(|p| p.code != "hocon-unclosed").count();
    let Root::Object(root) = &tree.root else { return false };
    if problems > 0 && (problems * 10 > text.lines().count() || !has_signs(root)) {
        return false;
    }
    expected && root.members.iter().any(|m| matches!(m, Member::Field(_))) || has_signs(root)
}

fn has_signs(root: &Object) -> bool {
    let framework = |m: &Member| match m {
        Member::Field(field) => {
            let object =
                field.key.len() > 1 || field.value.iter().flat_map(|v| &v.parts).any(|p| matches!(p, Part::Object(_)));
            object && field.key.first().is_some_and(|s| HOCON_ROOTS.contains(&s.name.as_str()))
        }
        Member::Include(_) => false,
    };
    root.members.iter().any(framework) || object_signs(root)
}

fn object_signs(object: &Object) -> bool {
    object.members.iter().any(|m| match m {
        Member::Field(field) => field.value.iter().any(value_signs),
        Member::Include(include) => include.required || include.kind != IncludeKind::Any,
    })
}

fn value_signs(value: &Value) -> bool {
    value.parts.iter().any(|part| match part {
        Part::Object(object) => object_signs(object),
        Part::Array(array) => array.items.iter().any(value_signs),
        Part::Substitution(substitution) => substitution.optional,
        Part::Text(_) => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect(path: &str, text: &str) -> Option<&'static str> {
        language(Path::new(path), Some(text))
    }

    #[test]
    fn names_in_other_alphabets_are_read_whole() {
        // The fifth byte from the end is inside a letter of each.
        for name in ["ьфшт.txt", "заметки.md", "図書館.rs", "книги"] {
            assert_eq!(detect(name, "x\n"), None, "{name}");
        }
        assert_eq!(detect("книги.conf", "app {\n  port = 8080\n  port = ${?PORT}\n}\n"), Some("hocon"));
        assert_eq!(detect("книги.CONF", "[a]\nb = 1\n"), None);
    }

    #[test]
    fn hocon_is_known_by_what_only_it_has() {
        for text in [
            "app {\n  port = 8080\n  port = ${?PORT}\n}\n",
            "include required(\"base.conf\")\n",
            "include classpath(\"lib.conf\")\nx = 1\n",
            "akka {\n  loglevel = INFO\n}\n",
            "ktor.deployment.port = 1\n",
        ] {
            assert_eq!(detect("/x/service.conf", text), Some("hocon"), "{text}");
        }
        assert_eq!(detect("/x/src/main/resources/db/pool.conf", "pool { size = 3 }\n"), Some("hocon"));
        assert_eq!(detect("/x/src/main/resources/log.conf", "[loggers]\nkeys = root\n"), None);
        // One mistake does not turn a long file into another language.
        let long = format!("{}a = ${{?B}}\nb = \"open\nc = 1\n", "k = 1\n".repeat(30));
        assert_eq!(detect("/x/service.conf", &long), Some("hocon"));
        // The end of a long text is not looked at.
        let long = format!("a = ${{?B}}\nx {{\n{}}}", "  key = value\n".repeat(5000));
        assert_eq!(detect("/x/service.conf", &long), Some("hocon"));
    }

    #[test]
    fn nginx_is_known_by_its_directives_and_folders() {
        let server = "server {\n  listen 80;\n  location / { root /srv; }\n}\n";
        for path in ["/x/shop.conf", "/x/deploy/default.conf", "/etc/nginx/sites-available/default"] {
            assert_eq!(detect(path, server), Some("nginx"), "{path}");
        }
        assert_eq!(detect("/x/nginx/snippets/ssl.conf", "ssl_protocols TLSv1.3;\n"), Some("nginx"));
        assert_eq!(detect("/x/nginx/conf.d/new.conf", ""), Some("nginx"));
        assert_eq!(language(Path::new("/x/nginx/conf.d/new.conf"), None), Some("nginx"));
        assert_eq!(detect("/x/nginx/supervisord.conf", "[program:nginx]\ncommand=nginx ; run\n"), None);
    }

    #[test]
    fn units_are_told_from_files_with_their_extensions() {
        let unit = "# note\n[Unit]\nDescription=a\n";
        for (path, text, id) in [
            ("a.target", unit, None),
            ("a.target", "", None),
            ("a.target", "<?xml version=\"1.0\"?>\n<target/>\n", Some("xml")),
            ("avahi/ssh.service", "<service-group/>\n", Some("xml")),
            ("dbus-1/a.service", "[D-BUS Service]\nName=a\n", Some("ini")),
            ("hero.path", "0,0 1,1\n", Some("plaintext")),
            ("a.slice", "[Other]\nb=1\n", Some("ini")),
            ("a.service", "ExecStart=/a\n", None),
            ("a.service.d/b.conf", "", Some("systemd")),
            ("service.d/b.conf", "[Service]\n", Some("systemd")),
            ("conf.d/b.conf", "[Service]\n", None),
            ("target", unit, None),
        ] {
            assert_eq!(detect(path, text), id, "{path}");
        }
    }

    /// What other programs keep in `.conf` files stays INI. The texts are made up after the formats' manuals.
    #[test]
    fn files_of_other_programs_are_neither() {
        for (path, text) in [
            (
                "/etc/postgresql.conf",
                "# memory\nshared_buffers = 128MB\t# min 128kB\nlisten_addresses = 'localhost'\ninclude 'extra.conf'\n",
            ),
            ("/etc/redis.conf", "bind 127.0.0.1 -::1\nport 6379\nsave 900 1\nappendonly no\n"),
            ("/etc/supervisor/conf.d/app.conf", "[program:app]\ncommand=/srv/app --port 1\nautostart=true ; note\n"),
            (
                "/etc/apache2/sites-available/000-default.conf",
                "<VirtualHost *:80>\n  DocumentRoot /srv\n</VirtualHost>\n",
            ),
            ("/etc/apache2/sites-available/default", "<VirtualHost *:80>\n  ServerName a.example;\n</VirtualHost>\n"),
            (
                "/etc/lighttpd.conf",
                "server.modules = ( \"mod_access\" )\nserver.document-root = \"/srv\"\ninclude \"mime.conf\"\n$HTTP[\"host\"] == \"a\" { server.port = 81 }\n",
            ),
            ("/etc/lighttpd2.conf", "server.document-root = \"/srv\"\nserver.port = 80\ninclude \"mime.conf\"\n"),
            ("/etc/sysctl.conf", "net.ipv4.ip_forward = 1\nvm.swappiness=10\n"),
            ("/etc/mongod.conf", "systemLog:\n  destination: file\nnet:\n  port: 27017\n"),
            (
                "/etc/bind/named.conf",
                "options {\n  directory \"/var/cache/bind\";\n  listen-on { any; };\n};\nzone \"a\" { type master; file \"a.zone\"; };\ninclude \"b.conf\";\n",
            ),
            (
                "/etc/dhcp/dhcpd.conf",
                "default-lease-time 600;\nsubnet 10.0.0.0 netmask 255.0.0.0 {\n  range 10.0.0.2 10.0.0.9;\n  option routers 10.0.0.1;\n}\n",
            ),
            (
                "/etc/dovecot/dovecot.conf",
                "protocols = imap lmtp\nservice imap-login {\n  inet_listener imap {\n    port = 143\n  }\n}\n!include conf.d/*.conf\n",
            ),
            (
                "/home/a/.config/hypr/hyprland.conf",
                "$mod = SUPER\ngeneral {\n  gaps_in = 5\n}\nbind = $mod, Q, exec, term\n",
            ),
            ("/home/a/.config/hypr/look.conf", "general {\n  gaps_in = 5\n  touchpad { natural_scroll = no }\n}\n"),
            (
                "/etc/pipewire/pipewire.conf",
                "context.properties = {\n  link.max-buffers = 16\n}\ncontext.modules = [\n  { name = libpipewire-module-rt }\n]\n",
            ),
            ("/etc/picom.conf", "shadow = true;\nshadow-radius = 7;\nwintypes: { tooltip = { fade = true; }; };\n"),
            ("/etc/logstash/conf.d/a.conf", "input { beats { port => 5044 } }\noutput { stdout { } }\n"),
            ("/etc/fluent-bit/fluent-bit.conf", "[SERVICE]\n    Flush 1\n[INPUT]\n    Name tail\n    Path ${LOGS}\n"),
            ("/etc/telegraf.conf", "[[outputs.influxdb]]\n  urls = [\"http://a:8086\"]\n  token = \"${TOKEN}\"\n"),
            (
                "/etc/keepalived.conf",
                "vrrp_instance VI_1 {\n  state MASTER\n  virtual_ipaddress {\n    10.0.0.1\n  }\n}\n",
            ),
            ("/etc/haproxy.conf", "frontend web\n  bind *:80\n  default_backend app\n"),
            ("/home/a/.tmux.conf", "set -g status-style \"fg=white\"\nif-shell \"true\" { bind r source-file x }\n"),
            ("/etc/resolv.conf", "nameserver 1.1.1.1\nsearch a.example\n"),
            ("/etc/rsyslog.conf", "module(load=\"imuxsock\")\n*.info;mail.none /var/log/messages\n"),
            ("/etc/logrotate.conf", "weekly\nrotate 4\n/var/log/a {\n  missingok\n}\n"),
            (
                "/etc/strongswan.conf",
                "charon {\n  load_modular = yes\n  plugins { include strongswan.d/charon/*.conf }\n}\n",
            ),
            ("/x/pip.conf", "[global]\nindex-url = https://a.example/simple\n"),
            ("/x/app.conf", "a = 1\nb = 2\n"),
            ("/x/empty.conf", ""),
        ] {
            assert_eq!(detect(path, text), None, "{path}");
            assert_eq!(language(Path::new(path), None), None, "{path}");
        }
        assert_eq!(detect("/x/server.txt", "server { listen 80; root /; }"), None);
    }
}
