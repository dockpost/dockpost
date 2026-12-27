//! The add-on registry's index: which add-ons are listed, where each version's package is,
//! and the author key each add-on is pinned to. See docs/decisions/0007.

use std::collections::HashSet;

use minisign_verify::PublicKey;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{AddonId, Host, Package, Permission, Requirement};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Index {
    pub addons: Vec<Listing>,
    /// Stolen author keys: their packages are refused, installed or not.
    #[serde(default)]
    pub revoked_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub id: AddonId,
    pub name: String,
    pub description: String,
    /// The author's public key; every listed package must be signed by it.
    pub key: String,
    /// Where its source code lives.
    pub source: String,
    pub versions: Vec<Release>,
    /// The first-run setup offers it, checked; only Dockpost's own add-ons may be.
    #[serde(default)]
    pub recommended: bool,
    /// Who makes it, as the store shows it.
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub category: Option<Category>,
    /// An SVG the store shows as a white silhouette on `color`.
    #[serde(default)]
    pub icon: Option<String>,
    /// `#rrggbb`.
    #[serde(default)]
    pub color: Option<String>,
    /// Short lines on what it can do.
    #[serde(default)]
    pub highlights: Vec<String>,
    #[serde(default)]
    pub screenshots: Vec<Screenshot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    View,
    Account,
    /// One a later index knows; the store then shows none.
    #[serde(other)]
    Other,
}

/// PNG files next to the index, so that looking at an add-on asks nothing of its author's server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screenshot {
    pub light: String,
    #[serde(default)]
    pub dark: Option<String>,
}

impl Screenshot {
    pub fn files(&self) -> impl Iterator<Item = &str> {
        [Some(&self.light), self.dark.as_ref()]
            .into_iter()
            .flatten()
            .map(String::as_str)
    }
}

/// A PNG below `media/`, by a path that cannot leave it.
fn is_image_path(path: &str) -> bool {
    path.starts_with("media/")
        && path.ends_with(".png")
        && path.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    pub version: Version,
    pub url: String,
    /// The package file's SHA-256, in lowercase hex.
    pub sha256: String,
    /// The contracts it needs, as in its manifest.
    #[serde(default)]
    pub requires: Vec<Requirement>,
    #[serde(default)]
    pub permissions: Vec<Permission>,
    #[serde(default)]
    pub network: Vec<Host>,
    /// A maintainer read this version's code.
    #[serde(default)]
    pub verified: bool,
    /// What is new in it, one line each.
    #[serde(default)]
    pub changes: Vec<String>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RegistryError {
    #[error("the index is not valid: {0}")]
    Invalid(String),
    #[error("{0} is not listed")]
    NotListed(String),
    #[error("the downloaded package does not match the index: {0}")]
    Mismatch(String),
}

fn invalid(detail: String) -> RegistryError {
    RegistryError::Invalid(detail)
}

/// A URL the app may fetch from: HTTPS, or plain HTTP to this machine for tests.
fn secure(url: &str) -> bool {
    url.starts_with("https://")
        || [
            "http://localhost:",
            "http://127.0.0.1:",
            "http://localhost/",
            "http://127.0.0.1/",
        ]
        .iter()
        .any(|p| url.starts_with(p))
}

/// IDs under this prefix belong to Dockpost's own add-ons, signed with [`PROJECT_KEY`].
pub const RESERVED: &str = "dockpost.";

/// The key Dockpost's own add-ons are signed with (docs/decisions/0010); the release
/// workflow holds its secret half.
pub const PROJECT_KEY: &str = "RWRtZuvlVrvlvGNoqGd7gfbGBwNwriiML3CuRaXeGEVFcNRLtU1bTzUP";

impl Index {
    /// Reads the index strictly, as the registry's CI does: one bad listing fails it.
    pub fn parse(json: &str) -> Result<Self, RegistryError> {
        let index: Self = serde_json::from_str(json).map_err(|e| invalid(e.to_string()))?;
        let mut ids = HashSet::new();
        for listing in &index.addons {
            listing.validate()?;
            listing.validate_page()?;
            let id = listing.id.as_str();
            if !ids.insert(id) {
                return Err(invalid(format!("{id} is listed twice")));
            }
            if listing.versions.is_empty() {
                return Err(invalid(format!("{id} lists no version")));
            }
        }
        Ok(index)
    }

    /// Reads the index as the app does: a listing it cannot read or that breaks a rule is
    /// skipped, so an index written for a newer Dockpost still works. Versions this Dockpost
    /// cannot run are left out; a listing without any left needs a newer Dockpost.
    pub fn read(json: &str) -> Result<Self, RegistryError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            addons: Vec<serde_json::Value>,
            #[serde(default)]
            revoked_keys: Vec<String>,
        }
        let raw: Raw = serde_json::from_str(json).map_err(|e| invalid(e.to_string()))?;
        let mut ids = HashSet::new();
        let addons = raw
            .addons
            .into_iter()
            .filter_map(|mut v| {
                v.get_mut("versions")?
                    .as_array_mut()?
                    .retain(|r| Release::deserialize(r).is_ok_and(|r| r.runs_here()));
                serde_json::from_value::<Listing>(v).ok()
            })
            .filter(|l| l.validate().is_ok() && ids.insert(l.id.as_str().to_owned()))
            .collect();
        Ok(Self {
            addons,
            revoked_keys: raw.revoked_keys,
        })
    }

    pub fn listing(&self, id: &str) -> Option<&Listing> {
        self.addons.iter().find(|l| l.id.as_str() == id)
    }

    pub fn is_revoked(&self, key: &str) -> bool {
        self.revoked_keys.iter().any(|k| k == key)
    }

    /// Reads a downloaded package and checks it is exactly what the index lists: the same
    /// file, signed by the pinned key, asking for what the index says.
    pub fn check(
        &self,
        id: &str,
        version: &Version,
        bytes: &[u8],
    ) -> Result<Package, RegistryError> {
        let not_listed = || RegistryError::NotListed(format!("{id} {version}"));
        let listing = self.listing(id).ok_or_else(not_listed)?;
        let release = listing
            .versions
            .iter()
            .find(|r| &r.version == version)
            .ok_or_else(not_listed)?;
        let mismatch = |what: &str| RegistryError::Mismatch(what.to_owned());
        if hex(&Sha256::digest(bytes)) != release.sha256 {
            return Err(mismatch("its checksum differs"));
        }
        let package = Package::read(bytes).map_err(|e| RegistryError::Mismatch(e.to_string()))?;
        let m = &package.manifest;
        if !package.signed || m.key.as_deref() != Some(listing.key.as_str()) {
            return Err(mismatch("it is not signed by the add-on's key"));
        }
        if self.is_revoked(&listing.key) {
            return Err(mismatch("its author's key was revoked"));
        }
        if m.id.as_str() != id || &m.version != version {
            return Err(mismatch("its ID or version differs"));
        }
        let permissions = |p: &[Permission]| p.iter().map(|p| p.as_str()).collect::<HashSet<_>>();
        let hosts = |h: &[Host]| {
            h.iter()
                .map(|h| h.as_str().to_owned())
                .collect::<HashSet<_>>()
        };
        let requires = |r: &[Requirement]| r.iter().map(|r| r.to_string()).collect::<HashSet<_>>();
        if requires(&m.requires) != requires(&release.requires) {
            return Err(mismatch("it requires other contracts"));
        }
        if permissions(&m.permissions) != permissions(&release.permissions)
            || hosts(&m.network) != hosts(&release.network)
        {
            return Err(mismatch("it asks for other permissions or hosts"));
        }
        Ok(package)
    }

    /// What a change to the index does that needs a maintainer's eye: a changed key, or a
    /// listed version that changed or went away. Only `verified` and `changes` may change on a
    /// version, and one listed before entries had `requires` may gain it: [`Index::check`] compares it.
    pub fn changes_from(&self, previous: &Index) -> Vec<String> {
        let mut changes = Vec::new();
        for old in &previous.addons {
            let id = old.id.as_str();
            let Some(new) = self.listing(id) else {
                changes.push(format!("{id} was removed"));
                continue;
            };
            if new.key != old.key {
                changes.push(format!("{id} changed its key"));
            }
            for release in &old.versions {
                let kept = new.versions.iter().find(|r| r.version == release.version);
                if kept.is_none_or(|r| {
                    Release {
                        verified: release.verified,
                        changes: release.changes.clone(),
                        requires: if release.requires.is_empty() {
                            Vec::new()
                        } else {
                            r.requires.clone()
                        },
                        ..r.clone()
                    } != *release
                }) {
                    changes.push(format!("{id} {} changed or was removed", release.version));
                }
            }
        }
        changes
    }
}

impl Listing {
    fn validate(&self) -> Result<(), RegistryError> {
        let id = self.id.as_str();
        if id.starts_with(RESERVED) && self.key != PROJECT_KEY {
            return Err(invalid(format!(
                "{id} is reserved for Dockpost's own add-ons"
            )));
        }
        if self.recommended && !id.starts_with(RESERVED) {
            return Err(invalid(format!(
                "{id} cannot be recommended: only Dockpost's own add-ons are"
            )));
        }
        PublicKey::from_base64(&self.key).map_err(|_| invalid(format!("{id} has no valid key")))?;
        let mut versions = HashSet::new();
        for release in &self.versions {
            let v = &release.version;
            if !versions.insert(v) || !secure(&release.url) {
                return Err(invalid(format!(
                    "{id} {v} is listed twice or not over HTTPS"
                )));
            }
            if release.sha256.len() != 64
                || !release
                    .sha256
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            {
                return Err(invalid(format!("{id} {v} has no valid sha256")));
            }
        }
        Ok(())
    }

    /// Checks what the store shows. Only the registry's CI does: a later index may allow more.
    fn validate_page(&self) -> Result<(), RegistryError> {
        let id = self.id.as_str();
        let refuse = |what: &str| Err(invalid(format!("{id} has {what}")));
        if self.category == Some(Category::Other) {
            return refuse("an unknown category");
        }
        if self.icon.as_ref().is_some_and(|i| {
            !i.is_ascii() || i.len() > 4096 || !i.starts_with("<svg") || !i.ends_with("</svg>")
        }) {
            return refuse("an icon that is not an ASCII SVG of at most 4 KiB");
        }
        if self.color.as_ref().is_some_and(|c| {
            c.len() != 7 || !c.starts_with('#') || !c[1..].bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            return refuse("a color that is not #rrggbb");
        }
        if !self
            .screenshots
            .iter()
            .flat_map(Screenshot::files)
            .all(is_image_path)
        {
            return refuse("a screenshot that is not a PNG below media/");
        }
        let long = |lines: &[String]| lines.len() > 12 || lines.iter().any(|l| l.len() > 160);
        if long(&self.highlights) || self.versions.iter().any(|r| long(&r.changes)) {
            return refuse("more than 12 lines, or one over 160 bytes, in highlights or changes");
        }
        Ok(())
    }

    /// Where `file`, one of its screenshots, is, next to the index at `index_url`.
    pub fn image_url(&self, index_url: &str, file: &str) -> Option<String> {
        let listed = self
            .screenshots
            .iter()
            .flat_map(Screenshot::files)
            .any(|f| f == file);
        let (base, _) = index_url.rsplit_once('/')?;
        (listed && is_image_path(file)).then(|| format!("{base}/{file}"))
    }

    /// The newest version.
    pub fn latest(&self) -> Option<&Release> {
        self.versions
            .iter()
            .max_by(|a, b| a.version.cmp(&b.version))
    }
}

impl Release {
    fn runs_here(&self) -> bool {
        self.requires.iter().all(Requirement::is_met)
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::tests::{key, signed};

    fn index(key: &str, sha256: &str, permissions: &str) -> String {
        format!(
            r#"{{"addons": [{{"id": "org.example.notes", "name": "Notes", "description": "Notes.",
              "key": "{key}", "source": "https://example.com/notes",
              "versions": [{{"version": "1.0.0", "url": "https://example.com/notes-1.0.0.zip",
                "sha256": "{sha256}", "permissions": {permissions}}}]}}]}}"#
        )
    }

    #[test]
    fn a_listed_package_is_checked_against_its_entry() {
        let author = key();
        let package = signed(&author, &author, b"<p>notes");
        let pk = author.pk.to_base64();
        let sha = hex(&Sha256::digest(&package));
        let v = Version::new(1, 0, 0);

        let ok = Index::parse(&index(&pk, &sha, "[]")).unwrap();
        assert!(ok.check("org.example.notes", &v, &package).is_ok());
        assert_eq!(
            ok.listing("org.example.notes")
                .unwrap()
                .latest()
                .unwrap()
                .version,
            v
        );

        let other = key();
        let wrong_key = Index::parse(&index(&other.pk.to_base64(), &sha, "[]")).unwrap();
        assert!(matches!(
            wrong_key.check("org.example.notes", &v, &package),
            Err(RegistryError::Mismatch(_))
        ));

        let wrong_sum = Index::parse(&index(&pk, &"0".repeat(64), "[]")).unwrap();
        assert!(wrong_sum.check("org.example.notes", &v, &package).is_err());

        let more = Index::parse(&index(&pk, &sha, r#"["mail:read"]"#)).unwrap();
        assert!(more.check("org.example.notes", &v, &package).is_err());

        let mut revoked = ok.clone();
        revoked.revoked_keys.push(pk.clone());
        assert!(revoked.check("org.example.notes", &v, &package).is_err());

        assert!(matches!(
            ok.check("org.example.other", &v, &package),
            Err(RegistryError::NotListed(_))
        ));
    }

    #[test]
    fn the_index_refuses_bad_entries() {
        let pk = key().pk.to_base64();
        let sha = "a".repeat(64);
        assert!(Index::parse(&index(&pk, &sha, "[]")).is_ok());
        assert!(Index::parse(&index("nope", &sha, "[]")).is_err());
        assert!(Index::parse(&index(&pk, "ABC", "[]")).is_err());
        assert!(Index::parse(&index(&pk, &sha, r#"["mail:everything"]"#)).is_err());
        let http = index(&pk, &sha, "[]")
            .replace("https://example.com/notes-", "http://example.com/notes-");
        assert!(Index::parse(&http).is_err());
        let reserved = index(&pk, &sha, "[]").replace("org.example.notes", "dockpost.notes");
        assert!(Index::parse(&reserved).is_err());
        let own = index(PROJECT_KEY, &sha, "[]").replace("org.example.notes", "dockpost.notes");
        assert!(Index::parse(&own).is_ok());
        let recommended =
            |json: &str| json.replacen(r#""versions""#, r#""recommended": true, "versions""#, 1);
        assert!(Index::parse(&recommended(&own)).unwrap().addons[0].recommended);
        assert!(Index::parse(&recommended(&index(&pk, &sha, "[]"))).is_err());
    }

    #[test]
    fn the_store_page_is_checked_and_its_images_stay_next_to_the_index() {
        let pk = key().pk.to_base64();
        let page = |fields: &str| {
            index(&pk, &"a".repeat(64), "[]").replacen(
                r#""versions""#,
                &format!(r#"{fields}, "versions""#),
                1,
            )
        };
        let good = page(
            r##""category": "view", "color": "#3555e0", "icon": "<svg></svg>",
               "screenshots": [{"light": "media/org.example.notes/a.png"}]"##,
        );
        let listing = Index::parse(&good).unwrap().addons.remove(0);
        let at = "https://example.com/registry/v2/index.json";
        assert_eq!(
            listing
                .image_url(at, "media/org.example.notes/a.png")
                .unwrap(),
            "https://example.com/registry/v2/media/org.example.notes/a.png"
        );
        assert!(listing.image_url(at, "media/other.png").is_none());

        for bad in [
            r#""category": "game""#,
            r#""color": "red""#,
            r#""icon": "https://example.com/icon.svg""#,
            r#""screenshots": [{"light": "https://example.com/a.png"}]"#,
            r#""screenshots": [{"light": "media/../../a.png"}]"#,
        ] {
            assert!(Index::parse(&page(bad)).is_err(), "{bad}");
        }

        // The app keeps a listing with a page it does not know, but never fetches outside media/.
        let odd = page(r#""category": "game", "screenshots": [{"light": "media/../a.png"}]"#);
        let listing = Index::read(&odd).unwrap().addons.remove(0);
        assert_eq!(listing.category, Some(Category::Other));
        assert!(listing.image_url(at, "media/../a.png").is_none());
    }

    #[test]
    fn the_app_skips_what_it_cannot_read() {
        let pk = key().pk.to_base64();
        let sha = "a".repeat(64);
        let good = index(&pk, &sha, "[]");
        let newer = good.replacen(
            r#"{"addons": ["#,
            r#"{"later": 1, "addons": [{"id": "org.example.new", "unknown": true}, "#,
            1,
        );
        assert!(Index::parse(&newer).is_err());
        let read = Index::read(&newer).unwrap();
        assert_eq!(read.addons.len(), 1);
        assert_eq!(read.addons[0].id.as_str(), "org.example.notes");

        let bad = index("nope", &sha, "[]");
        assert!(Index::read(&bad).unwrap().addons.is_empty());
    }

    #[test]
    fn the_app_leaves_out_versions_it_cannot_run() {
        let pk = key().pk.to_base64();
        let sha = "a".repeat(64);
        let listed = |versions: &[(&str, &str)]| {
            let entries: Vec<_> = versions
                .iter()
                .map(|(version, more)| {
                    format!(
                        r#"{{"version": "{version}", "url": "https://example.com/n.zip", "sha256": "{sha}", {more}}}"#
                    )
                })
                .collect();
            let json = format!(
                r#"{{"addons": [{{"id": "org.example.notes", "name": "Notes", "description": "",
                  "key": "{pk}", "source": "https://example.com", "versions": [{}]}}]}}"#,
                entries.join(",")
            );
            let index = Index::read(&json).unwrap();
            let versions = &index.listing("org.example.notes").unwrap().versions;
            versions
                .iter()
                .map(|r| r.version.to_string())
                .collect::<Vec<_>>()
        };
        let fits = ("1.0.0", r#""requires": ["mail.store ^1"]"#);
        let newer_contract = ("1.1.0", r#""requires": ["mail.store ^1.99"]"#);
        let unknown_contract = ("1.2.0", r#""requires": ["contacts.store ^1"]"#);
        let unknown_permission = ("1.3.0", r#""permissions": ["mail:everything"]"#);
        assert_eq!(
            listed(&[fits, newer_contract, unknown_contract, unknown_permission]),
            ["1.0.0"]
        );
        assert!(listed(&[newer_contract]).is_empty());
    }

    #[test]
    fn an_entry_names_what_its_package_requires() {
        let author = key();
        let package = signed(&author, &author, b"<p>notes");
        let json = index(
            &author.pk.to_base64(),
            &hex(&Sha256::digest(&package)),
            "[]",
        );
        let claims = json.replace(r#""sha256""#, r#""requires": ["mail.store ^1"], "sha256""#);
        let old = Index::parse(&json).unwrap();
        let new = Index::parse(&claims).unwrap();
        let v = Version::new(1, 0, 0);
        assert!(new.check("org.example.notes", &v, &package).is_err());

        assert!(new.changes_from(&old).is_empty(), "an old entry gains it");
        assert_eq!(old.changes_from(&new).len(), 1, "it never goes away again");
    }

    #[test]
    fn key_changes_and_rewritten_versions_are_flagged() {
        let pk = key().pk.to_base64();
        let sha = "a".repeat(64);
        let old = Index::parse(&index(&pk, &sha, "[]")).unwrap();

        let mut verified = old.clone();
        verified.addons[0].versions[0].verified = true;
        verified.addons[0].versions[0].changes = vec!["Notes.".to_owned()];
        assert!(verified.changes_from(&old).is_empty());

        let mut rekeyed = old.clone();
        rekeyed.addons[0].key = key().pk.to_base64();
        assert_eq!(
            rekeyed.changes_from(&old),
            ["org.example.notes changed its key"]
        );

        let mut rewritten = old.clone();
        rewritten.addons[0].versions[0].sha256 = "b".repeat(64);
        assert_eq!(rewritten.changes_from(&old).len(), 1);

        let empty = Index {
            addons: vec![],
            revoked_keys: vec![],
        };
        assert_eq!(empty.changes_from(&old), ["org.example.notes was removed"]);
    }
}
