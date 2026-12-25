#!/usr/bin/env bash
# Build and sign a release package: scripts/release.sh <key-file> [output-dir]
# The key file stays outside this repository. Needs `openidea-plugin` on PATH, or its path in OPENIDEA_PLUGIN.
set -euo pipefail
key=${1:?usage: scripts/release.sh <key-file> [output-dir]}
out=${2:-dist}
tool=${OPENIDEA_PLUGIN:-openidea-plugin}
cd "$(dirname "$0")/.."

native() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else echo "$1"; fi; }
home=$(native "$HOME")
# The compiler writes source paths into panic messages; keep the builder's folders out of the package.
export RUSTFLAGS="--remap-path-prefix=$(native "$PWD")=. --remap-path-prefix=$home=home"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$(native "$PWD/target")}"

cargo test --lib
cargo build --release --target wasm32-wasip2
mkdir -p dist "$out"
cp "$CARGO_TARGET_DIR/wasm32-wasip2/release/openidea_plugin_mybatisx.wasm" dist/plugin.wasm
if grep -aqiF "$home" dist/plugin.wasm; then
  echo "dist/plugin.wasm still contains $home" >&2
  exit 1
fi

id=$(sed -n 's/^id = "\(.*\)"/\1/p' plugin.toml | head -1)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' plugin.toml | head -1)
package="$out/$id-$version.oiplugin"
"$tool" pack . --key "$key" --publisher "${id%%.*}" --out "$(native "$package")"
"$tool" check "$(native "$package")"
sha256sum "$package"
