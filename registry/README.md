# The add-on registry

Dockpost lists add-ons from `v2/index.json`. The app reads it over HTTPS, shows each
add-on with what it asks for, and installs and updates through the same consent
dialog as a package file. Why it works this way: [ADR 7](../docs/decisions/0007-authors-sign-add-ons-and-the-registry-pins-their-keys.md).

The registry lives in this repository; why it has not moved out:
[ADR 7](../docs/decisions/0007-authors-sign-add-ons-and-the-registry-pins-their-keys.md).

## Listing an add-on

1. Make a key once, and put the line it prints into your `addon.toml`:

   ```sh
   dockpost-package keygen ~/.config/dockpost/author.key
   ```

2. Pack and sign each version, then publish the package anywhere it can be
   downloaded over HTTPS, such as a release of your add-on's repository:

   ```sh
   dockpost-package pack dist --key ~/.config/dockpost/author.key
   ```

3. Print the version's entry for the index:

   ```sh
   dockpost-package release org.example.notes-1.0.0.zip --url https://example.com/notes-1.0.0.zip
   ```

4. Open a pull request that adds your add-on to `addons` in `v2/index.json`, with
   the entry under `versions`, and copy the change to `index.json` (below):

   ```json
   {
     "id": "org.example.notes",
     "name": "Notes",
     "description": "One line on what it does.",
     "key": "<the key from addon.toml>",
     "source": "https://example.com/notes",
     "versions": [{ "version": "1.0.0", "url": "…", "sha256": "…", "requires": [], "permissions": [] }]
   }
   ```

   A new version is one more entry under `versions`. Published entries never
   change: fix a version by listing a new one.

### Its page in the store

The store shows a listing with only the fields above. These optional ones make it a page
people can choose from; why they live here: [ADR 14](../docs/decisions/0014-the-registry-holds-what-the-store-shows.md).

| Field | What the store shows |
|---|---|
| `author` | Who makes it, as "by …" |
| `category` | `view` or `account` |
| `icon` | An inline `<svg …>…</svg>`, ASCII, at most 4 KiB, drawn as a white silhouette |
| `color` | `#rrggbb` behind the icon; white must stay readable on it |
| `highlights` | Up to 12 short lines on what it can do |
| `screenshots` | `[{ "light": "media/<id>/view.png", "dark": "media/<id>/view-dark.png" }]`: PNG files in `v2/media/`, at most 512 KiB each, 2320 × 1480 fills the frame; `dark` is optional |
| `versions[].changes` | What is new in that version, up to 12 short lines |

CI downloads every listed package and checks that it is the file the entry
names, signed by the listed key, and has exactly the listed `requires`, permissions and
hosts. Dockpost offers the newest version whose `requires` it serves, so an older
Dockpost keeps the last version that runs on it. The first listing of an ID pins its key.

## Two index files

Dockpost 0.2 reads `index.json` and refuses the whole file if it lists one of
Dockpost's own add-ons (IDs starting with `dockpost.`, signed with the project's key).
Later versions read `v2/index.json`, which lists those too, and skip any entry they
cannot read instead of failing. `index.json` is `v2/index.json` without Dockpost's own
add-ons and without the fields 0.2 does not know; CI checks that, and this command, run in `registry/`, writes it:

```sh
jq '.addons |= map(select(.id | startswith("dockpost.") | not) | del(.author, .category, .color, .icon, .highlights, .screenshots, .versions[].requires, .versions[].changes))' v2/index.json > index.json
```

## For maintainers

- **Recommended:** `"recommended": true` on a listing makes the first-run setup offer
  it, checked. Only Dockpost's own add-ons may carry it; changing it needs no app
  release.
- **Verified:** set `"verified": true` on a version after reading its code.
  It and `changes` are the only fields of a published version that may change.
- **Author:** check that the name in `author` is really the submitter's.
- **A lost key:** the author makes a new one and opens a pull request that
  changes `key`. CI flags it; confirm the request through the add-on's source
  repository or the author's account before merging.
- **A stolen key:** add it to `revokedKeys`. The app then refuses its packages
  and warns about installed add-ons signed with it.
- **Removing an add-on** is flagged the same way; existing installs keep
  running, they only stop getting updates.
