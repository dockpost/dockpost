//! The installed add-ons' views: their manifests, and the `dockpost-addon:` scheme that
//! serves their files to sandboxed iframes, each under its own CSP. Development builds also
//! load Dockpost's own views from `dist-addons/`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use dockpost_addon::{Manifest, PROJECT_KEY, Package, RESERVED};
use dockpost_core::ErrorInfo;
use serde::Serialize;
use tauri::http::{Request, Response, StatusCode, header};

/// Dockpost's own views as `npm run build` left them, for development builds and tests.
#[cfg(debug_assertions)]
mod dev {
    include!(concat!(env!("OUT_DIR"), "/addons.rs"));
}

pub const SCHEME: &str = "dockpost-addon";

/// How the webview spells the scheme's origin: Windows and Android serve custom
/// schemes over `http://<scheme>.localhost`.
#[cfg(any(windows, target_os = "android"))]
const ORIGIN: &str = "http://dockpost-addon.localhost";
#[cfg(not(any(windows, target_os = "android")))]
const ORIGIN: &str = "dockpost-addon://localhost";

/// The shell's own origins, in development and in the built app, which may embed views.
const SHELL: &str = "http://localhost:1420 tauri://localhost http://tauri.localhost";

#[derive(Debug, Clone, Serialize)]
pub struct AddonView {
    id: String,
    version: String,
    title: String,
    /// The rail icon's URL; every add-on with a view has one.
    icon: Option<String>,
    slot: Option<String>,
    url: String,
    permissions: Vec<&'static str>,
    languages: Vec<String>,
    actions: Vec<dockpost_addon::ActionEntry>,
}

/// What a package asks for, shown before it is installed.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddonSummary {
    id: String,
    version: String,
    title: String,
    provides: Vec<String>,
    permissions: Vec<&'static str>,
    network: Vec<String>,
    actions: Vec<String>,
    /// Whether it sets up accounts, which then reach their servers through it.
    signs_in: bool,
    /// The installed version this package would replace.
    installed: Option<String>,
    /// What it asks for beyond the installed version; all of it for a new add-on.
    new_permissions: Vec<&'static str>,
    new_network: Vec<String>,
    /// Whether its author's signature verified; unsigned packages install after a warning.
    signed: bool,
    /// The author's key, shortened for the dialog.
    key: Option<String>,
    /// An update whose key differs from the installed version's, which is asked like a new
    /// add-on.
    key_changed: bool,
}

/// An installed add-on, with what its page in the store shows.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledAddon {
    id: String,
    version: String,
    title: String,
    /// Its author's key was revoked in the registry since it was installed.
    revoked: bool,
    provides: Vec<String>,
    permissions: Vec<&'static str>,
    network: Vec<String>,
    actions: Vec<String>,
    signs_in: bool,
    /// The author's key, shortened; unsigned add-ons have none.
    key: Option<String>,
}

struct Entry {
    manifest: Manifest,
    files: Arc<BTreeMap<String, Vec<u8>>>,
}

#[derive(Default)]
pub struct Addons {
    entries: RwLock<Vec<Entry>>,
    /// Where installed packages are kept, one `<id>.zip` each.
    dir: Option<PathBuf>,
    /// Author keys the registry revoked, as last seen, kept in `<dir>/revoked-keys.json`.
    revoked: RwLock<Vec<String>>,
}

const REVOKED_FILE: &str = "revoked-keys.json";

fn invalid_package(detail: impl std::fmt::Display) -> ErrorInfo {
    let detail = detail.to_string();
    ErrorInfo::new(
        "invalid-package",
        format!("this is not a Dockpost add-on package: {detail}"),
        &[("detail", &detail)],
    )
}

fn file_error(detail: impl std::fmt::Display) -> ErrorInfo {
    let detail = detail.to_string();
    ErrorInfo::new(
        "addon-files",
        format!("the add-on's files could not be changed: {detail}"),
        &[("detail", &detail)],
    )
}

/// An author key as the sheets show it: its start and end.
fn short_key(key: &str) -> String {
    format!("{}…{}", &key[..6], &key[key.len() - 6..])
}

fn actions(m: &Manifest) -> Vec<String> {
    m.contributes
        .actions
        .iter()
        .map(|a| a.title.clone())
        .collect()
}

fn title(m: &Manifest) -> String {
    m.contributes
        .rail
        .as_ref()
        .map_or_else(|| m.id.as_str().to_owned(), |rail| rail.title.clone())
}

impl Addons {
    /// Adds Dockpost's own add-ons as `npm run build` fetched them, packages or local builds,
    /// as if installed: the providers among them are those the core loads with
    /// `with_dev_providers`. An installed package of the same ID replaces one.
    #[cfg(debug_assertions)]
    pub fn with_dev_addons(self) -> Result<Self, String> {
        let mut entries = Vec::new();
        for (path, bytes) in dev::FILES.iter().filter(|(p, _)| p.ends_with(".zip")) {
            let package = Package::read(bytes).map_err(|e| format!("{path}: {e}"))?;
            entries.push(Entry {
                manifest: package.manifest,
                files: Arc::new(package.files),
            });
        }
        for (path, bytes) in dev::FILES {
            let Some(id) = path.strip_suffix("/addon.toml") else {
                continue;
            };
            let prefix = format!("{id}/");
            let files = dev::FILES
                .iter()
                .filter_map(|(p, b)| Some((p.strip_prefix(&prefix)?.to_owned(), b.to_vec())))
                .collect();
            entries.push(Entry {
                manifest: Manifest::parse(&String::from_utf8_lossy(bytes))
                    .map_err(|e| e.to_string())?,
                files: Arc::new(files),
            });
        }
        *self.entries.write().unwrap_or_else(PoisonError::into_inner) = entries;
        Ok(self)
    }

    /// The providers among them that the core does not load with `with_dev_providers`: the IMAP
    /// one, and local builds of others.
    #[cfg(debug_assertions)]
    pub fn more_dev_providers(&self) -> Vec<Package> {
        let known = ["dockpost.jmap", "dockpost.graph"];
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        let packages = entries.iter().map(|entry| Package {
            manifest: entry.manifest.clone(),
            files: (*entry.files).clone(),
            signed: false,
        });
        packages
            .filter(|p| p.component().is_some() && !known.contains(&p.manifest.id.as_str()))
            .collect()
    }

    /// Adds the packages kept in `dir` and returns them, so their providers can be loaded.
    /// A package that no longer reads is skipped, with a message.
    pub fn with_installed(mut self, dir: &Path) -> (Self, Vec<Package>) {
        let mut packages = Vec::new();
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
        for path in files
            .map(|f| f.path())
            .filter(|p| p.extension().is_some_and(|e| e == "zip"))
        {
            match std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| Package::read(&bytes).map_err(|e| e.to_string()))
            {
                Ok(package) => packages.push(package),
                Err(e) => eprintln!("skipping the add-on package {}: {e}", path.display()),
            }
        }
        let entries = self
            .entries
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        entries.retain(|e| !packages.iter().any(|p| p.manifest.id == e.manifest.id));
        entries.extend(packages.iter().map(|p| Entry {
            manifest: p.manifest.clone(),
            files: Arc::new(p.files.clone()),
        }));
        self.dir = Some(dir.to_owned());
        let revoked = std::fs::read(dir.join(REVOKED_FILE)).unwrap_or_default();
        *self
            .revoked
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) =
            serde_json::from_slice(&revoked).unwrap_or_default();
        (self, packages)
    }

    fn entries(&self) -> std::sync::RwLockReadGuard<'_, Vec<Entry>> {
        self.entries.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn manifest(&self, id: &str) -> Option<Manifest> {
        self.entries()
            .iter()
            .find(|e| e.manifest.id.as_str() == id)
            .map(|e| e.manifest.clone())
    }

    /// Reads a package and says what it asks for, compared with the installed version.
    pub fn inspect(&self, bytes: &[u8]) -> Result<(Package, AddonSummary), ErrorInfo> {
        let package = Package::read(bytes).map_err(invalid_package)?;
        let m = &package.manifest;
        if m.id.as_str().starts_with(RESERVED)
            && !(package.signed && m.key.as_deref() == Some(PROJECT_KEY))
        {
            return Err(invalid_package(format!(
                "IDs starting with {RESERVED} are kept for Dockpost's own add-ons, signed with its key"
            )));
        }
        if m.key.as_ref().is_some_and(|k| self.is_revoked(k)) {
            return Err(invalid_package("its author's key was revoked"));
        }
        let installed = self.manifest(m.id.as_str());
        let permissions: Vec<_> = m.permissions.iter().map(|p| p.as_str()).collect();
        let network: Vec<_> = m.network.iter().map(|h| h.as_str().to_owned()).collect();
        let summary = AddonSummary {
            id: m.id.as_str().to_owned(),
            version: m.version.to_string(),
            title: title(m),
            provides: m.provides.iter().map(|c| c.as_str().to_owned()).collect(),
            actions: actions(m),
            signs_in: m.contributes.account.is_some(),
            installed: installed.as_ref().map(|i| i.version.to_string()),
            new_permissions: permissions
                .iter()
                .copied()
                .filter(|p| {
                    !installed
                        .as_ref()
                        .is_some_and(|i| i.permissions.iter().any(|q| q.as_str() == *p))
                })
                .collect(),
            new_network: network
                .iter()
                .filter(|h| {
                    !installed
                        .as_ref()
                        .is_some_and(|i| i.network.iter().any(|g| g.as_str() == *h))
                })
                .cloned()
                .collect(),
            permissions,
            network,
            signed: package.signed,
            key: m.key.as_deref().map(short_key),
            key_changed: installed.as_ref().is_some_and(|i| i.key != m.key),
        };
        Ok((package, summary))
    }

    /// Keeps the package and serves its view, replacing an installed version.
    pub fn install(&self, package: &Package, bytes: &[u8]) -> Result<(), ErrorInfo> {
        let dir = self
            .dir
            .as_ref()
            .ok_or_else(|| file_error("no add-on folder"))?;
        let id = package.manifest.id.as_str();
        std::fs::create_dir_all(dir).map_err(file_error)?;
        let file = dir.join(format!("{id}.zip"));
        let partial = dir.join(format!("{id}.zip.partial"));
        std::fs::write(&partial, bytes).map_err(file_error)?;
        std::fs::rename(&partial, &file).map_err(file_error)?;
        let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        entries.retain(|e| e.manifest.id.as_str() != id);
        entries.push(Entry {
            manifest: package.manifest.clone(),
            files: Arc::new(package.files.clone()),
        });
        Ok(())
    }

    fn is_revoked(&self, key: &str) -> bool {
        self.revoked
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|k| k == key)
    }

    /// Remembers the registry's revoked keys, so they are refused offline too.
    pub fn set_revoked(&self, keys: Vec<String>) -> Result<(), ErrorInfo> {
        if let Some(dir) = &self.dir {
            std::fs::create_dir_all(dir).map_err(file_error)?;
            let json = serde_json::to_vec(&keys).map_err(file_error)?;
            std::fs::write(dir.join(REVOKED_FILE), json).map_err(file_error)?;
        }
        *self.revoked.write().unwrap_or_else(PoisonError::into_inner) = keys;
        Ok(())
    }

    /// Deletes an installed package; the core forgets its provider, database and settings.
    pub fn uninstall(&self, id: &str) -> Result<(), ErrorInfo> {
        if let Some(dir) = &self.dir {
            match std::fs::remove_file(dir.join(format!("{id}.zip"))) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(file_error(e)),
                _ => {}
            }
        }
        self.entries
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|e| e.manifest.id.as_str() != id);
        Ok(())
    }

    /// Every add-on with a view, and every installed one.
    pub fn installed(&self) -> Vec<InstalledAddon> {
        self.entries()
            .iter()
            .map(|e| InstalledAddon {
                id: e.manifest.id.as_str().to_owned(),
                version: e.manifest.version.to_string(),
                title: title(&e.manifest),
                revoked: e.manifest.key.as_ref().is_some_and(|k| self.is_revoked(k)),
                provides: e
                    .manifest
                    .provides
                    .iter()
                    .map(|c| c.as_str().to_owned())
                    .collect(),
                permissions: e.manifest.permissions.iter().map(|p| p.as_str()).collect(),
                network: e
                    .manifest
                    .network
                    .iter()
                    .map(|h| h.as_str().to_owned())
                    .collect(),
                actions: actions(&e.manifest),
                signs_in: e.manifest.contributes.account.is_some(),
                key: e.manifest.key.as_deref().map(short_key),
            })
            .collect()
    }

    /// The views by ID: the rail's order until the user arranges it, the same on every start
    /// whatever order the packages were installed or are listed in.
    pub fn views(&self) -> Vec<AddonView> {
        let mut views: Vec<AddonView> = self
            .entries()
            .iter()
            .map(|e| &e.manifest)
            .filter(|m| {
                m.provides
                    .iter()
                    .any(|c| c.as_str().ends_with(".view") || c.as_str() == "theme")
            })
            .map(|m| AddonView {
                id: m.id.as_str().to_owned(),
                version: m.version.to_string(),
                title: title(m),
                icon: m
                    .contributes
                    .rail
                    .as_ref()
                    .map(|rail| format!("{ORIGIN}/{}/{}", m.id.as_str(), rail.icon)),
                slot: m
                    .provides
                    .iter()
                    .find(|c| c.as_str().ends_with(".view") || c.as_str() == "theme")
                    .map(|c| c.as_str().to_owned()),
                url: format!("{ORIGIN}/{}/index.html", m.id.as_str()),
                permissions: m.permissions.iter().map(|p| p.as_str()).collect(),
                languages: m.languages.iter().map(|l| l.as_str().to_owned()).collect(),
                actions: m.contributes.actions.clone(),
            })
            .collect();
        views.sort_by(|a, b| a.id.cmp(&b.id));
        views
    }
}

/// Serves `/<add-on id>/<file>` from the add-ons' files. HTML
/// gets a CSP that allows only the add-on's own files, no network, and embedding only by
/// the shell.
pub fn serve(addons: &Addons, request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let path = request.uri().path().trim_start_matches('/');
    let (addon, file) = path.split_once('/').unwrap_or((path, ""));
    let bytes = {
        let entries = addons.entries();
        entries
            .iter()
            .find(|e| e.manifest.id.as_str() == addon)
            .and_then(|e| e.files.get(file))
            .map(|bytes| Cow::Owned(bytes.clone()))
    };
    let Some(bytes) = bytes else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Cow::Borrowed(&[][..]))
            .expect("a static response");
    };
    let mut response = Response::builder()
        .header(header::CONTENT_TYPE, media_type(path))
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        // A sandboxed view has an opaque origin, so even its own module scripts load cross-origin.
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
    if path.ends_with(".html") {
        response = response.header(header::CONTENT_SECURITY_POLICY, csp(addon));
    }
    response.body(bytes).expect("a static response")
}

fn csp(addon: &str) -> String {
    let own = format!("{ORIGIN}/{addon}/");
    let messages = dockpost_core::render::message_origin();
    format!(
        "default-src 'none'; script-src {own}; style-src {own}; img-src {own} data:; \
         font-src {own}; connect-src 'none'; frame-src {messages}; base-uri 'none'; \
         form-action 'none'; frame-ancestors {SHELL}"
    )
}

fn media_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, ext)| ext) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("woff2") => "font/woff2",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(path: &str) -> Response<Cow<'static, [u8]>> {
        serve(
            &Addons::default().with_dev_addons().unwrap(),
            Request::builder()
                .uri(format!("{ORIGIN}{path}"))
                .body(Vec::new())
                .unwrap(),
        )
    }

    #[test]
    fn lists_the_dev_mail_view() {
        let views = Addons::default().with_dev_addons().unwrap().views();
        let mail = views
            .iter()
            .find(|v| v.slot.as_deref() == Some("mail.view"))
            .unwrap();

        assert_eq!(mail.url, format!("{ORIGIN}/{}/index.html", mail.id));
        assert!(mail.permissions.contains(&"mail:read"));
    }

    #[test]
    fn lists_every_dev_add_on_the_core_runs() {
        let installed = Addons::default().with_dev_addons().unwrap().installed();
        for id in [
            "dockpost.mail-classic",
            "dockpost.calendar",
            "dockpost.tasks",
            "dockpost.jmap",
            "dockpost.graph",
            "dockpost.imap",
        ] {
            assert!(installed.iter().any(|a| a.id == id), "{id}");
        }
    }

    #[test]
    fn serves_every_dev_view_its_rail_icon() {
        for view in Addons::default().with_dev_addons().unwrap().views() {
            let icon = view.icon.unwrap();

            assert_eq!(
                get(icon.trim_start_matches(ORIGIN)).status(),
                StatusCode::OK,
                "{icon}"
            );
        }
    }

    #[test]
    fn serves_an_add_on_page_under_a_policy_of_its_own() {
        let response = get("/dockpost.mail-classic/index.html");
        let csp = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert!(csp.contains(&format!("script-src {ORIGIN}/dockpost.mail-classic/;")));
        assert!(csp.contains("connect-src 'none'"));
    }

    #[test]
    fn lets_the_sandboxed_page_load_its_own_module_scripts() {
        let page =
            String::from_utf8(get("/dockpost.mail-classic/index.html").into_body().into()).unwrap();
        let script = page
            .split("src=\"./")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();

        let response = get(&format!("/dockpost.mail-classic/{script}"));

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    }

    fn package(version: &str, permissions: &str) -> Vec<u8> {
        package_of("org.example.notes", version, permissions)
    }

    fn package_of(id: &str, version: &str, permissions: &str) -> Vec<u8> {
        signed_package(id, version, permissions, None, b"<p>notes")
    }

    /// A view package, signed by `author` when given, with `index` as its page after
    /// signing (anything but `<p>notes` makes it a tampered package).
    fn signed_package(
        id: &str,
        version: &str,
        permissions: &str,
        author: Option<&minisign::KeyPair>,
        index: &[u8],
    ) -> Vec<u8> {
        use std::io::Write;
        let key = author.map_or_else(String::new, |a| format!("key = \"{}\"\n", a.pk.to_base64()));
        let manifest = format!(
            "id = \"{id}\"\nversion = \"{version}\"\n{key}provides = [\"notes.view\"]\n\
             permissions = {permissions}\nlanguages = [\"en\"]\n\
             [contributes.rail]\nicon = \"notes.svg\"\ntitle = \"Notes\"\n"
        );
        let mut files: BTreeMap<String, Vec<u8>> = [
            ("addon.toml", manifest.into_bytes()),
            ("index.html", b"<p>notes".to_vec()),
            ("notes.svg", b"<svg/>".to_vec()),
        ]
        .into_iter()
        .map(|(p, b)| (p.to_owned(), b))
        .collect();
        if let Some(author) = author {
            let content = std::io::Cursor::new(dockpost_addon::signed_content(&files));
            let signature = minisign::sign(None, &author.sk, content, None, None).unwrap();
            files.insert(
                dockpost_addon::SIGNATURE.to_owned(),
                signature.into_string().into_bytes(),
            );
        }
        files.insert("index.html".to_owned(), index.to_vec());
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, content) in &files {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(content).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn author() -> minisign::KeyPair {
        minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap()
    }

    /// The steps of a manual check, as the settings dialog takes them: what each package
    /// shows before installing, and what is refused.
    #[test]
    fn signed_updates_keep_their_key_and_tampered_packages_are_refused() {
        let dir = std::env::temp_dir().join(format!("dockpost-signed-{}", std::process::id()));
        let (addons, _) = Addons::default().with_installed(&dir);
        let (first, second) = (author(), author());
        let id = "org.example.notes";
        let v1 = signed_package(id, "1.0.0", "[]", Some(&first), b"<p>notes");

        let (package, new) = addons.inspect(&v1).unwrap();
        addons.install(&package, &v1).unwrap();
        let (_, same) = addons.inspect(&v1).unwrap();
        let (_, other_key) = addons
            .inspect(&signed_package(
                id,
                "1.1.0",
                "[]",
                Some(&second),
                b"<p>notes",
            ))
            .unwrap();
        let (_, unsigned) = addons.inspect(&package_of(id, "1.1.0", "[]")).unwrap();
        let tampered = addons.inspect(&signed_package(id, "1.1.0", "[]", Some(&first), b"<p>evil"));

        assert!(new.signed && new.installed.is_none() && !new.key_changed);
        assert!(new.key.as_deref().is_some_and(|k| k.contains('…')));
        assert!(same.signed && !same.key_changed && same.new_permissions.is_empty());
        assert!(other_key.signed && other_key.key_changed);
        assert!(!unsigned.signed && unsigned.key_changed);
        let refused = tampered.unwrap_err();
        assert_eq!(refused.code, "invalid-package");
        assert!(refused.message.contains("signature"), "{}", refused.message);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn installs_serves_updates_and_uninstalls_a_view_package() {
        let dir = std::env::temp_dir().join(format!("dockpost-packages-{}", std::process::id()));
        let (addons, loaded) = Addons::default().with_installed(&dir);
        let first = package("1.0.0", r#"["mail:read"]"#);
        let page = |addons: &Addons| {
            let request = Request::builder()
                .uri(format!("{ORIGIN}/org.example.notes/index.html"))
                .body(Vec::new())
                .unwrap();
            serve(addons, request).status()
        };

        let (package_1, summary) = addons.inspect(&first).unwrap();
        addons.install(&package_1, &first).unwrap();
        let (_, update) = addons
            .inspect(&package("1.1.0", r#"["mail:read", "mail:send"]"#))
            .unwrap();
        let (reloaded, again) = Addons::default().with_installed(&dir);

        assert!(loaded.is_empty());
        assert_eq!(summary.new_permissions, ["mail:read"]);
        assert_eq!(update.installed.as_deref(), Some("1.0.0"));
        assert_eq!(update.new_permissions, ["mail:send"]);
        assert_eq!(page(&addons), StatusCode::OK);
        assert!(addons.views().iter().any(|v| v.id == "org.example.notes"));
        assert_eq!(again.len(), 1);
        assert_eq!(page(&reloaded), StatusCode::OK);

        addons.uninstall("org.example.notes").unwrap();

        assert_eq!(page(&addons), StatusCode::NOT_FOUND);
        assert!(!dir.join("org.example.notes.zip").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keeps_dockpost_ids_to_the_project_key() {
        let addons = Addons::default();
        let unsigned = addons.inspect(&package_of("dockpost.notes", "1.0.0", "[]"));
        let other = addons.inspect(&signed_package(
            "dockpost.notes",
            "1.0.0",
            "[]",
            Some(&author()),
            b"<p>notes",
        ));

        assert!(matches!(unsigned, Err(e) if e.code == "invalid-package"));
        assert!(matches!(other, Err(e) if e.code == "invalid-package"));
    }

    #[test]
    fn lists_views_by_id_whatever_the_install_order() {
        let dir = std::env::temp_dir().join(format!("dockpost-order-{}", std::process::id()));
        let (addons, _) = Addons::default().with_installed(&dir);
        for id in ["org.example.zebra", "org.example.apple"] {
            let bytes = package_of(id, "1.0.0", "[]");
            let (package, _) = addons.inspect(&bytes).unwrap();
            addons.install(&package, &bytes).unwrap();
        }

        let ids: Vec<_> = addons.views().into_iter().map(|v| v.id).collect();

        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(ids, ["org.example.apple", "org.example.zebra"]);
    }

    #[test]
    fn an_installed_package_replaces_the_dev_view() {
        let dir = std::env::temp_dir().join(format!("dockpost-dev-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = package_of("dockpost.mail-classic", "9.0.0", "[]");
        std::fs::write(dir.join("dockpost.mail-classic.zip"), first).unwrap();
        let (addons, _) = Addons::default()
            .with_dev_addons()
            .unwrap()
            .with_installed(&dir);

        let mail: Vec<_> = addons
            .installed()
            .into_iter()
            .filter(|a| a.id == "dockpost.mail-classic")
            .collect();

        assert_eq!(mail.len(), 1);
        assert_eq!(mail[0].version, "9.0.0");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn serves_nothing_outside_the_add_ons_files() {
        for path in [
            "/dockpost.mail-classic/../../Cargo.toml",
            "/dockpost.mail-classic/missing.js",
            "/",
        ] {
            assert_eq!(get(path).status(), StatusCode::NOT_FOUND, "{path}");
        }
    }
}
