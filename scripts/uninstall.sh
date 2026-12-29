#!/bin/sh
set -eu

prefix=${PREFIX:-"$HOME/.local"}
if [ "$#" -gt 0 ]; then
    printf '%s\n' 'Usage: sh scripts/uninstall.sh' >&2
    exit 2
fi
rm -f -- "$prefix/bin/zyra"
printf 'Removed %s\n' "$prefix/bin/zyra"
