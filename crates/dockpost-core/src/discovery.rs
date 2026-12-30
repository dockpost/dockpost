use std::time::Duration;

use dockpost_addon::{AccountEntry, Discovery, SignIn};
use dockpost_jmap::Session;
use serde::Serialize;
use url::Url;

use crate::autoconfig::{self, Found};
use crate::http::{HttpRequest, HttpResponse, Method, Transport};
use crate::{Core, Error, MAX_REDIRECTS, connections, oauth, server_url};

/// How long to wait for a web server that may not exist.
const PATIENCE: Duration = Duration::from_secs(10);

/// A server a provider can serve for an address, and the ways to sign in to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Service {
    pub provider: String,
    pub server: String,
    /// The server for sending, where `server` speaks IMAP and only receives.
    pub smtp: Option<String>,
    /// The username the server wants, where it is known.
    pub username: Option<String>,
    pub sign_in: Vec<SignIn>,
    /// Browser sign-in may need an identity provider from the user: the provider names none.
    pub ask_identity_provider: bool,
}

/// An installed provider that accounts can be set up with, and its sign-in flows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountProvider {
    pub id: String,
    pub sign_in: Vec<SignIn>,
    pub ask_identity_provider: bool,
    /// It speaks IMAP and SMTP, so an account takes two servers.
    pub mail_servers: bool,
}

impl<T: Transport> Core<T> {
    /// The providers to pick from when discovery finds nothing.
    pub fn account_providers(&self) -> Vec<AccountProvider> {
        self.providers()
            .iter()
            .filter_map(|p| {
                let entry = p.account.as_ref()?;
                Some(AccountProvider {
                    id: p.id.clone(),
                    sign_in: entry.sign_in.clone(),
                    ask_identity_provider: entry.oauth.is_none(),
                    mail_servers: entry.discovery.contains(&Discovery::MailServers),
                })
            })
            .collect()
    }

    /// The servers the installed providers find for `address`: an email address, whose
    /// domain and its usual mail hosts are tried, or a server's own address.
    pub async fn discover(&self, address: &str) -> Result<Vec<Service>, Error> {
        let Some((_, domain)) = address.trim().rsplit_once('@') else {
            return self.discover_servers(address, "").await;
        };
        let known = self.known_domain(address);
        if !known.is_empty() {
            return Ok(known);
        }
        let hosts = ["", "mail.", "jmap."].map(|prefix| format!("{prefix}{domain}"));
        let urls = hosts.iter().filter_map(|host| jmap_url(host).ok());
        let jmap = async {
            let found = self.find_jmap(urls.collect()).await;
            (!found.is_empty()).then_some(found)
        };
        // JMAP comes first: it does more with less.
        let mail = async { Some(self.find_mail_servers(address.trim(), domain).await) };
        Ok(prefer(Box::pin(jmap), Box::pin(mail))
            .await
            .unwrap_or_default())
    }

    /// The same for servers the user names: a host name or a URL. `smtp` is the one for
    /// sending; if it is empty, a likely one is looked for next to `server`.
    pub async fn discover_servers(&self, server: &str, smtp: &str) -> Result<Vec<Service>, Error> {
        let (server, smtp) = (server.trim(), smtp.trim());
        if smtp.is_empty() && !server.starts_with("imap:") && !server.starts_with("imaps:") {
            let found = self.find_jmap(vec![jmap_url(server)?]).await;
            if !found.is_empty() {
                return Ok(found);
            }
        }
        let sending = match (smtp, ascii_host(server)) {
            ("", Some(host)) => match host.strip_prefix("imap.") {
                Some(domain) => vec![format!("smtp.{domain}"), host],
                None => vec![host],
            },
            _ => vec![smtp.to_owned()],
        };
        let servers = self.answering(&[server.to_owned()], &sending).await;
        Ok(self.mail_services(servers))
    }

    /// The first of these URLs that serves JMAP, for each provider that speaks it.
    async fn find_jmap(&self, urls: Vec<Url>) -> Vec<Service> {
        let providers = self.providers();
        let jmap: Vec<_> = providers
            .iter()
            .filter_map(|p| Some((p, p.account.as_ref()?)))
            .filter(|(_, entry)| entry.discovery.contains(&Discovery::Jmap))
            .collect();
        if jmap.is_empty() {
            return Vec::new();
        }
        for url in urls {
            let serves = tokio::time::timeout(PATIENCE, self.serves_jmap(url.clone()));
            if !serves.await.unwrap_or(false) {
                continue;
            }
            let browser = self.offers_oauth(&url).await;
            return jmap
                .iter()
                .map(|(provider, entry)| Service {
                    sign_in: entry
                        .sign_in
                        .iter()
                        .copied()
                        .filter(|flow| *flow != SignIn::Browser || browser)
                        .collect(),
                    ..service(&provider.id, entry, url.to_string())
                })
                .collect();
        }
        Vec::new()
    }

    /// The IMAP and SMTP servers for an address: from a provider's list, from what its domain
    /// publishes, or at its usual hosts.
    async fn find_mail_servers(&self, address: &str, domain: &str) -> Vec<Service> {
        let speaks = |p: &AccountProvider| p.mail_servers;
        let Some(domain) = ascii_host(domain) else {
            return Vec::new();
        };
        if !self.account_providers().iter().any(speaks) {
            return Vec::new();
        }
        let listed = self.providers().iter().find_map(|p| {
            let servers = &p.account.as_ref()?.servers;
            let entry = servers
                .iter()
                .find(|s| s.domains.iter().any(|d| d.eq_ignore_ascii_case(&domain)))?;
            Found::new(&entry.imap, &entry.smtp)
        });
        if listed.is_some() {
            return self.mail_services(listed);
        }
        let published = [
            format!("https://autoconfig.{domain}/mail/config-v1.1.xml"),
            format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml"),
        ];
        let [first, second] = &published;
        let published = prefer(
            Box::pin(self.published(first, address)),
            Box::pin(self.published(second, address)),
        );
        let receiving = [format!("imap.{domain}"), format!("mail.{domain}")];
        let sending = [format!("smtp.{domain}"), format!("mail.{domain}")];
        self.mail_services(prefer(published, self.answering(&receiving, &sending)).await)
    }

    /// The servers a domain publishes for mail clients in the file at `url`.
    async fn published(&self, url: &str, address: &str) -> Option<Found> {
        let url = Url::parse(url).ok()?;
        let response = tokio::time::timeout(PATIENCE, self.follow(url))
            .await
            .ok()??;
        autoconfig::parse(&response.body, address)
    }

    /// Follows redirects to any host, but only over HTTPS: the first one vouches for the next.
    async fn follow(&self, mut url: Url) -> Option<HttpResponse> {
        for _ in 0..=MAX_REDIRECTS {
            let response = self.http.send(get(url.clone())).await.ok()?;
            match response.status {
                200 => return Some(response),
                301 | 302 | 303 | 307 | 308 => url = url.join(&response.location?).ok()?,
                _ => return None,
            }
            if url.scheme() != "https" {
                return None;
            }
        }
        None
    }

    /// The first servers that answer at these hosts, two at most, if there is one of each kind.
    async fn answering(&self, imap: &[String], smtp: &[String]) -> Option<Found> {
        let probe = async |service: &str, url: Option<Url>| {
            let url = url?;
            let answers = connections::answers(&*self.http, service, &url).await;
            answers.then_some(url)
        };
        let at = async |service: &str, host: Option<&String>| {
            let mut urls = candidates(service, host?).into_iter();
            prefer(probe(service, urls.next()), probe(service, urls.next())).await
        };
        let (imap, smtp) = tokio::join!(
            prefer(at("imap", imap.first()), at("imap", imap.get(1))),
            prefer(at("smtp", smtp.first()), at("smtp", smtp.get(1))),
        );
        Some(Found {
            imap: imap?,
            smtp: smtp?,
            username: None,
        })
    }

    /// These servers for each provider that speaks IMAP and SMTP.
    fn mail_services(&self, found: Option<Found>) -> Vec<Service> {
        let Some(found) = found else {
            return Vec::new();
        };
        self.providers()
            .iter()
            .filter_map(|p| Some((p, p.account.as_ref()?)))
            .filter(|(_, entry)| entry.discovery.contains(&Discovery::MailServers))
            .map(|(provider, entry)| Service {
                smtp: Some(found.smtp.to_string()),
                username: found.username.clone(),
                ..service(&provider.id, entry, found.imap.to_string())
            })
            .collect()
    }

    /// The providers that name the address's domain, at the server they name with it.
    fn known_domain(&self, address: &str) -> Vec<Service> {
        let Some((_, domain)) = address.trim().rsplit_once('@') else {
            return Vec::new();
        };
        self.providers()
            .iter()
            .filter_map(|p| Some((p, p.account.as_ref()?)))
            .filter(|(_, entry)| entry.discovery.contains(&Discovery::Domains))
            .filter(|(_, entry)| entry.domains.iter().any(|d| d.eq_ignore_ascii_case(domain)))
            .filter_map(|(provider, entry)| {
                Some(service(&provider.id, entry, entry.server.clone()?))
            })
            .collect()
    }

    /// Whether a JMAP session answers at `url` before sign-in: it asks for credentials, or
    /// offers an anonymous session. Redirects are followed within the origin only.
    async fn serves_jmap(&self, mut url: Url) -> bool {
        for _ in 0..=MAX_REDIRECTS {
            let Ok(response) = self.http.send(get(url.clone())).await else {
                return false;
            };
            match response.status {
                401 => return true,
                200 => return Session::parse(&response.body).is_ok(),
                301 | 302 | 303 | 307 | 308 => {
                    match response.location.and_then(|l| url.join(&l).ok()) {
                        Some(next) if next.origin() == url.origin() => url = next,
                        _ => return false,
                    }
                }
                _ => return false,
            }
        }
        false
    }

    async fn offers_oauth(&self, server: &Url) -> bool {
        match Url::parse(&server.origin().ascii_serialization()) {
            Ok(origin) => oauth::discover(&*self.http, &origin).await.is_ok(),
            Err(_) => false,
        }
    }
}

/// Where a JMAP server publishes its session (RFC 8620, section 2.2).
fn jmap_url(server: &str) -> Result<Url, Error> {
    let mut url = server_url(server)?;
    if url.path() == "/" {
        url.set_path("/.well-known/jmap");
    }
    Ok(url)
}

/// Tries both at once and takes what the first one finds, or else the second; waits for the
/// second only if the first finds nothing.
async fn prefer<T>(
    first: impl Future<Output = Option<T>>,
    second: impl Future<Output = Option<T>>,
) -> Option<T> {
    tokio::pin!(first, second);
    tokio::select! {
        found = &mut first => match found {
            Some(found) => Some(found),
            None => second.await,
        },
        other = &mut second => first.await.or(other),
    }
}

fn get(url: Url) -> HttpRequest {
    HttpRequest {
        method: Method::Get,
        url,
        authorization: None,
        headers: Vec::new(),
        body: None,
    }
}

fn service(provider: &str, entry: &AccountEntry, server: String) -> Service {
    Service {
        provider: provider.to_owned(),
        server,
        smtp: None,
        username: None,
        sign_in: entry.sign_in.clone(),
        ask_identity_provider: entry.oauth.is_none(),
    }
}

/// The host in what the user typed, in the form the DNS knows (`müller.example` too).
fn ascii_host(typed: &str) -> Option<String> {
    let (_, rest) = typed.split_once("://").unwrap_or(("", typed));
    let url = Url::parse(&format!("https://{rest}")).ok()?;
    url.host_str().map(str::to_owned)
}

/// Where a server for `service` may be: a URL as it is, a host first with TLS from the start,
/// then with STARTTLS.
fn candidates(service: &str, typed: &str) -> Vec<Url> {
    if typed.contains("://") {
        return connections::url(service, typed).into_iter().collect();
    }
    let Some(host) = ascii_host(typed) else {
        return Vec::new();
    };
    // Not from the parsed URL: that drops 443, HTTPS's own port.
    let port = typed.rsplit_once(':').map(|(_, port)| port);
    let port = port.filter(|p| p.parse::<u16>().is_ok());
    let port = port.map(|p| format!(":{p}")).unwrap_or_default();
    ["s", ""]
        .iter()
        .filter_map(|s| connections::url(service, &format!("{service}{s}://{host}{port}")).ok())
        .collect()
}
