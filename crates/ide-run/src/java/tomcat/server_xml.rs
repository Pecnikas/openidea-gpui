//! Ports and contexts in `server.xml` and `catalina.properties`.

use super::invalid;
use crate::java::tomcat::context::inline_context_path;
use ide_core::IdeResult;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, Writer};
use std::net::TcpListener;

pub fn free_port() -> IdeResult<u16> {
    Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TomcatPorts {
    pub http: u16,
    pub https: Option<u16>,
    pub ajp: Option<u16>,
    pub shutdown: u16,
}

pub fn patch_server_xml(xml: &str, http: u16, shutdown: u16, secret: &str) -> IdeResult<String> {
    patch_server_xml_with_ports(xml, TomcatPorts { http, https: None, ajp: None, shutdown }, secret)
}

pub fn patch_server_xml_with_ports(xml: &str, ports: TomcatPorts, secret: &str) -> IdeResult<String> {
    let mut reader = Reader::from_str(xml);
    let mut writer = Writer::new(Vec::new());
    let mut http_found = false;
    let mut https_found = false;
    let mut ajp_found = false;
    loop {
        let event = reader.read_event().map_err(invalid)?;
        if matches!(event, Event::Eof) {
            break;
        }
        let event = match event {
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                let name = tag.name().as_ref().to_owned();
                let mut attrs: Vec<(String, String)> = tag
                    .attributes()
                    .map(|a| {
                        let a = a.map_err(invalid)?;
                        Ok((
                            a.key.as_ref().to_owned(),
                            a.normalized_value(quick_xml::XmlVersion::Implicit1_0).map_err(invalid)?.into_owned(),
                        ))
                    })
                    .collect::<IdeResult<_>>()?;
                let (protocol, ssl, ajp) = {
                    let attr_val =
                        |k: &str| attrs.iter().find(|(key, _)| key.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str());
                    let protocol = attr_val("protocol").unwrap_or_default().to_owned();
                    let ssl = attr_val("SSLEnabled").is_some_and(|v| v.eq_ignore_ascii_case("true"))
                        || attr_val("scheme").is_some_and(|v| v.eq_ignore_ascii_case("https"))
                        || attr_val("secure").is_some_and(|v| v.eq_ignore_ascii_case("true"));
                    let ajp = protocol.to_ascii_uppercase().contains("AJP");
                    (protocol, ssl, ajp)
                };
                let mut set = |key: &str, value: String| {
                    attrs.retain(|(k, _)| k != key);
                    attrs.push((key.into(), value));
                };
                match name.as_str() {
                    "Server" => {
                        set("port", ports.shutdown.to_string());
                        set("address", "127.0.0.1".into());
                        set("shutdown", secret.into());
                    }
                    "Connector" => {
                        if ssl && !https_found {
                            let p = ports.https.map_or_else(free_port, Ok)?;
                            set("port", p.to_string());
                            https_found = true;
                        } else if ajp && !ajp_found {
                            let p = ports.ajp.map_or_else(free_port, Ok)?;
                            set("port", p.to_string());
                            ajp_found = true;
                        } else if !ssl
                            && !ajp
                            && !http_found
                            && (protocol.is_empty() || protocol.contains("HTTP") || protocol.contains("Http"))
                        {
                            set("port", ports.http.to_string());
                            http_found = true;
                            if let Some(https_port) = ports.https {
                                set("redirectPort", https_port.to_string());
                            }
                        } else {
                            set("port", free_port()?.to_string());
                        }
                    }
                    "Engine" => set("name", "Catalina".into()),
                    "Host" => {
                        set("name", "localhost".into());
                        set("appBase", "webapps".into());
                        set("autoDeploy", "true".into());
                        set("deployOnStartup", "true".into());
                    }
                    _ => {}
                }
                let mut new = BytesStart::new(name);
                for (k, v) in &attrs {
                    new.push_attribute((k.as_str(), v.as_str()));
                }
                if matches!(event, Event::Empty(_)) { Event::Empty(new) } else { Event::Start(new) }
            }
            e => e.into_owned(),
        };
        writer.write_event(event).map_err(invalid)?;
    }
    if !http_found {
        return Err(invalid("Tomcat server.xml has no HTTP connector"));
    }
    if ports.https.is_some() && !https_found {
        return Err(invalid("Tomcat server.xml has no HTTPS connector"));
    }
    if ports.ajp.is_some() && !ajp_found {
        return Err(invalid("Tomcat server.xml has no AJP connector"));
    }
    String::from_utf8(writer.into_inner()).map_err(invalid)
}

pub(super) enum InlineContexts<'a> {
    StripAll,
    StripConflicting(&'a std::collections::HashSet<String>),
}

pub(super) fn strip_inline_contexts(xml: &str, contexts: InlineContexts<'_>) -> IdeResult<String> {
    let mut reader = Reader::from_str(xml);
    let mut writer = Writer::new(Vec::new());
    let mut host_elements = Vec::new();
    loop {
        let event = reader.read_event().map_err(invalid)?;
        if let Event::Start(tag) | Event::Empty(tag) = &event
            && host_elements.last() == Some(&true)
            && tag.name().as_ref() == "Context"
        {
            let strip = match contexts {
                InlineContexts::StripAll => true,
                InlineContexts::StripConflicting(deployed) => {
                    let path = tag
                        .try_get_attribute("path")
                        .map_err(invalid)?
                        .map(|attr| {
                            attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                .map(|value| inline_context_path(&value))
                        })
                        .transpose()
                        .map_err(invalid)?
                        .unwrap_or_default();
                    deployed.contains(&path)
                }
            };
            if strip {
                if matches!(event, Event::Start(_)) {
                    reader.read_to_end(tag.name()).map_err(invalid)?;
                }
                continue;
            }
        }
        match &event {
            Event::Eof => break,
            Event::Start(tag) => host_elements.push(tag.name().as_ref() == "Host"),
            Event::End(_) => {
                host_elements.pop();
            }
            _ => {}
        }
        writer.write_event(event).map_err(invalid)?;
    }
    String::from_utf8(writer.into_inner()).map_err(invalid)
}

pub(super) fn parse_optional_port(
    params: &std::collections::BTreeMap<String, String>,
    key: &str,
    label: &str,
) -> IdeResult<Option<u16>> {
    let Some(raw) = params.get(key).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let port: u16 = raw.parse().map_err(|_| invalid(format!("{label} must be between 1 and 65535")))?;
    if port == 0 {
        return Err(invalid(format!("{label} must be between 1 and 65535")));
    }
    Ok(Some(port))
}

pub fn patch_catalina_properties(props: &str, extra_jars: &[String]) -> String {
    if extra_jars.is_empty() {
        return props.to_owned();
    }
    let suffix: String = extra_jars.iter().map(|j| format!(",\"{}\"", j.replace('\\', "/"))).collect();
    let mut patched = false;
    let mut lines: Vec<String> = props
        .lines()
        .map(|l| {
            if l.trim_start().starts_with("common.loader=") && !l.ends_with('\\') {
                patched = true;
                format!("{l}{suffix}")
            } else {
                l.to_owned()
            }
        })
        .collect();
    if !patched {
        lines.push(format!("common.loader=\"${{catalina.base}}/lib\",\"${{catalina.base}}/lib/*.jar\",\"${{catalina.home}}/lib\",\"${{catalina.home}}/lib/*.jar\"{suffix}"));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}
