//! Context descriptors of deployed applications.

use super::{escape, invalid};
use ide_core::IdeResult;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, Writer};
use std::fs;
use std::io::Read;
use std::path::Path;

pub fn context_name(context: &str) -> IdeResult<String> {
    if context.is_empty() || context == "/" {
        return Ok("ROOT".into());
    }
    if !context.starts_with('/')
        || context.ends_with('/')
        || context[1..].split('/').any(|p| {
            p.is_empty() || p == "." || p == ".." || !p.chars().all(|c| c.is_alphanumeric() || "-_".contains(c))
        })
    {
        return Err(invalid("Context path must start with / and contain only letters, digits, /, - or _"));
    }
    Ok(context[1..].replace('/', "#"))
}

pub fn context_xml(doc_base: &Path, reload: bool) -> String {
    format!("<Context docBase=\"{}\" reloadable=\"{reload}\" />\n", escape(&doc_base.to_string_lossy()))
}

/// The web app's own `META-INF/context.xml`, from an exploded directory or a WAR.
fn app_context_xml(doc_base: &Path) -> Option<String> {
    if doc_base.is_dir() {
        return fs::read_to_string(doc_base.join("META-INF/context.xml")).ok();
    }
    let mut zip = zip::ZipArchive::new(fs::File::open(doc_base).ok()?).ok()?;
    let mut text = String::new();
    zip.by_name("META-INF/context.xml").ok()?.read_to_string(&mut text).ok()?;
    Some(text)
}

/// The context descriptor for `conf/Catalina/localhost`. Tomcat ignores the app's
/// `META-INF/context.xml` once a descriptor exists there, so its content (`<Resource>`,
/// `<Environment>`, `<Valve>`…) is carried over, with `docBase` and `reloadable` set by the IDE.
pub fn deployed_context_xml(doc_base: &Path, reload: bool) -> String {
    let Some(app) = app_context_xml(doc_base) else { return context_xml(doc_base, reload) };
    merge_context_xml(&app, doc_base, reload).unwrap_or_else(|e| {
        tracing::warn!("ignoring the web app's META-INF/context.xml: {e}");
        context_xml(doc_base, reload)
    })
}

pub fn deployed_context_xml_with_descriptor(
    doc_base: &Path,
    custom_descriptor: Option<&Path>,
    reload: bool,
) -> IdeResult<String> {
    let Some(custom) = custom_descriptor else {
        return Ok(deployed_context_xml(doc_base, reload));
    };
    let text = fs::read_to_string(custom)
        .map_err(|e| invalid(format!("Cannot read context descriptor {}: {e}", custom.display())))?;
    merge_context_xml(&text, doc_base, reload)
        .map_err(|e| invalid(format!("Invalid context descriptor {}: {e}", custom.display())))
}

fn merge_context_xml(app: &str, doc_base: &Path, reload: bool) -> IdeResult<String> {
    let mut reader = Reader::from_str(app);
    let mut writer = Writer::new(Vec::new());
    let mut root = false;
    loop {
        let event = reader.read_event().map_err(invalid)?;
        let event = match event {
            Event::Eof => break,
            Event::Start(ref tag) | Event::Empty(ref tag) if !root => {
                if tag.name().as_ref() != "Context" {
                    return Err(invalid("the root element is not <Context>"));
                }
                root = true;
                let mut new = BytesStart::new("Context");
                for a in tag.attributes() {
                    let a = a.map_err(invalid)?;
                    if !matches!(a.key.as_ref(), "docBase" | "reloadable" | "path") {
                        new.push_attribute(a);
                    }
                }
                new.push_attribute(("docBase", doc_base.to_string_lossy().as_ref()));
                new.push_attribute(("reloadable", if reload { "true" } else { "false" }));
                if matches!(event, Event::Empty(_)) { Event::Empty(new) } else { Event::Start(new) }
            }
            e => e,
        };
        writer.write_event(event).map_err(invalid)?;
    }
    if !root {
        return Err(invalid("no <Context> element"));
    }
    String::from_utf8(writer.into_inner()).map_err(invalid)
}

/// Match the normalization performed by Tomcat's StandardContext.setPath.
pub(super) fn inline_context_path(path: &str) -> String {
    let path = path.strip_suffix('/').unwrap_or(path);
    if path.is_empty() || path.starts_with('/') { path.into() } else { format!("/{path}") }
}

/// The URL path Tomcat gives the descriptor `<name>.xml`, where `ROOT` is the root context.
pub(super) fn descriptor_context_path(name: &str) -> String {
    if name == "ROOT" { String::new() } else { format!("/{}", name.replace('#', "/")) }
}
