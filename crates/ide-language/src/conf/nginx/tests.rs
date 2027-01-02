use super::super::Severity;
use super::super::test_files::Memory;
use super::*;
use std::path::PathBuf;

fn load(files: &Memory, name: &str) -> (Site, PathBuf) {
    let path = Memory::path(name);
    (Site::load(&path, files, &|| false), path)
}

fn problems(files: &Memory, name: &str) -> Vec<String> {
    let (site, path) = load(files, name);
    let text = files.text(name);
    let mark = |s| match s {
        Severity::Hint => "hint ",
        _ => "",
    };
    let shown = |p: super::super::Problem| format!("{}{}: {}", mark(p.severity), p.span.of(text), p.message);
    site.problems(&path).into_iter().map(shown).collect()
}

fn targets(files: &Memory, name: &str, word: &str) -> Vec<String> {
    let (site, path) = load(files, name);
    files.lines(&site.targets(&path, files.after(name, word)))
}

fn complete(files: &[(&str, &str)]) -> Vec<String> {
    Memory::complete(files, |memory, path, at| Site::load(path, memory, &|| false).suggestions(path, at, memory))
}

fn hover(files: &Memory, name: &str, word: &str) -> String {
    let (site, path) = load(files, name);
    site.hover(&path, files.text(name).find(word).unwrap() + 1).unwrap().1
}

const MAIN: &str = r#"
user nginx;
events { worker_connections 1024; }
http {
    include mime.types;
    log_format main '$remote_addr "$request" '
                    '$status $body_bytes_sent';
    map $http_upgrade $connection_upgrade {
        default upgrade;
        ''      close;
    }
    limit_req_zone $binary_remote_addr zone=api:10m rate=10r/s;
    include conf.d/*.conf;
}
"#;

const SHOP: &str = r#"upstream shop {
    server 127.0.0.1:8080 weight=5;
    server unix:/run/shop.sock;
}
server {
    listen 80;
    listen [::]:80;
    server_name shop.example www.shop.example;
    location / {
        set $target shop;
        proxy_pass http://shop/api;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;
        proxy_next_upstream error
                            timeout;
        if ($request_method = POST) { return 405; }
        try_files $uri @app;
    }
    location ~* "^/img/(?<size>\d{2,4})/" { root /data/$size; }
    location @app { proxy_pass http://$target; }
}
"#;

const MIME: &str = "types {\n    text/html html htm;\n}\n";

fn site() -> Memory {
    Memory::new(&[("nginx.conf", MAIN), ("conf.d/shop.conf", SHOP), ("mime.types", MIME)])
}

#[test]
fn a_correct_site_has_no_problems() {
    for name in ["nginx.conf", "conf.d/shop.conf", "mime.types"] {
        assert_eq!(problems(&site(), name), [""; 0], "{name}");
    }
    // The same without the files around.
    assert_eq!(problems(&Memory::new(&[("conf.d/shop.conf", SHOP)]), "conf.d/shop.conf"), [""; 0]);
    assert_eq!(problems(&Memory::new(&[("shop.conf", SHOP)]), "shop.conf"), [""; 0]);
    assert_eq!(problems(&Memory::new(&[("mime.types", MIME)]), "mime.types"), [""; 0]);
}

#[test]
fn syntax_problems_name_their_reason_and_place() {
    for (text, expected) in [
        ("server {\n  listen 80\n  root /x;\n}", vec!["listen 80: `;` is missing after `listen 80`"]),
        ("server {\n  listen 80 # note\n  location / { }\n}", vec!["listen 80: `;` is missing after `listen 80`"]),
        ("server { listen 80 }", vec!["80: `;` is missing after `listen 80`"]),
        ("root /x", vec!["/x: `;` is missing after `root /x`"]),
        ("server {\n  listen 80;\n", vec!["{: `{` is never closed: a `}` is missing"]),
        ("server { } }", vec!["}: `}` closes nothing: there is no open `{`"]),
        ("root /x;;", vec![";: `;` without a directive before it"]),
        ("root \"/x;\n", vec!["\"/x;: The string has no closing quote", "\"/x;: `;` is missing after `root \"/x;`"]),
        ("root \"/x\"y;", vec!["y: A space is missing between the closing quote and `y`"]),
        ("http { server; }", vec!["server: `server` needs a block: `{ … }`"]),
        ("root /x { }", vec!["root: `root` has no block; end it with `;`"]),
    ] {
        // The first of them: where it ends is told by the message.
        let found = problems(&Memory::new(&[("x.conf", text)]), "x.conf");
        let expected: Vec<String> = expected.iter().map(|e| e.replace("listen 80: ", "80: ")).collect();
        assert_eq!(found, expected, "{text}");
    }
}

#[test]
fn an_unclosed_block_is_found_by_the_indentation() {
    let text = "http {\n  server {\n    location / {\n      root /x;\n    location /b {\n    }\n  }\n}\n";
    let tree = parse(text);
    assert_eq!(tree.problems.len(), 1);
    assert_eq!(tree.problems[0].span.start, text.find("/ {").unwrap() + 2);
}

#[test]
fn directives_are_checked_against_their_context() {
    let text = "http {\n  proxy_pass http://x;\n  server {\n    worker_connections 1;\n    location / { listen 80; if ($a) { proxy_set_header A b; } }\n  }\n  upstream u { server a; root /x; }\n}\nstream { server { root /x; } }\n";
    assert_eq!(
        problems(&Memory::new(&[("nginx.conf", text)]), "nginx.conf"),
        [
            "proxy_pass: `proxy_pass` is not allowed in `http`, only in `location`, `if in location` and `limit_except`",
            "worker_connections: `worker_connections` is not allowed in `server`, only in `events`",
            "listen: `listen` is not allowed in `location`, only in `server`",
            "proxy_set_header: `proxy_set_header` is not allowed in `if in location`, only in `http`, `server` and `location`",
            "root: `root` is not allowed in `upstream`, only in `http`, `server`, `location` and `if in location`",
            "root: `root` is not a directive of this part of the configuration",
        ]
    );
}

/// Docker projects keep what goes to `/etc/nginx/conf.d` in a file of any name, `nginx.conf` too.
#[test]
fn a_part_of_a_configuration_is_known_by_its_content() {
    for (kind, text) in [
        ("server", "server {\n  listen 8080;\n  root /usr/share/nginx/html;\n}\n"),
        ("upstream", "upstream app { server app:3000; keepalive 16; }\n"),
        ("upstream and server", "upstream app { server app:1; }\nserver { location / { proxy_pass http://app; } }"),
        ("map", "map $http_upgrade $connection_upgrade { default upgrade; '' close; }\n"),
        ("http settings", "proxy_cache_path /tmp/c keys_zone=c:10m;\nlog_format a '$uri';\nserver { listen 80; }\n"),
        ("locations", "location / { try_files $uri /index.html; }\nlocation /api { proxy_pass http://api; }\n"),
        ("server settings", "listen 80;\nserver_name a.example;\nlocation / { root /x; }\n"),
        ("location settings", "proxy_pass http://api;\nproxy_set_header Host $host;\n"),
        ("inside an upstream", "server a:80 weight=5;\nserver b:80 backup;\nleast_conn;\n"),
        ("stream", "upstream db { server db:5432; }\nserver { listen 5432; proxy_pass db; }\n"),
        ("mail", "mail { server { listen 143; protocol imap; proxy on; } }\n"),
        ("whole stream", "stream { server { listen 53 udp; proxy_pass dns; } }\n"),
        ("modules", "worker_processes auto;\nworker_rlimit_nofile 8192;\n"),
        ("events", "worker_connections 1024;\nmulti_accept on;\n"),
        ("headers", "add_header X-Frame-Options DENY always;\nssl_protocols TLSv1.3;\n"),
        ("cyrillic", "# сервер\r\nserver {\r\n  server_name пример.рф;\r\n  root /данные;\r\n}\r\n"),
        ("bom", "\u{feff}server { listen 80; }\n"),
    ] {
        for name in ["nginx.conf", "docker/site.conf", "conf.d/default.conf"] {
            assert_eq!(problems(&Memory::new(&[(name, text)]), name), [""; 0], "{kind} in {name}");
        }
    }
}

#[test]
fn mistakes_in_a_part_are_found() {
    for (text, expected) in [
        ("server {\n  lisen 80;\n}\n", "lisen: Unknown directive `lisen`; did you mean `listen`?"),
        ("sever {\n  listen 80;\n  root /x;\n}\n", "sever: Unknown directive `sever`; did you mean `server`?"),
        ("server { listen 80; }\nlisten 81;\n", "listen: `listen` is not allowed in `http`, only in `server`"),
        (
            "server { listen 80; }\nworker_processes 1;\n",
            "worker_processes: `worker_processes` is not allowed in `http`, only in `main`",
        ),
        ("location / { root /x; listen 80; }\n", "listen: `listen` is not allowed in `location`, only in `server`"),
        (
            "server { listen 80; upstream a { server b:1; } }\n",
            "upstream: `upstream` is not allowed in `server`, only in `http`",
        ),
        (
            "server { listen 5432; proxy_pass db; proxy_timeot 1s; }\n",
            "proxy_timeot: Unknown directive `proxy_timeot`; did you mean `proxy_timeout`?",
        ),
        ("upstream a { sever b:1; }\n", "sever: Unknown directive `sever`; did you mean `server`?"),
        (
            "worker_processes 1;\nhtpp { server { listen 80; } }\n",
            "htpp: Unknown directive `htpp`; did you mean `http`?",
        ),
    ] {
        assert_eq!(problems(&Memory::new(&[("nginx.conf", text)]), "nginx.conf"), [expected], "{text}");
    }
    // With `events` it is the whole file, where a server has no place.
    let whole = "events { }\nserver { listen 80; }\n";
    let found = problems(&Memory::new(&[("nginx.conf", whole)]), "nginx.conf");
    assert!(found.len() == 1 && found[0].contains("is not allowed in `main`"), "{found:?}");
}

#[test]
fn a_dockerfile_or_compose_file_tells_where_a_file_goes() {
    let server = "server { listen 80; }\n";
    let main = ["server: `server` is not allowed in `main`, only in `upstream`, `http`, `mail` and `stream`"];
    for (name, about, whole) in [
        ("Dockerfile", "FROM nginx\nCOPY web/nginx.conf /etc/nginx/conf.d/default.conf\n", false),
        ("Dockerfile", "FROM nginx\r\nCOPY --chown=1:1 web/nginx.conf /etc/nginx/nginx.conf\r\n", true),
        ("web/Dockerfile", "FROM nginx\nADD [\"./nginx.conf\", \"/etc/nginx/\"]\n", true),
        ("web/Dockerfile", "FROM nginx\nCOPY *.conf /etc/nginx/conf.d\n", false),
        ("Dockerfile", "FROM nginx\nCOPY web /etc/nginx\n", true),
        ("Dockerfile", "FROM nginx\nCOPY --from=build web/nginx.conf /etc/nginx/nginx.conf\n", false),
        ("compose.yaml", "services:\n  a:\n    volumes:\n      - ./web/nginx.conf:/etc/nginx/nginx.conf:ro\n", true),
        ("compose.yaml", "services:\n  a:\n    volumes:\n      - \"./web:/etc/nginx/conf.d\"\n", false),
        ("Dockerfile", "FROM nginx\nCOPY other/nginx.conf /etc/nginx/nginx.conf\n", false),
        // Two places: nothing is known.
        (
            "Dockerfile",
            "COPY web/nginx.conf /etc/nginx/nginx.conf\nCOPY web/nginx.conf /etc/nginx/conf.d/a.conf\n",
            false,
        ),
    ] {
        let found = problems(&Memory::new(&[("web/nginx.conf", server), (name, about)]), "web/nginx.conf");
        assert_eq!(found, if whole { &main[..] } else { &[] }, "{name}: {about}");
    }
    // What goes to `conf.d` is no list of locations, as nginx would say as well.
    let files = [
        ("nginx.conf", "location / { root /x; }\n"),
        ("Dockerfile", "COPY nginx.conf /etc/nginx/conf.d/default.conf\n"),
    ];
    let found = problems(&Memory::new(&files), "nginx.conf");
    assert!(found.len() == 1 && found[0].contains("`location` is not allowed in `http`"), "{found:?}");
}

#[test]
fn typos_have_a_suggestion_and_foreign_modules_do_not() {
    let text = "server {\n  lisen 80;\n  more_set_headers 'A: b';\n  content_by_lua_block { if x then ngx.say(\"}\") end -- }\n }\n  proxy_set_header Host $hosst;\n  geoip2 /x.mmdb { $geoip2_city city names en; }\n  add_header X $geoip2_city;\n}\nupstream backend { server a:1; }\n";
    let text = &format!(
        "{text}server {{ location / {{ proxy_pass http://backnd; }} location /b {{ proxy_pass http://other; }} }}"
    );
    assert_eq!(
        problems(&Memory::new(&[("x.conf", text)]), "x.conf"),
        [
            "lisen: Unknown directive `lisen`; did you mean `listen`?",
            "$hosst: Unknown variable `$hosst`; did you mean `$host`?",
            "backnd: No upstream `backnd`; did you mean `backend`?",
        ]
    );
}

#[test]
fn two_servers_with_one_name_and_address() {
    let one = "server { listen 80; server_name a.example; }\nserver { listen 443 ssl; server_name a.example; }\n";
    let two = "server {\n  server_name b.example a.example;\n}\n";
    let files =
        Memory::new(&[("nginx.conf", MAIN), ("mime.types", MIME), ("conf.d/a.conf", one), ("conf.d/b.conf", two)]);
    assert_eq!(problems(&files, "conf.d/a.conf"), [""; 0]);
    assert_eq!(
        problems(&files, "conf.d/b.conf"),
        ["a.example: `a.example` on *:80 is served by the server at a.conf:1; this one is ignored"]
    );
    let twice = "server { location /a { } location /a { } location = /a { } }";
    assert_eq!(problems(&Memory::new(&[("x.conf", twice)]), "x.conf"), ["/a: A location `/a` is there already"]);
}

#[test]
fn includes_follow_masks_and_installed_paths() {
    let main = "http { include /etc/nginx/conf.d/*.conf; include /etc/nginx/mime.types; include sites/*/x.conf; }";
    let files = Memory::new(&[
        ("nginx.conf", main),
        ("conf.d/a.conf", "server { }"),
        ("conf.d/b.conf", "server { }"),
        ("conf.d/.hidden.conf", ""),
        ("sites/one/x.conf", "server { }"),
    ]);
    assert_eq!(targets(&files, "nginx.conf", "conf.d/"), ["conf.d/a.conf: server { }", "conf.d/b.conf: server { }"]);
    assert_eq!(targets(&files, "nginx.conf", "sites/"), ["sites/one/x.conf: server { }"]);
    assert_eq!(
        problems(&files, "nginx.conf"),
        ["hint /etc/nginx/mime.types: `/etc/nginx/mime.types` is not among the files here"]
    );
    // A file that includes itself ends.
    let circle = Memory::new(&[("nginx.conf", "http { include nginx.conf; }")]);
    assert_eq!(load(&circle, "nginx.conf").0.files.len(), 1);
}

#[test]
fn a_snippet_included_in_two_contexts_fits_one_of_them() {
    let main = "http { include snip.conf; server { location / { include snip.conf; } } }";
    let files = Memory::new(&[("nginx.conf", main), ("snip.conf", "proxy_pass http://x;")]);
    assert_eq!(problems(&files, "snip.conf"), [""; 0]);
}

#[test]
fn names_lead_to_their_definitions() {
    let files = site();
    let shop = "conf.d/shop.conf";
    assert_eq!(targets(&files, shop, "http://sho"), ["conf.d/shop.conf: upstream shop {"]);
    assert_eq!(
        targets(&files, shop, "Connection $connection_up"),
        ["nginx.conf: map $http_upgrade $connection_upgrade {"]
    );
    assert_eq!(targets(&files, shop, "$uri @ap"), ["conf.d/shop.conf: location @app { proxy_pass http://$target; }"]);
    assert_eq!(targets(&files, shop, "http://$targ"), ["conf.d/shop.conf: set $target shop;"]);
    assert_eq!(targets(&files, shop, "/data/$si").len(), 1);
    let (site, path) = load(&files, shop);
    let uses = site.references_at(&path, files.after(shop, "upstream sho"));
    assert_eq!(
        files.lines(&uses),
        ["conf.d/shop.conf: upstream shop {", "conf.d/shop.conf: proxy_pass http://shop/api;"]
    );
}

#[test]
fn hints() {
    let files = site();
    let shop = "conf.d/shop.conf";
    let listen = hover(&files, shop, "listen");
    assert!(listen.contains("Context: server") && listen.contains("/en/docs/http/ngx_http_core_module.html#listen"));
    let server = hover(&files, shop, "server 127");
    assert!(server.contains("Context: upstream"), "{server}");
    assert_eq!(hover(&files, shop, "shop/api"), "**upstream shop**\n\n- `127.0.0.1:8080`\n- `unix:/run/shop.sock`");
    assert_eq!(hover(&files, shop, "$connection_upgrade"), "**$connection_upgrade** is set in\n\n- nginx.conf:8");
    assert!(hover(&files, shop, "$http_upgrade").contains("request header"));
}

#[test]
fn completion_knows_the_context() {
    let offered = complete(&[("nginx.conf", "http {\n  server {\n    lis|\n  }\n}")]);
    assert!(offered.contains(&"listen".into()) && offered.contains(&"location".into()));
    assert!(!offered.contains(&"upstream".into()) && !offered.contains(&"worker_connections".into()));
    let offered = complete(&[("nginx.conf", "events { }\n|")]);
    assert!(offered.contains(&"http".into()) && !offered.contains(&"listen".into()));
    // After a line that is not ended yet, and before a closing brace.
    let offered = complete(&[("nginx.conf", "http { upstream u {\n server a;\n |} }")]);
    assert!(offered.contains(&"least_conn".into()) && !offered.contains(&"gzip".into()));
    assert_eq!(complete(&[("nginx.conf", "http { gzip |; }")]), ["on", "off"]);
    assert!(complete(&[("nginx.conf", "http { server { listen 443 s|; } }")]).contains(&"ssl".into()));
    for text in ["http { # lis|\n}", "http { map $a $b { x| } }", "http { root /x|; }"] {
        assert_eq!(complete(&[("nginx.conf", text)]), [""; 0], "{text}");
    }
}

#[test]
fn completion_of_names() {
    let shop = ("conf.d/shop.conf", "upstream shop { server a:1; }\nupstream blog { }");
    let main = "http { include conf.d/*.conf; server { location / { proxy_pass http://|; } } }";
    assert_eq!(complete(&[("nginx.conf", main), shop]), ["shop", "blog"]);
    let variables = complete(&[("nginx.conf", "http { map $a $mine { } server { set $x $|; } }")]);
    assert!(variables.contains(&"$mine".into()) && variables.contains(&"$request_uri".into()));
    assert_eq!(complete(&[("nginx.conf", "http { include conf.d/|; }"), shop]), ["shop.conf"]);
    assert_eq!(complete(&[("nginx.conf", "http { include |; }"), shop]), ["conf.d"]);
}

#[test]
fn structure_folding_and_colours() {
    let items = outline(SHOP);
    let names: Vec<_> = items.iter().map(|i| (i.name.as_str(), i.detail.as_deref())).collect();
    assert_eq!(names, [("upstream shop", None), ("server shop.example", Some("80"))]);
    let locations: Vec<_> = items[1].children.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(locations, ["location /", r#"location ~* "^/img/(?<size>\d{2,4})/""#, "location @app"]);
    let folds: Vec<_> =
        folding("# a\n# b\nhttp {\n  server {\n  }\n}\n").iter().map(|f| (f.start_line, f.end_line)).collect();
    assert_eq!(folds, [(0, 1), (2, 5), (3, 4)]);
    let text = "gzip on; # c\nproxy_pass \"http://$host:1\" 10m;";
    let painted: Vec<_> = paints(text).iter().map(|(r, n)| (&text[r.clone()], *n)).collect();
    assert_eq!(
        painted,
        [
            ("gzip", "property"),
            ("on", "constant"),
            (";", "punctuation.delimiter"),
            ("# c", "comment"),
            ("proxy_pass", "property"),
            ("\"http://", "string"),
            ("$host", "variable"),
            (":1\"", "string"),
            ("10m", "number"),
            (";", "punctuation.delimiter"),
        ]
    );
}

/// Any part of a file is read without a panic, and the ranges stay inside of it.
#[test]
fn every_prefix_and_deep_nesting_are_read() {
    let text = "\u{feff}server {\n listen 80\n root 'é\\'x'ж;\n a_by_lua_block { x = 'é\\\n } }\n if ($a ~ \"\\\\é$\") { return ${b}; # й\n }}\\é";
    // Read once for all of them.
    let _table = Reference::get();
    for end in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
        for start in [0, end / 2].into_iter().filter(|i| text.is_char_boundary(*i)) {
            let part = &text[start..end];
            for p in parse(part).problems {
                assert!(part.get(p.span.start..p.span.end).is_some(), "{part}: {p:?}");
            }
            let mut at = 0;
            for (range, name) in paints(part) {
                assert!(range.start >= at && part.get(range.clone()).is_some(), "{part}: {range:?} {name}");
                at = range.end;
            }
            outline(part);
            folding(part);
            let files = Memory::new(&[("nginx.conf", part)]);
            let (site, path) = load(&files, "nginx.conf");
            site.problems(&path);
            for at in [part.len(), part.len() / 2, part.len() / 3].into_iter().filter(|i| part.is_char_boundary(*i)) {
                site.suggestions(&path, at, &files);
                site.hover(&path, at);
            }
        }
    }
    assert!(!parse(&"a{".repeat(100_000)).problems.is_empty());
}
