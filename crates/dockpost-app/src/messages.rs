//! The `dockpost-message:` scheme: rendered messages by their token, and the
//! clicks on their links, which go to the shell to confirm.

use std::borrow::Cow;

use dockpost_core::render::{self, Link};
use tauri::http::{Request, Response, StatusCode, header};

use crate::AppCore;
use crate::windows::Listeners;

/// Each window's channel for link clicks; a click goes to the window it happened in.
pub type Links = Listeners<Link>;

pub fn serve(
    core: &AppCore,
    links: &Links,
    window: &str,
    request: Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    let uri = request.uri();
    if uri.path() == "/link" {
        if let Some(link) = render::clicked(uri.query().unwrap_or_default()) {
            links.send_to(window, link);
        }
        // No content: the message frame stays where it is.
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
            render::csp(page.remote_allowed),
        )
        .header(header::REFERRER_POLICY, "no-referrer")
        .body(Cow::Owned(page.html.into_bytes()))
        .expect("a valid response")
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
    fn serves_only_rendered_tokens_and_swallows_link_clicks() {
        let core = Core::new(
            Cache::open_in_memory().unwrap(),
            ReqwestTransport::new().unwrap(),
        )
        .unwrap();

        assert_eq!(get(&core, "/guessed").status(), StatusCode::NOT_FOUND);
        assert_eq!(
            get(&core, "/link?to=https%3A%2F%2Fexample.com").status(),
            StatusCode::NO_CONTENT
        );
    }
}
