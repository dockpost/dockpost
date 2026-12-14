#!/bin/sh
# Builds one of Dockpost's own providers, crates/dockpost-<name>-provider, and packs it into
# dist-packages/, signed with the secret key in the file $2. Prints the package's path.
set -eu

# A top-level field of a manifest: the first line that sets it.
field() { sed -n "s/^$1 *= *\"\(.*\)\"/\1/p" "$2" | head -n 1; }

name=$1
key=$2
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

crate=dockpost-$name-provider
manifest=crates/$crate/addon.toml
test -f "$manifest" || { echo "no provider called $name" >&2; exit 1; }
cargo build -q --locked --release --target wasm32-wasip2 -p "$crate"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cp "$manifest" "$dir/addon.toml"
cp "target/wasm32-wasip2/release/$(echo "$crate" | tr - _).wasm" "$dir/component.wasm"

id=$(field id "$manifest")
version=$(field version "$manifest")
mkdir -p dist-packages
cargo run -q --locked -p dockpost-package -- \
  pack "$dir" --key "$key" --out "dist-packages/$id-$version.zip" >&2
echo "dist-packages/$id-$version.zip"
