//! Leaving a mailing list the way its messages offer (RFC 2369, RFC 8058). Nothing is asked
//! of the sender before the user says so.

use serde_json::{Value, json};
use url::{Host, Url, form_urlencoded};

use crate::http::{Body, HttpRequest, Method, Transport};
use crate::{Core, Error};
use dockpost_model::AccountId;

pub(crate) const HEADERS: [&str; 2] = ["List-Unsubscribe", "List-Unsubscribe-Post"];
const ONE_CLICK: &str = "List-Unsubscribe=One-Click";

/// How a message offers to leave its list, the easiest first.
#[derive(Debug, PartialEq, Eq)]
enum Way {
    /// One request does it.
    OneClick(Url),
    /// A page to open in the browser.
    Web(Url),
    /// A message to an address.
    Mail(Url),
}

/// Whether a message with these headers offers to leave its list.
pub(crate) fn offers(headers: &[(String, String)]) -> bool {
    Way::of(headers).is_some()
}

impl Way {
    fn of(headers: &[(String, String)]) -> Option<Self> {
        let value = |name: &str| {
            headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        value(HEADERS[0]).and_then(|list| Self::read(list, value(HEADERS[1])))
    }

    /// Reads the raw headers; `None` if they offer nothing usable.
    fn read(list: &str, post: Option<&str>) -> Option<Self> {
        let urls: Vec<Url> = list
            .split('<')
            .skip(1)
            .filter_map(|rest| rest.split_once('>'))
            // Long URLs are folded over several lines.
            .map(|(url, _)| url.split_whitespace().collect::<String>())
            .filter_map(|url| Url::parse(&url).ok())
            .collect();
        let one_click = post.is_some_and(|p| p.trim().eq_ignore_ascii_case(ONE_CLICK));
        // A public name only: a message must not send requests into the user's own network.
        let public =
            |url: &&Url| matches!(url.host(), Some(Host::Domain(host)) if host.contains('.'));
        let mut secure = urls.iter().filter(|u| u.scheme() == "https");
        if let Some(url) = secure.find(public).filter(|_| one_click) {
            return Some(Self::OneClick(url.clone()));
        }
        let first = |schemes: &[&str]| urls.iter().find(|u| schemes.contains(&u.scheme())).cloned();
        first(&["https", "http"])
            .map(Self::Web)
            .or_else(|| first(&["mailto"]).map(Self::Mail))
    }

    /// Whom it tells, for the question to the user.
    fn target(&self) -> String {
        match self {
            Self::OneClick(url) | Self::Web(url) => url.host_str().unwrap_or_default().to_owned(),
            Self::Mail(url) => mail_to(url),
        }
    }
}

/// `text` without its percent encoding. Unlike in a form, a `+` stands for itself.
fn decode(text: &str) -> String {
    let form = format!("v={}", text.replace('+', "%2B").replace('&', "%26"));
    form_urlencoded::parse(form.as_bytes())
        .next()
        .map_or_else(String::new, |(_, value)| value.into_owned())
}

fn mail_to(url: &Url) -> String {
    decode(url.path().split(',').next().unwrap_or_default())
}

/// The message a `mailto:` URL describes, to be checked and sent by the user.
fn message(url: &Url) -> Value {
    let field = |name: &str| {
        url.query()
            .into_iter()
            .flat_map(|q| q.split('&'))
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| decode(value))
    };
    json!({
        "to": [{ "name": null, "email": mail_to(url) }],
        "subject": field("subject").unwrap_or_else(|| "unsubscribe".to_owned()),
        "text": field("body").unwrap_or_default(),
    })
}

impl<T: Transport> Core<T> {
    async fn way_out(&self, id: &AccountId, email: &str) -> Result<Option<Way>, Error> {
        let mut provider = self.start(id).await?;
        Ok(Way::of(&provider.headers(email, &HEADERS).await?))
    }

    /// Whether and how the user can leave the list `email` came from.
    pub(crate) async fn can_unsubscribe(
        &self,
        id: &AccountId,
        email: &str,
    ) -> Result<Value, Error> {
        Ok(self.way_out(id, email).await?.map_or(Value::Null, |way| {
            let how = match way {
                Way::OneClick(_) => "one-click",
                Way::Web(_) => "web",
                Way::Mail(_) => "mail",
            };
            json!({ "how": how, "target": way.target() })
        }))
    }

    /// Leaves the list: at once with one click. Otherwise it returns the page for the app to
    /// `open`, or the `message` for the user to send.
    pub(crate) async fn unsubscribe(&self, id: &AccountId, email: &str) -> Result<Value, Error> {
        match self.way_out(id, email).await? {
            None => Err(Error::Provider(
                "the message names no way to unsubscribe".to_owned(),
            )),
            Some(Way::Web(url)) => Ok(json!({ "open": url })),
            Some(Way::Mail(url)) => Ok(json!({ "message": message(&url) })),
            Some(Way::OneClick(url)) => {
                let request = HttpRequest {
                    method: Method::Post,
                    url,
                    authorization: None,
                    headers: Vec::new(),
                    body: Some(Body::Form(ONE_CLICK.to_owned())),
                };
                match self.http.send(request).await?.status {
                    200..=299 => Ok(json!({})),
                    status => Err(Error::HttpStatus(status)),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(list: &str, post: Option<&str>) -> Option<(&'static str, String)> {
        Way::read(list, post).map(|way| match &way {
            Way::OneClick(url) => ("one-click", url.to_string()),
            Way::Web(url) => ("web", url.to_string()),
            Way::Mail(_) => ("mail", way.target()),
        })
    }

    #[test]
    fn the_easiest_way_out_is_chosen() {
        let both = " <mailto:leave@example.com?subject=out>,\r\n <https://example.com/u?\r\n a=1>";
        let page = "https://example.com/u?a=1".to_owned();
        assert_eq!(
            read(both, Some(" List-Unsubscribe=One-Click\r\n")),
            Some(("one-click", page.clone()))
        );
        assert_eq!(read(both, None), Some(("web", page)));
        assert_eq!(
            read("<mailto:a+b%40c@example.com>", None),
            Some(("mail", "a+b@c@example.com".to_owned()))
        );
        for nothing in [
            "",
            "leave@example.com",
            "<>",
            "<javascript:alert(1)>",
            "<file:///etc>",
        ] {
            assert_eq!(read(nothing, Some(ONE_CLICK)), None, "{nothing}");
        }
    }

    #[test]
    fn one_click_asks_only_public_names_over_https() {
        for url in [
            "http://example.com/u",
            "https://localhost/u",
            "https://192.168.1.1/u",
            "https://[::1]/u",
        ] {
            let way = read(&format!("<{url}>"), Some(ONE_CLICK)).unwrap();
            assert_eq!(way.0, "web", "{url}");
        }
    }

    #[test]
    fn a_mail_way_out_becomes_a_message() {
        let url =
            Url::parse("mailto:l%2Bx@example.com?subject=a+b%20c&body=1%262&cc=x@y.z").unwrap();
        assert_eq!(
            message(&url),
            json!({ "to": [{ "name": null, "email": "l+x@example.com" }], "subject": "a+b c", "text": "1&2" })
        );
    }
}
