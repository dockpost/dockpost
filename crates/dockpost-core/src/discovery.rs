use std::time::Duration;

use dockpost_addon::{AccountEntry, Discovery, MailServers, SignIn};
use dockpost_jmap::Session;
use serde::Serialize;
use url::Url;

use crate::autoconfig::{self, Found};
use crate::http::{HttpRequest, HttpResponse, Method, Transport};
use crate::{Core, Error, MAX_REDIRECTS, connections, ensure_secure, oauth, server_url};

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
    /// Its servers for calendars and tasks, and for contacts. Without mail, `server` is one of
    /// them.
    pub caldav: Option<String>,
    pub carddav: Option<String>,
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

/// The servers for calendars and tasks, and for contacts.
#[derive(Debug, Default)]
pub(crate) struct Dav {
    pub(crate) caldav: Option<Url>,
    pub(crate) carddav: Option<Url>,
}

impl Dav {
    fn listed(entry: &MailServers) -> Self {
        let url = |url: &Option<String>| Url::parse(url.as_deref()?).ok();
        Self {
            caldav: url(&entry.caldav),
            carddav: url(&entry.carddav),
        }
    }

    /// Each as the service an account keeps it under.
    pub(crate) fn services(self) -> impl Iterator<Item = (String, Url)> {
        [("caldav", self.caldav), ("carddav", self.carddav)]
            .into_iter()
            .filter_map(|(service, url)| Some((service.to_owned(), url?)))
    }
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
            return self.discover_servers(address, "", "").await;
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
    /// sending; if it is empty, a likely one is looked for next to `server`. `dav` is the one for
    /// calendars and contacts, which may be the only one.
    pub async fn discover_servers(
        &self,
        server: &str,
        smtp: &str,
        dav: &str,
    ) -> Result<Vec<Service>, Error> {
        let (server, smtp, dav) = (server.trim(), smtp.trim(), dav.trim());
        if server.is_empty() && !dav.is_empty() {
            let found = self.dav_at(dav).await?;
            return Ok(self.mail_services(None, found));
        }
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
        let Some(servers) = servers else {
            return Ok(Vec::new());
        };
        let found = if dav.is_empty() {
            let host = servers.imap.host_str().unwrap_or_default();
            let domain = host.strip_prefix("imap.").or(host.strip_prefix("mail."));
            let hosts = [domain, Some(host)].into_iter().flatten();
            Box::pin(self.find_dav(domain, &hosts.map(str::to_owned).collect::<Vec<_>>())).await
        } else {
            self.dav_at(dav).await?
        };
        Ok(self.mail_services(Some(servers), found))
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
        if let Some(entry) = self.listed(&domain)
            && let Some(found) = Found::new(&entry.imap, &entry.smtp)
        {
            return self.mail_services(Some(found), Dav::listed(&entry));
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
        let (found, mut dav) = tokio::join!(
            prefer(published, self.answering(&receiving, &sending)),
            Box::pin(self.find_dav(Some(&domain), std::slice::from_ref(&domain))),
        );
        if let Some(host) = found.as_ref().and_then(|f| f.imap.host_str()) {
            let beside = Box::pin(self.find_dav(None, &[host.to_owned()])).await;
            dav = Dav {
                caldav: dav.caldav.or(beside.caldav),
                carddav: dav.carddav.or(beside.carddav),
            };
        }
        self.mail_services(found, dav)
    }

    /// What a provider's list says of `domain`.
    fn listed(&self, domain: &str) -> Option<MailServers> {
        self.providers().iter().find_map(|p| {
            let servers = &p.account.as_ref()?.servers;
            let serves =
                |s: &&MailServers| s.domains.iter().any(|d| d.eq_ignore_ascii_case(domain));
            servers.iter().find(serves).cloned()
        })
    }

    /// The DAV servers for an address at `domain`, for an account added before its provider
    /// could use them.
    pub(crate) async fn dav_for(&self, domain: &str, imap: Option<&str>) -> Dav {
        let Some(domain) = ascii_host(domain) else {
            return Dav::default();
        };
        if let Some(entry) = self.listed(&domain) {
            return Dav::listed(&entry);
        }
        let hosts = [Some(domain.clone()), imap.map(str::to_owned)];
        let hosts: Vec<String> = hosts.into_iter().flatten().collect();
        self.find_dav(Some(&domain), &hosts).await
    }

    /// The services an installed provider of mail servers can use: CalDAV and CardDAV.
    fn dav_wanted(&self) -> (bool, bool) {
        let providers = self.providers();
        let serves = |contracts: &[&str]| {
            (providers.iter().filter(|p| p.speaks_mail()))
                .any(|p| p.provides.iter().any(|c| contracts.contains(&c.as_str())))
        };
        (
            serves(&["calendar.store", "tasks.store"]),
            serves(&["contacts.store"]),
        )
    }

    /// Looks for DAV servers at `hosts` and at the usual ones of `domain`, without credentials
    /// (RFC 6764). No DNS records are asked: anyone on the network could answer those.
    async fn find_dav(&self, domain: Option<&str>, hosts: &[String]) -> Dav {
        let find = async |service: &str, wanted: bool| {
            if !wanted {
                return None;
            }
            let usual = domain.map(|d| format!("{service}.{d}"));
            let urls = hosts.iter().cloned().chain(usual).filter_map(|host| {
                Url::parse(&format!("https://{host}/.well-known/{service}")).ok()
            });
            self.first_dav(urls.collect()).await
        };
        let (caldav, carddav) = self.dav_wanted();
        let (caldav, carddav) = tokio::join!(find("caldav", caldav), find("carddav", carddav));
        Dav { caldav, carddav }
    }

    /// The DAV servers behind what the user typed: a URL as it is, or a host.
    async fn dav_at(&self, typed: &str) -> Result<Dav, Error> {
        let url = server_url(typed)?;
        let find = async |service: &str, wanted: bool| {
            if !wanted {
                return None;
            }
            let known = url.join(&format!("/.well-known/{service}")).ok();
            let exact = (url.path() != "/").then(|| url.clone());
            self.first_dav(exact.into_iter().chain(known).collect())
                .await
        };
        let (caldav, carddav) = self.dav_wanted();
        let (caldav, carddav) = tokio::join!(
            Box::pin(find("caldav", caldav)),
            Box::pin(find("carddav", carddav))
        );
        Ok(Dav { caldav, carddav })
    }

    /// The first of these that serves DAV, where the redirects from it end; all are asked at once.
    async fn first_dav(&self, urls: Vec<Url>) -> Option<Url> {
        let mut urls = urls.into_iter().map(|url| self.serves_dav(url));
        let (first, second, third) = (urls.next(), urls.next(), urls.next());
        let ask = async |asked: Option<_>| match asked {
            Some(asked) => tokio::time::timeout(PATIENCE, asked).await.ok().flatten(),
            None => None,
        };
        prefer(ask(first), prefer(ask(second), ask(third))).await
    }

    /// Asks as a DAV client does; a server that wants credentials, or answers, is one. A
    /// redirect may lead to another host: the one asked says so over a verified connection.
    async fn serves_dav(&self, mut url: Url) -> Option<Url> {
        for _ in 0..=MAX_REDIRECTS {
            let request = HttpRequest {
                method: Method::Other("PROPFIND".to_owned()),
                headers: vec![("depth".to_owned(), "0".to_owned())],
                ..get(url.clone())
            };
            let response = self.http.send(request).await.ok()?;
            match response.status {
                207 | 401 => return Some(url),
                301 | 302 | 303 | 307 | 308 => url = url.join(&response.location?).ok()?,
                _ => return None,
            }
            ensure_secure(&url).ok()?;
        }
        None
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

    /// These servers for each provider that speaks IMAP and SMTP. Without mail, a server for
    /// calendars or contacts makes an account too.
    fn mail_services(&self, found: Option<Found>, dav: Dav) -> Vec<Service> {
        let text = |url: &Option<Url>| url.as_ref().map(Url::to_string);
        let (caldav, carddav) = (text(&dav.caldav), text(&dav.carddav));
        let imap = found.as_ref().map(|f| f.imap.to_string());
        let Some(server) = imap.or(caldav.clone()).or(carddav.clone()) else {
            return Vec::new();
        };
        self.providers()
            .iter()
            .filter_map(|p| Some((p, p.account.as_ref()?)))
            .filter(|(_, entry)| entry.discovery.contains(&Discovery::MailServers))
            .map(|(provider, entry)| Service {
                smtp: found.as_ref().map(|f| f.smtp.to_string()),
                username: found.as_ref().and_then(|f| f.username.clone()),
                caldav: caldav.clone(),
                carddav: carddav.clone(),
                ..service(&provider.id, entry, server.clone())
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
        caldav: None,
        carddav: None,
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
