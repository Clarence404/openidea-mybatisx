#!/usr/bin/env bash
# Build and sign a release package: scripts/release.sh <key-file> [output-dir]
# The key file stays outside this repository. Needs `openidea-plugin` of OpenIDEA 0.1.63 or later (older ones refuse the
# screenshots in plugin.toml) on PATH, or its path in OPENIDEA_PLUGIN.
set -euo pipefail
key=${1:?usage: scripts/release.sh <key-file> [output-dir]}
out=${2:-dist}
tool=${OPENIDEA_PLUGIN:-openidea-plugin}
# 下面会切到仓库目录：调用者给的相对路径先按他所在的目录展开，默认的 dist 仍在仓库里。
absolute() { case $1 in /* | [A-Za-z]:*) echo "$1" ;; *) echo "$PWD/$1" ;; esac; }
key=$(absolute "$key")
[ -f "$key" ] || { echo "no key file at $key" >&2; exit 1; }
[ $# -lt 2 ] || out=$(absolute "$out")
cd "$(dirname "$0")/.."

native() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else echo "$1"; fi; }
home=$(native "$HOME")
# The compiler writes source paths into panic messages; keep the builder's folders out of the package.
# RUSTFLAGS 按空格拆分，路径里有空格就会断开，所以用 \x1f 分隔的写法。
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$(native "$PWD")=."$'\x1f'"--remap-path-prefix=$home=home"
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
"$tool" pack . --key "$(native "$key")" --publisher "${id%%.*}" --out "$(native "$package")"
"$tool" check "$(native "$package")"
sha256sum "$package"
