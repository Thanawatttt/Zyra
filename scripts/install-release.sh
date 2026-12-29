#!/usr/bin/env bash
set -euo pipefail

(
    repo='https://github.com/Thanawatttt/Zyra'
    staged=''
    if [[ $(uname -s) != Linux ]]; then
        printf '%s\n' 'This installer supports Linux. See the Zyra README for other platforms.' >&2
        exit 1
    fi
    case "$(uname -m)" in
        x86_64) arch=x86_64 ;;
        aarch64|arm64) arch=aarch64 ;;
        *) printf '%s\n' 'Zyra releases support Linux x86-64 and ARM64.' >&2; exit 1 ;;
    esac

    release=$(curl --proto '=https' --proto-redir '=https' -fsSL -o /dev/null -w '%{url_effective}' "$repo/releases/latest")
    tag=${release#"$repo/releases/tag/"}
    if [[ $release != "$repo/releases/tag/$tag" || ! $tag =~ ^v[0-9][0-9A-Za-z._-]*$ ]]; then
        printf '%s\n' 'No published Zyra release was found.' >&2
        exit 1
    fi

    archive="zyra-${tag#v}-linux-$arch-musl.tar.gz"
    download_dir=$(mktemp -d)
    trap 'rm -rf -- "$download_dir"; if [[ -n $staged ]]; then rm -f -- "$staged"; fi' EXIT
    curl --proto '=https' --proto-redir '=https' -fsSL "$repo/releases/download/$tag/$archive" -o "$download_dir/$archive"
    curl --proto '=https' --proto-redir '=https' -fsSL "$repo/releases/download/$tag/SHA256SUMS.txt" -o "$download_dir/SHA256SUMS.txt"

    expected=$(awk -v name="$archive" '$2 == name { print $1 }' "$download_dir/SHA256SUMS.txt")
    actual=$(cd "$download_dir" && sha256sum -- "$archive")
    if [[ ! $expected =~ ^[[:xdigit:]]{64}$ || ${actual%% *} != "${expected,,}" ]]; then
        printf '%s\n' 'Zyra archive checksum did not match the release manifest.' >&2
        exit 1
    fi
    tar -xzf "$download_dir/$archive" -C "$download_dir" -- zyra
    [[ -f $download_dir/zyra && ! -L $download_dir/zyra ]]

    bin_dir=${PREFIX:-"$HOME/.local"}/bin
    install -d -- "$bin_dir"
    staged=$(mktemp "$bin_dir/.zyra.XXXXXX")
    install -m 0755 -- "$download_dir/zyra" "$staged"
    mv -fT -- "$staged" "$bin_dir/zyra"
    staged=''
    printf 'Installed Zyra %s to %s\n' "${tag#v}" "$bin_dir/zyra"
    case ":${PATH:-}:" in
        *":$bin_dir:"*) ;;
        *) printf 'Add %s to PATH to run zyra from your shell.\n' "$bin_dir" ;;
    esac
)
