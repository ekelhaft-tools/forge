#!/usr/bin/env bash
# Linux builder. Pass a trusted, uncompressed `git archive --format=tar COMMIT`.
set -euo pipefail
umask 077
: "${CARGO_TARGET_DIR:?set an absolute, isolated Cargo target directory}"
: "${FORGE_OUT:?set a new absolute artifact directory}"
: "${1:?pass the Git archive path}"
[[ $CARGO_TARGET_DIR = /* && $FORGE_OUT = /* ]] || exit 2
mkdir -p "$CARGO_TARGET_DIR"
CARGO_TARGET_DIR=$(cd "$CARGO_TARGET_DIR" && pwd -P)
mkdir "$FORGE_OUT"
revision=$(git get-tar-commit-id < "$1")
[[ $revision =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]] || exit 2
printf '%s\n' "$revision" > "$FORGE_OUT/REVISION"
gzip -n -c "$1" > "$FORGE_OUT/forge-source.tar.gz"
src=$(mktemp -d "$CARGO_TARGET_DIR/source.XXXXXXXX")
tar -C "$src" -xf "$1"
cd "$src"
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}
export CARGO_PROFILE_RELEASE_STRIP=symbols
export FORGE_RELEASE_SOURCE="Source revision: $revision"
# Panic messages name source files. Without this they would show the folders of
# the build host to every user. The last match wins.
cargo_home=$(cd "${CARGO_HOME:-$HOME/.cargo}" && pwd -P)
remap="--remap-path-prefix=$cargo_home=/cargo"
remap+=$'\x1f'"--remap-path-prefix=$CARGO_TARGET_DIR=/target"
remap+=$'\x1f'"--remap-path-prefix=$src=/build"
export CARGO_ENCODED_RUSTFLAGS=$remap

build() {
  local triple=$1 name=$2 ext=''
  targets+=("${triple%%.*}")
  [[ $name != *.exe ]] || ext=.exe
  echo "Building $triple"
  cargo zigbuild --locked --offline --release --bin forge --target "$triple" \
    >"$CARGO_TARGET_DIR/$name.log" 2>&1 || {
    tail -30 "$CARGO_TARGET_DIR/$name.log" >&2
    return 1
  }
  install -m 755 "$CARGO_TARGET_DIR/${triple%%.*}/release/forge$ext" "$FORGE_OUT/$name" || return 1
  file "$FORGE_OUT/$name" || return 1
  local found=0
  grep -aqF -e "$HOME/" -e "$cargo_home/" -e "$CARGO_TARGET_DIR/" "$FORGE_OUT/$name" || found=$?
  (( found == 1 )) || {
    echo "$name holds a path of this host, or could not be searched" >&2
    return 1
  }
  if [[ $name = forge-linux-x64 ]]; then
    "$FORGE_OUT/$name" --version || return 1
    "$FORGE_OUT/$name" install --global --all --tickets --dry-run --json >/dev/null || return 1
  fi
}

failed=0 targets=()
build x86_64-unknown-linux-gnu.2.28 forge-linux-x64 || failed=1
build aarch64-unknown-linux-gnu.2.28 forge-linux-arm64 || failed=1
build aarch64-apple-darwin forge-macos-arm64 || failed=1
build x86_64-apple-darwin forge-macos-x64 || failed=1
build x86_64-pc-windows-gnu forge-windows-x64.exe || failed=1
# Zig 0.15 does not infer the LLVM unwinder from Rust's --unwindlib flag.
export CARGO_ENCODED_RUSTFLAGS=$remap$'\x1f'-Clink-arg=-lunwind
build aarch64-pc-windows-gnullvm forge-windows-arm64.exe || failed=1
(( failed == 0 )) || exit 1
# The binaries also hold Rust's standard library and parts of Zig's toolchain;
# the C runtime of the Windows files is mingw-w64.
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$FORGE_OUT/LICENSES-rust.html"
zig=$(zig env | sed -n 's/.*lib_dir"\{0,1\} *[=:] *"\(.*\)".*/\1/p')
python3 tools/licenses.py "${targets[@]}" --add "Zig's runtime library=$zig/../LICENSE" \
  --add "LLVM's libunwind=$zig/libunwind/LICENSE.TXT" \
  --add "mingw-w64's runtime=$zig/libc/mingw/COPYING" > "$FORGE_OUT/LICENSES.txt"
cd "$FORGE_OUT"
sha256sum REVISION LICENSES* forge-* > SHA256SUMS
