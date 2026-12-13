# dockpost-jmap

A sans-IO JMAP client for mail (RFC 8620, RFC 8621), as
[Dockpost](https://github.com/dockpost/dockpost) uses it. It builds request bodies
and parses response bodies; the caller does the authenticated HTTP:

1. Fetch the session from `/.well-known/jmap` and parse it with `Session::parse`.
2. POST `Request::to_json` to `Session::api_url`.
3. Read the results with `Response::get`.

Results map to [dockpost-model](https://crates.io/crates/dockpost-model).

Licensed under [MPL-2.0](https://github.com/dockpost/dockpost/blob/main/LICENSE).
Versions follow the policy in
[docs/addons/versioning.md](https://github.com/dockpost/dockpost/blob/main/docs/addons/versioning.md).
