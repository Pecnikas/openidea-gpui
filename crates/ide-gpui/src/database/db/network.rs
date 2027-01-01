use super::*;
use ide_core::IdeError;
use ide_db::{DbAuth, DbSslMode};

pub(super) struct Form {
    previous: Option<DataSource>,
    draft: DataSource,
    fields: Vec<Entity<InputState>>,
    busy: bool,
    saving: bool,
    status: Option<String>,
}

impl Form {
    fn new(previous: Option<DataSource>, window: &mut Window, cx: &mut Context<DatabasePanel>) -> Self {
        let draft = previous.clone().unwrap_or_else(|| DataSource {
            driver: DbDriver::Postgres,
            host: "localhost".into(),
            ssl: DbSslMode::VerifyFull,
            save_password: true,
            ..Default::default()
        });
        let port = draft.port.map(|p| p.to_string()).unwrap_or_default();
        let host = if draft.driver == DbDriver::Mongodb && draft.url_only { &draft.url } else { &draft.host };
        let fields = [draft.name.as_str(), host, &port, &draft.database, &draft.user, "", &draft.ssl_ca_file]
            .into_iter()
            .enumerate()
            .map(|(i, v)| cx.new(|cx| InputState::new(window, cx).default_value(v.to_owned()).masked(i == 5)))
            .collect();
        Self { previous, draft, fields, busy: false, saving: false, status: None }
    }

    fn source(&self, cx: &App) -> Result<DataSource, &'static str> {
        let read = |i: usize| self.fields[i].read(cx).value().trim().to_owned();
        let mut s = self.draft.clone();
        s.name = read(0);
        s.host = read(1);
        (s.url_only, s.url) = (false, String::new());
        s.database = read(3);
        s.user = read(4);
        s.ssl_ca_file = read(6);
        s.port = if read(2).is_empty() {
            None
        } else {
            Some(read(2).parse::<u16>().ok().filter(|p| *p > 0).ok_or("Port must be 1–65535")?)
        };
        if s.driver != DbDriver::SqlServer {
            s.auth = DbAuth::default();
        }
        if s.driver == DbDriver::Mongodb && s.host.contains("://") {
            return mongo_url(s);
        }
        let windows = s.auth == DbAuth::Windows;
        if windows {
            s.user.clear();
        }
        if s.host.is_empty()
            || s.user.is_empty() && !windows && s.driver != DbDriver::Mongodb
            || s.host.contains(['@', '/', '?', '#'])
            || s.host.contains(char::is_whitespace)
        {
            return Err("Enter a host name and user separately, without a URL");
        }
        if s.name.is_empty() {
            s.name = format!("{}@{}", s.database, s.host);
        }
        Ok(s)
    }
}

/// A MongoDB source reached by the URL typed as its host: only the whole URL names an SRV record or several hosts. The
/// password stays out of it, since the data source file can be shared.
fn mongo_url(mut s: DataSource) -> Result<DataSource, &'static str> {
    const BAD: &str = "Enter a URL starting with mongodb:// or mongodb+srv://";
    let url = std::mem::take(&mut s.host);
    let (scheme, rest) = url.split_once("://").ok_or(BAD)?;
    if ide_db::source::scheme_driver(&scheme.to_ascii_lowercase()) != Some(DbDriver::Mongodb) {
        return Err(BAD);
    }
    let (address, tail) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let address = match address.rsplit_once('@') {
        Some((user, hosts)) => format!("{}@{hosts}", user.split(':').next().unwrap_or_default()),
        None => address.to_owned(),
    };
    let options = tail.split_once('?').map_or("", |(_, q)| q);
    let option = |name: &str| {
        let mut pairs = options.split('&').filter_map(|p| p.split_once('='));
        pairs.find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.eq_ignore_ascii_case("true"))
    };
    let insecure = option("tlsInsecure").or(option("tlsAllowInvalidCertificates"));
    match option("tls").or(option("ssl")) {
        Some(false) => s.ssl = DbSslMode::Disable,
        None if insecure.is_none() && !scheme.eq_ignore_ascii_case("mongodb+srv") => {}
        _ => s.ssl = if insecure == Some(true) { DbSslMode::Require } else { DbSslMode::VerifyFull },
    }
    (s.url_only, s.url) = (true, format!("{scheme}://{address}{tail}"));
    if s.name.is_empty() {
        s.name = address.rsplit('@').next().unwrap_or_default().to_owned();
    }
    s.port = None;
    s.user.clear();
    s.database.clear();
    Ok(s)
}

/// The password written in a MongoDB URL; Atlas's `<db_password>` is none.
fn password_in(url: &str) -> Option<String> {
    let typed = DataSource { driver: DbDriver::Mongodb, url_only: true, url: url.to_owned(), ..Default::default() };
    typed.url_password().filter(|p| !p.is_empty() && !(p.starts_with('<') && p.ends_with('>')))
}

impl DatabasePanel {
    fn check_source(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else { return };
        if form.busy {
            return;
        }
        let mut source = match form.source(cx) {
            Ok(s) => s,
            Err(e) => {
                form.status = Some(e.to_owned());
                cx.notify();
                return;
            }
        };
        let previous = form.previous.clone();
        // Never reuse a saved password when testing a changed destination.
        let mut secret = form.fields[5].read(cx).value().to_string();
        if secret.is_empty() && source.url_only {
            secret = password_in(form.fields[1].read(cx).value().trim()).unwrap_or_default();
        }
        form.busy = true;
        form.saving = save;
        form.status = Some("Testing connection…".into());
        self.form_id += 1;
        let attempt = self.form_id;
        let generation = self.generation;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let project = host.project(&w)?;
            let db = &project.db;
            if previous.is_none() {
                let mut taken: Vec<String> = db.sources()?.into_iter().map(|s| s.id).collect();
                taken.extend(db.skipped_sources().into_iter().map(|s| s.id));
                source.id = (1..)
                    .map(|n| format!("network-{n}"))
                    .find(|id| !taken.contains(id))
                    .expect("the numbers do not run out");
            }
            db.test(&source, Some(secret.clone()), None).await.map_err(|e| {
                match source.driver == DbDriver::Mongodb && e.kind == ide_core::error::ErrorKind::InvalidInput {
                    // Says which setting MongoDB can't work with.
                    true => e,
                    false => IdeError::invalid("Connection failed. Check the host, credentials and TLS settings."),
                }
            })?;
            if !save {
                return Ok(None);
            }
            let mut sources = db.sources()?;
            let pos = sources.iter().position(|s| s.id == source.id);
            if pos.map(|i| &sources[i]) != previous.as_ref() || !std::sync::Arc::ptr_eq(&project, &host.project(&w)?) {
                return Err(IdeError::invalid("The project or source changed. Reopen the form."));
            }
            // A crash or a locked keyring must never reuse a previous host's
            // password for this endpoint. Publish the source as session-only first.
            let save_secret = std::mem::take(&mut source.save_password);
            if let Some(i) = pos {
                sources[i] = source.clone()
            } else {
                sources.push(source.clone())
            }
            db.save_sources(sources.clone()).await.map_err(|_| IdeError::invalid("Could not save the data source"))?;
            db.set_password(&source.id, Some(secret), save_secret)
                .await
                .map_err(|_| IdeError::invalid("Could not store the password"))?;
            let saved = save_secret && db.password_stored_for_session(&source);
            if saved {
                sources = db.sources()?;
                let entry = sources
                    .iter_mut()
                    .find(|s| **s == source)
                    .ok_or_else(|| IdeError::invalid("The source changed. Refresh data sources."))?;
                entry.save_password = true;
                db.save_sources(sources.clone())
                    .await
                    .map_err(|_| IdeError::invalid("Could not enable saved password"))?;
            }
            project.sink.emit(ide_core::IdeEvent::DbSourcesChanged);
            Ok(Some((sources, source.id, save_secret && !saved)))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if generation != this.generation || attempt != this.form_id {
                    return;
                }
                let Some(form) = this.form.as_mut() else { return };
                form.busy = false;
                form.saving = false;
                match result {
                    Err(e) => form.status = Some(e.message),
                    Ok(None) => form.status = Some("Connection successful".into()),
                    Ok(Some((sources, id, session_only))) => {
                        this.form = None;
                        this.sources = sources;
                        this.error = session_only
                            .then(|| "Password store unavailable. Password kept for this session only.".to_owned());
                        this.connected.remove(&id);
                        this.schemas.remove(&id);
                        this.tables.retain(|(src, _), _| src != &id);
                        this.expanded.remove(&Node::Source(id.clone()));
                        this.selected = Some(Node::Source(id.clone()));
                        this.toggle(Node::Source(id), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn show_network(&mut self, edit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let prev = if edit { self.selected_source().and_then(|id| self.source(&id).cloned()) } else { None };
        self.form = Some(Form::new(prev, window, cx));
        self.form_id += 1;
        cx.notify();
    }

    /// What the form says about its last test.
    pub fn form_status(&self) -> Option<&str> {
        self.form.as_ref()?.status.as_deref()
    }

    pub(super) fn network_form(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let (driver, port) = match form.draft.driver {
            DbDriver::Postgres => ("PostgreSQL", "Port (5432)"),
            DbDriver::SqlServer => ("SQL Server", "Port (1433)"),
            DbDriver::Mongodb => ("MongoDB", "Port (27017)"),
            _ => ("MySQL", "Port (3306)"),
        };
        let mut body = div().id("db-network-form").size_full().overflow_y_scroll().p_2().child(
            Button::new("db-driver")
                .debug_selector(|| "db-driver".into())
                .small()
                .label(format!("Driver · {driver}  ↻"))
                .disabled(form.busy)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(f) = this.form.as_mut() {
                        f.draft.driver = match f.draft.driver {
                            DbDriver::Postgres => DbDriver::Mysql,
                            DbDriver::Mysql => DbDriver::SqlServer,
                            DbDriver::SqlServer => DbDriver::Mongodb,
                            _ => DbDriver::Postgres,
                        };
                        f.status = None;
                        cx.notify();
                    }
                })),
        );
        let mongo = form.draft.driver == DbDriver::Mongodb;
        let windows = form.draft.auth == DbAuth::Windows && form.draft.driver == DbDriver::SqlServer;
        // Only a Windows machine can sign in with the account it runs as; a source that asks for it keeps the choice.
        if form.draft.driver == DbDriver::SqlServer && (cfg!(windows) || windows) {
            let auth = if windows { "Windows credentials" } else { "User & Password" };
            body = body.child(
                div().mt_1().child(
                    Button::new("db-auth")
                        .debug_selector(|| "db-auth".into())
                        .small()
                        .label(format!("{} · {}  ↻", locale::text("Authentication"), locale::text(auth)))
                        .disabled(form.busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(f) = this.form.as_mut() {
                                f.draft.auth = match f.draft.auth {
                                    DbAuth::Windows => DbAuth::UserPassword,
                                    DbAuth::UserPassword => DbAuth::Windows,
                                };
                                f.status = None;
                                cx.notify();
                            }
                        })),
                ),
            );
        }
        for (i, label) in [
            "Name",
            if mongo { "Host or mongodb:// URL" } else { "Host" },
            port,
            "Database",
            if mongo { "User (optional)" } else { "User" },
            "Password (enter again when editing)",
            "TLS root CA file (optional)",
        ]
        .into_iter()
        .enumerate()
        {
            if windows && matches!(i, 4 | 5) {
                continue;
            }
            let field = div().debug_selector(move || format!("db-field-{i}"));
            body = body
                .child(div().mt_1().child(label))
                .child(field.child(Input::new(&form.fields[i]).small().disabled(form.busy)));
        }
        let tls = match form.draft.ssl {
            DbSslMode::VerifyFull => "Verify identity",
            DbSslMode::Disable => "Off",
            DbSslMode::Require => "Require",
            DbSslMode::Prefer => "Prefer",
            DbSslMode::VerifyCa => "Verify CA",
        };
        body.child(
            div().mt_2().child(
                Button::new("db-tls")
                    .debug_selector(|| "db-tls".into())
                    .small()
                    .label(format!("TLS · {tls}  ↻"))
                    .disabled(form.busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(f) = this.form.as_mut() {
                            f.draft.ssl = match f.draft.ssl {
                                // MongoDB's driver has no mode that checks the CA alone.
                                DbSslMode::VerifyFull if mongo => DbSslMode::Require,
                                DbSslMode::VerifyFull => DbSslMode::VerifyCa,
                                DbSslMode::VerifyCa => DbSslMode::Require,
                                DbSslMode::Require => DbSslMode::Disable,
                                _ => DbSslMode::VerifyFull,
                            };
                            f.status = None;
                            cx.notify()
                        }
                    })),
            ),
        )
        .child(
            div().my_1().child(
                gpui_kit::component::checkbox::Checkbox::new("db-store")
                    .debug_selector(|| "db-store".into())
                    .disabled(form.busy)
                    .checked(form.draft.save_password)
                    .label(crate::app::locale::text("Save in password store"))
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        if let Some(f) = this.form.as_mut() {
                            f.draft.save_password = *on;
                            cx.notify()
                        }
                    })),
            ),
        )
        .when_some(form.status.clone(), |d, s| d.child(div().py_1().child(s)))
        .child(
            div()
                .flex()
                .gap_1()
                .child(
                    Button::new("db-test")
                        .small()
                        .disabled(form.busy)
                        .label("Test")
                        .on_click(cx.listener(|this, _, _, cx| this.check_source(false, cx))),
                )
                .child(
                    Button::new("db-save")
                        .debug_selector(|| "db-save".into())
                        .small()
                        .primary()
                        .disabled(form.busy)
                        .label("Test & Save")
                        .on_click(cx.listener(|this, _, _, cx| this.check_source(true, cx))),
                )
                .child(Button::new("db-cancel").small().ghost().disabled(form.saving).label("Cancel").on_click(
                    cx.listener(|this, _, _, cx| {
                        this.form = None;
                        this.form_id += 1;
                        cx.notify()
                    }),
                )),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_mongodb_url_is_kept_without_its_password() {
        let read = |url: &str| {
            let source = DataSource { driver: DbDriver::Mongodb, host: url.into(), ..Default::default() };
            let s = mongo_url(DataSource { ssl: DbSslMode::Disable, ..source }).unwrap();
            assert!(s.url_only && s.host.is_empty());
            (s.url, s.name, s.ssl)
        };
        let url = "mongodb+srv://ann:p%40ss@cluster.example/shop?retryWrites=true";
        let kept = "mongodb+srv://ann@cluster.example/shop?retryWrites=true";
        assert_eq!(read(url), (kept.into(), "cluster.example".into(), DbSslMode::VerifyFull));
        assert_eq!(password_in(url).as_deref(), Some("p@ss"));
        assert_eq!(password_in("mongodb+srv://ann:<db_password>@cluster.example"), None);
        let plain = "mongodb://a:27018,b:27019/?replicaSet=rs0";
        assert_eq!(read(plain), (plain.into(), "a:27018,b:27019".into(), DbSslMode::Disable));
        assert_eq!(read("mongodb://a/?tls=true&tlsInsecure=true").2, DbSslMode::Require);
        assert_eq!(read("mongodb://a?tls=true").2, DbSslMode::VerifyFull);
        let other = DataSource { driver: DbDriver::Mongodb, host: "postgres://a".into(), ..Default::default() };
        assert!(mongo_url(other).is_err());
    }
}
