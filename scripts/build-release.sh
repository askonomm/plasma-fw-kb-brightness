#!/bin/sh
set -eu

name=kde-plasma-framework-keyboard-brightness
host=$(rustc -vV | sed -n 's/^host: //p')
linker="$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld"
out="$PWD/target/release-assets"
mkdir -p "$out"

# Rust ships musl's CRT and libraries for these targets. Its bundled linker
# handles both architectures without a cross GCC toolchain or host glibc.
for arch in amd64 arm64; do
    case "$arch" in
        amd64) target=x86_64-unknown-linux-musl ;;
        arm64) target=aarch64-unknown-linux-musl ;;
    esac
    cargo build --locked --release --target "$target" \
        --config "target.$target.linker=\"$linker\""
    stage="$out/$arch"
    mkdir -p "$stage"
    install -m755 "target/$target/release/$name" "$stage/$name"
    install -m644 "$name.service" "$name.modules-load.conf" LICENSE "$stage/"
    asset="$name-linux-$arch.tar.gz"
    tar -czf "$out/$asset" -C "$stage" \
        "$name" "$name.service" "$name.modules-load.conf" LICENSE
    (cd "$out" && sha256sum "$asset" > "$asset.sha256")
done
