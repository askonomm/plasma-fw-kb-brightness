#!/bin/sh
# Download and install a published release. No Git or Rust toolchain required.
set -eu

main() {
    if [ "$#" -gt 1 ]; then
        echo "Usage: sh install.sh [vVERSION]" >&2
        return 1
    fi
    case "${1:-}" in
        -h|--help)
            echo "Usage: sh install.sh [vVERSION] (default: latest stable release)"
            return 0
            ;;
    esac
    if [ "$(uname -s)" != Linux ]; then
        echo "This installer only supports Linux." >&2
        return 1
    fi
    case "$(uname -m)" in
        x86_64|amd64) arch=amd64 ;;
        aarch64|arm64) arch=arm64 ;;
        *) echo "Unsupported architecture: $(uname -m)" >&2; return 1 ;;
    esac
    for command in curl tar sha256sum awk install mktemp systemctl modprobe; do
        if ! command -v "$command" >/dev/null 2>&1; then
            echo "Required command not found: $command" >&2
            return 1
        fi
    done
    if [ "$(id -u)" != 0 ] && ! command -v sudo >/dev/null 2>&1; then
        echo "Run as root or install sudo." >&2
        return 1
    fi

    repo=https://github.com/askonomm/plasma-fw-kb-brightness
    version=${1:-}
    if [ -z "$version" ]; then
        # Resolve once so the archive and checksum always come from the same tag.
        latest=$(curl --fail --silent --show-error --location --proto '=https' \
            --proto-redir '=https' --output /dev/null --write-out '%{url_effective}' \
            "$repo/releases/latest")
        case "$latest" in
            "$repo/releases/tag/"*) version=${latest##*/} ;;
            *) echo "Could not resolve the latest release." >&2; return 1 ;;
        esac
    fi
    case "$version" in
        *[!a-zA-Z0-9._-]*|"") echo "Invalid release tag: $version" >&2; return 1 ;;
        v*) ;;
        *) echo "Release tags must start with v." >&2; return 1 ;;
    esac

    name=kde-plasma-framework-keyboard-brightness
    asset="$name-linux-$arch.tar.gz"
    url="$repo/releases/download/$version"
    work=$(mktemp -d)
    trap 'rm -rf "$work"' 0
    trap 'exit 1' HUP INT TERM
    echo "Downloading $version for Linux $arch..."
    curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
        "$url/$asset" --output "$work/$asset"
    curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
        "$url/$asset.sha256" --output "$work/$asset.sha256"
    # Check only the expected archive, not arbitrary paths in a checksum file.
    expected=$(awk -v asset="$asset" '$2 == asset { print $1 }' "$work/$asset.sha256")
    if [ "${#expected}" != 64 ]; then
        echo "Invalid checksum for $asset." >&2
        return 1
    fi
    (cd "$work" && printf '%s  %s\n' "$expected" "$asset" | sha256sum -c -)
    tar -xzf "$work/$asset" -C "$work" \
        "$name" "$name.service" "$name.modules-load.conf"

    # Privilege escalation is only needed after downloads and verification.
    if [ "$(id -u)" != 0 ]; then
        sudo -v
    fi
    as_root install -Dm755 "$work/$name" "/usr/local/bin/$name"
    as_root install -Dm644 "$work/$name.service" "/etc/systemd/system/$name.service"
    as_root install -Dm644 "$work/$name.modules-load.conf" "/etc/modules-load.d/$name.conf"
    as_root modprobe uleds
    as_root systemctl daemon-reload
    as_root systemctl enable "$name.service"
    as_root systemctl restart "$name.service"
    echo "Installed $version and started $name.service."
    echo "Log out and back in, or restart PowerDevil, if Plasma does not show the slider."
}

as_root() {
    if [ "$(id -u)" = 0 ]; then
        "$@"
    else
        sudo "$@"
    fi
}

# Keep execution at the end so a truncated piped download won't start installing.
main "$@"
