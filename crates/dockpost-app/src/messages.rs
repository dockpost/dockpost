//! The `dockpost-message:` scheme: rendered messages by their token, and the
//! clicks on their links, which go to the shell to confirm.

use std::borrow::Cow;

use dockpost_core::render::{self, Link};
use tauri::http::{Request, Response, StatusCode, header};
use tauri::{Manager, Runtime, Url, plugin};

use crate::AppCore;
use crate::windows::Listeners;

/// Each window's channel for link clicks; a click goes to the window it happened in.
pub type Links = Listeners<Link>;

/// Stops a link click before the message frame navigates: WebKit would show the empty
/// answer to `/link` in place of the message.
pub fn link_clicks<R: Runtime>() -> plugin::TauriPlugin<R> {
    plugin::Builder::new("link-clicks")
        .on_navigation(|webview, url| {
            let click = is_link_click(url);
            if click {
                click_link(&webview.state(), webview.label(), url.query());
            }
            !click
        })
        .build()
}

fn is_link_click(url: &Url) -> bool {
    url.path() == "/link" && url.as_str().starts_with(&render::message_origin())
}

fn click_link(links: &Links, window: &str, query: Option<&str>) {
    if let Some(link) = render::clicked(query.unwrap_or_default()) {
        links.send_to(window, link);
    }
}

pub fn serve(
    core: &AppCore,
    links: &Links,
    window: &str,
    request: Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    let uri = request.uri();
    if uri.path() == "/link" {
        // On Windows Tauri reports no frame navigations to `link_clicks`; WebView2 stays put on a 204.
        click_link(links, window, uri.query());
        return empty(StatusCode::NO_CONTENT);
    }
    let token = uri.path().trim_start_matches('/');
    let Some(page) = core.rendered(token) else {
        return empty(StatusCode::NOT_FOUND);
    };
    Response::builder()
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            header::CONTENT_SECURITY_POLICY,
            render::csp(token, page.remote_allowed),
        )
        .header(header::REFERRER_POLICY, "no-referrer")
        .body(Cow::Owned(page.html.into_bytes()))
        .expect("a valid response")
}

/// The message and the content ID an image's path names, if it is one.
pub fn image(path: &str) -> Option<(String, String)> {
    let (token, id) = path.trim_start_matches('/').split_once('/')?;
    Some((token.to_owned(), render::content_id(id)?))
}

/// An image inside a rendered message.
pub async fn serve_image(core: &AppCore, token: &str, id: &str) -> Response<Cow<'static, [u8]>> {
    let (media_type, bytes) = match core.embedded_image(token, id).await {
        Ok(Some(image)) => image,
        Ok(None) => return empty(StatusCode::NOT_FOUND),
        Err(_) => return empty(StatusCode::BAD_GATEWAY),
    };
    // The type comes from the sender: one that is no header value counts as no image.
    Response::builder()
        .header(header::CONTENT_TYPE, media_type)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, "default-src 'none'")
        .body(Cow::Owned(bytes))
        .unwrap_or_else(|_| empty(StatusCode::NOT_FOUND))
}

fn empty(status: StatusCode) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(status)
        .body(Cow::Borrowed(&[][..]))
        .expect("a static response")
}

#[cfg(test)]
mod tests {
    use dockpost_cache::Cache;
    use dockpost_core::{Core, ReqwestTransport};

    use super::*;

    fn get(core: &AppCore, path: &str) -> Response<Cow<'static, [u8]>> {
        let uri = format!("{}{path}", render::message_origin());
        serve(
            core,
            &Links::default(),
            "main",
            Request::builder().uri(uri).body(Vec::new()).unwrap(),
        )
    }

    #[test]
    fn only_a_link_in_a_message_counts_as_a_click() {
        let is_click = |url: &str| is_link_click(&url.parse().unwrap());
        let origin = render::message_origin();

        assert!(is_click(&format!(
            "{origin}/link?to=https%3A%2F%2Fexample.com"
        )));
        assert!(!is_click(&format!("{origin}/a-rendered-token")));
        assert!(!is_click("https://example.com/link?to=x"));
    }

    #[test]
    fn serves_only_rendered_tokens_and_swallows_link_clicks() {
        let core = Core::new(
            Cache::open_in_memory().unwrap(),
            ReqwestTransport::new().unwrap(),
        );

        assert_eq!(image("/guessed"), None);
        assert_eq!(
            image("/t0ken/logo%40example.com"),
            Some(("t0ken".to_owned(), "logo@example.com".to_owned()))
        );
        assert_eq!(get(&core, "/guessed").status(), StatusCode::NOT_FOUND);
        assert_eq!(
            get(&core, "/link?to=https%3A%2F%2Fexample.com").status(),
            StatusCode::NO_CONTENT
        );
    }
}
