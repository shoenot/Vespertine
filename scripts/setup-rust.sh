#!/usr/bin/env bash
# Run after checking out os/ and the matching Vespertine rust/ fork.
set -euo pipefail

die() { printf 'setup-rust: %s\n' "$*" >&2; exit 1; }

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
os=$(pwd -P)
root=${os%/*}
fork=$root/rust
custom=$root/toolchain/rust
src=$custom/lib/rustlib/src

[[ -f $fork/library/std/Cargo.toml ]] || die "Check out the Vespertine Rust fork at $fork first."
registration=$(rustup show home)/toolchains/vespertine
if [[ -e $registration || -L $registration ]]; then
    [[ -L $registration && ( $registration -ef $custom || $(readlink "$registration") == "$custom" ) ]] ||
        die "Existing +vespertine registration at $registration conflicts with $custom."
fi

# Let rustup read the channel, components and targets from os/rust-toolchain.toml.
unset RUSTUP_TOOLCHAIN
channel=$(sed -nE 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"(nightly-[0-9-]+)".*/\1/p' rust-toolchain.toml)
[[ -n $channel ]] || die "Expected a dated nightly in $os/rust-toolchain.toml."
rustup toolchain install --no-self-update --no-update
[[ $(rustup show active-toolchain) == "$channel-"* ]] ||
    die "A rustup override is taking precedence over $channel."
base=$(rustc --print sysroot)
revision=$(rustc -Vv | sed -n 's/^commit-hash: //p')
git -C "$fork" merge-base --is-ancestor "$revision" HEAD ||
    die "The Rust fork must be based on $channel ($revision)."

modules=$(git -C "$fork" submodule status -- library/)
if grep -q '^[+U]' <<< "$modules"; then
    die "Check the modified library submodules in $fork before continuing."
fi
if grep -q '^-' <<< "$modules"; then
    git -C "$fork" submodule update --init --recursive -- library/
fi

if [[ ! -e $custom && ! -L $custom ]]; then
    mkdir -p "$root/toolchain"
    stage=$(mktemp -d "$root/toolchain/.rust.XXXXXXXX")
    cp -a --reflink=auto "$base/." "$stage/"
    sources=$stage/lib/rustlib/src
    mv "$sources/rust/library" "$sources/rust/library.upstream"
    ln -s "$fork/library" "$sources/rust/library"
    # Cargo resolves ../../../os from the sysroot path to library/std.
    ln -s "$os" "$sources/os"
    mv -T "$stage" "$custom"
fi

[[ $src/rust/library -ef $fork/library && $src/os -ef $os ]] ||
    die "Unexpected source links in $src. Inspect the existing sysroot before rebuilding."
[[ $("$custom/bin/rustc" -Vv) == "$(rustc -Vv)" ]] ||
    die "Existing $custom does not match $channel. Move it aside and rerun."
if [[ ! -L $registration ]]; then
    rustup toolchain link vespertine "$custom"
fi
[[ $(rustc +vespertine --print sysroot) -ef $custom ]] || die "Wrong +vespertine sysroot."
rustc +vespertine --version
cargo +vespertine --version
printf 'Ready: +vespertine uses %s and %s\n' "$fork/library" "$os"
