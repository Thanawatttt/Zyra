#!/bin/sh
set -eu

repo_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
prefix=${PREFIX:-"$HOME/.local"}
if [ "$#" -gt 1 ]; then
    printf '%s\n' 'Usage: sh scripts/install.sh [path-to-zyra-binary]' >&2
    exit 2
fi
if [ "$#" -eq 1 ]; then
    binary=$1
else
    cargo build --manifest-path "$repo_dir/Cargo.toml" --locked --release
    target_dir=${CARGO_TARGET_DIR:-"$repo_dir/target"}
    case "$target_dir" in
        /*) ;;
        *) target_dir="$(pwd)/$target_dir" ;;
    esac
    binary="$target_dir/release/zyra"
fi
test -f "$binary"
install -d "$prefix/bin"
install -m 0755 "$binary" "$prefix/bin/zyra"
printf 'Installed %s\n' "$prefix/bin/zyra"
