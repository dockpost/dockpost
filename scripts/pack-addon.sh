#!/bin/sh
# Builds one of Dockpost's own add-ons and packs it into dist-packages/, signed with the
# secret key in the file $2: a view from addons/<name>, or a provider from
# crates/dockpost-<name>-provider. Prints the package's path.
set -eu

# A top-level field of a manifest: the first line that sets it.
field() { sed -n "s/^$1 *= *\"\(.*\)\"/\1/p" "$2" | head -n 1; }

name=$1
key=$2
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

if [ -d "addons/$name" ]; then
  manifest=addons/$name/addon.toml
  npm run -s build:addons >&2
  dir=dist-addons/$(field id "$manifest")
else
  crate=dockpost-$name-provider
  manifest=crates/$crate/addon.toml
  test -f "$manifest" || { echo "no add-on called $name" >&2; exit 1; }
  cargo build -q --locked --release --target wasm32-wasip2 -p "$crate"
  dir=$(mktemp -d)
  trap 'rm -rf "$dir"' EXIT
  cp "$manifest" "$dir/addon.toml"
  cp "target/wasm32-wasip2/release/$(echo "$crate" | tr - _).wasm" "$dir/component.wasm"
fi

id=$(field id "$manifest")
version=$(field version "$manifest")
mkdir -p dist-packages
cargo run -q --locked -p dockpost-package -- \
  pack "$dir" --key "$key" --out "dist-packages/$id-$version.zip" >&2
echo "dist-packages/$id-$version.zip"
