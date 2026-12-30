//! The file in which a domain tells mail clients its servers: Thunderbird's `config-v1.1.xml`.

use quick_xml::Reader;
use quick_xml::events::Event;
use url::Url;

use crate::connections;

/// The servers for an address, and the username they want if it is known.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) imap: Url,
    pub(crate) smtp: Url,
    pub(crate) username: Option<String>,
}

impl Found {
    pub(crate) fn new(imap: &str, smtp: &str) -> Option<Self> {
        Some(Self {
            imap: connections::url("imap", imap).ok()?,
            smtp: connections::url("smtp", smtp).ok()?,
            username: None,
        })
    }
}

/// One server as the file describes it.
#[derive(Default)]
struct Server {
    kind: String,
    host: String,
    port: String,
    socket: String,
    username: String,
}

/// The servers with encryption that the file names for `address`; TLS from the start is
/// preferred. `None` if it names none or is no such file.
pub(crate) fn parse(xml: &str, address: &str) -> Option<Found> {
    let servers = servers(xml)?;
    let best = |kind: &str| {
        ["SSL", "STARTTLS"].iter().find_map(|socket| {
            let server = servers
                .iter()
                .find(|s| s.kind == kind && s.socket.eq_ignore_ascii_case(socket))?;
            let tls = if *socket == "SSL" { "s" } else { "" };
            let url = format!("{kind}{tls}://{}:{}", server.host, server.port);
            Some((server, connections::url(kind, &url).ok()?))
        })
    };
    let ((server, imap), (_, smtp)) = (best("imap")?, best("smtp")?);
    let (local, domain) = address.rsplit_once('@')?;
    let username = server
        .username
        .replace("%EMAILADDRESS%", address)
        .replace("%EMAILLOCALPART%", local)
        .replace("%EMAILDOMAIN%", domain);
    let known = !username.is_empty() && !username.contains('%');
    Some(Found {
        imap,
        smtp,
        username: known.then_some(username),
    })
}

fn servers(xml: &str) -> Option<Vec<Server>> {
    let mut reader = Reader::from_str(xml);
    let mut servers = Vec::new();
    let mut server: Option<Server> = None;
    let mut field = String::new();
    loop {
        match reader.read_event().ok()? {
            Event::Start(tag) => {
                field = tag.name().as_ref().to_owned();
                if matches!(field.as_str(), "incomingServer" | "outgoingServer") {
                    let kind = tag.try_get_attribute("type").ok()??;
                    server = Some(Server {
                        kind: kind.value.to_ascii_lowercase(),
                        ..Server::default()
                    });
                }
            }
            Event::Text(text) => {
                let Some(server) = &mut server else { continue };
                let value = match field.as_str() {
                    "hostname" => &mut server.host,
                    "port" => &mut server.port,
                    "socketType" => &mut server.socket,
                    "username" => &mut server.username,
                    _ => continue,
                };
                value.push_str(text.trim());
            }
            Event::End(tag) => {
                field.clear();
                if matches!(tag.name().as_ref(), "incomingServer" | "outgoingServer") {
                    servers.extend(server.take());
                }
            }
            Event::Eof => return Some(servers),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"<?xml version="1.0"?>
<clientConfig version="1.1"><emailProvider id="example.com">
  <incomingServer type="pop3"><hostname>pop.example.com</hostname><port>995</port>
    <socketType>SSL</socketType></incomingServer>
  <incomingServer type="imap"><hostname>plain.example.com</hostname><port>143</port>
    <socketType>plain</socketType></incomingServer>
  <incomingServer type="imap"><hostname>start.example.com</hostname><port>143</port>
    <socketType>STARTTLS</socketType></incomingServer>
  <incomingServer type="imap">
    <hostname>imap.example.com</hostname>
    <port>993</port>
    <socketType>SSL</socketType>
    <username>%EMAILLOCALPART%</username>
  </incomingServer>
  <outgoingServer type="smtp"><hostname>smtp.example.com</hostname><port>587</port>
    <socketType>STARTTLS</socketType></outgoingServer>
</emailProvider></clientConfig>"#;

    #[test]
    fn reads_the_encrypted_servers_and_the_username() {
        let found = parse(FILE, "jane@example.com").unwrap();

        assert_eq!(found.imap.as_str(), "imaps://imap.example.com:993");
        assert_eq!(found.smtp.as_str(), "smtp://smtp.example.com:587");
        assert_eq!(found.username.as_deref(), Some("jane"));
    }

    #[test]
    fn takes_nothing_from_anything_else() {
        for text in [
            "",
            "<html><body><p>Welcome</body></html>",
            &FILE.replace("STARTTLS", "plain"),
            &FILE.replace("smtp.example.com", "smtp.example.com/x?y="),
            &FILE[..FILE.len() / 2],
        ] {
            assert_eq!(parse(text, "jane@example.com"), None, "{text}");
        }
    }
}
