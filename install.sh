#!/bin/sh
# Installs, updates or removes Lan Mouse on Linux and macOS:
#
#   curl -fsSL https://raw.githubusercontent.com/carlosqsilva/lan-mouse-gpui/main/install.sh | sh
#
# On Linux it is installed for the current user, so it needs no administrator
# rights.

set -eu

REPO=carlosqsilva/lan-mouse-gpui
APP_ID=carlosqsilva.LanMouse

BIN_DIR=$HOME/.local/bin
BIN=$BIN_DIR/lan-mouse
DATA_DIR=${XDG_DATA_HOME:-$HOME/.local/share}
ICON_DIR=$DATA_DIR/icons/hicolor
DESKTOP_FILE=$DATA_DIR/applications/$APP_ID.desktop
CONFIG_DIR=${XDG_CONFIG_HOME:-$HOME/.config}
# created by the app for "Start at login"
AUTOSTART_FILE=$CONFIG_DIR/autostart/$APP_ID.desktop
MAC_APP="/Applications/Lan Mouse.app"

say() {
    printf '%s\n' "$*"
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

has() {
    command -v "$1" >/dev/null 2>&1
}

fetch() {
    curl -fsSL --retry 2 "$@"
}

# Prints "update" or "remove". The script itself is read from stdin, so the
# answer has to come from the terminal.
ask_action() {
    if ! (: </dev/tty) 2>/dev/null; then
        echo update
        return
    fi
    while :; do
        printf 'Update or remove it? [U/r] ' >/dev/tty
        read -r answer </dev/tty || die 'cancelled'
        case $answer in
            '' | [Uu] | [Uu]pdate) echo update && return ;;
            [Rr] | [Rr]emove) echo remove && return ;;
        esac
    done
}

# Prints the address and checksum of the file $1 in the newest release that
# has it. Builds of the main branch are only used if there is no stable one.
# GitHub does not list them by date.
find_asset() {
    for query in releases/latest 'releases?per_page=30'; do
        # shellcheck disable=SC2020 # one character per line break
        fetch "https://api.github.com/repos/$REPO/$query" 2>/dev/null |
            tr ',{}' '\n\n\n' |
            awk -F '"' -v name="$1" '
                $2 == "published_at" { date = $4 }
                $2 == "digest" { digest = $4 }
                $2 == "browser_download_url" {
                    n = split($4, path, "/")
                    if (path[n] == name && date > newest) {
                        newest = date
                        asset = $4 " " digest
                    }
                    digest = ""
                }
                END { if (asset) print asset }' |
            grep . && return
    done
    return 1
}

# Downloads the file $1 of the newest release to $2 and sets `tag`.
download() {
    asset=$(find_asset "$1") ||
        die "could not find $1 at https://github.com/$REPO/releases"
    url=${asset%% *}
    digest=${asset#* }
    tag=${url%/*}
    tag=${tag##*/}

    say "Downloading Lan Mouse $tag ..."
    fetch "$url" -o "$2" || die "could not download $url"
    case $digest in
        sha256:*)
            if has sha256sum; then
                sum=$(sha256sum "$2")
            else
                sum=$(shasum -a 256 "$2")
            fi
            [ "${sum%% *}" = "${digest#sha256:}" ] ||
                die "the download is damaged, please try again"
            ;;
    esac
}

refresh_desktop() {
    # only where a cache exists, icons are found without it as well
    if [ -f "$ICON_DIR/icon-theme.cache" ] && has gtk-update-icon-cache; then
        gtk-update-icon-cache -qtf "$ICON_DIR" || true
    fi
    if has update-desktop-database; then
        update-desktop-database -q "$DATA_DIR/applications" || true
    fi
    if has kbuildsycoca6; then
        kbuildsycoca6 >/dev/null 2>&1 || true
    fi
}

is_running() {
    has pgrep && pgrep -u "$(id -u)" -x lan-mouse >/dev/null
}

after_remove() {
    say "Lan Mouse was removed."
    if [ -d "$CONFIG_DIR/lan-mouse" ]; then
        say "Your settings are still in $CONFIG_DIR/lan-mouse"
    fi
    if is_running; then
        say "It is still running until you quit it in the $1."
    fi
}

remove_linux() {
    rm -f "$BIN" "$DESKTOP_FILE" "$AUTOSTART_FILE"
    if [ -d "$ICON_DIR" ]; then
        find "$ICON_DIR" -type f \
            \( -name "$APP_ID.*" -o -name "$APP_ID-*" \) -exec rm -f {} +
    fi
    refresh_desktop
    after_remove "system tray"
}

install_linux() {
    has tar || die "tar is required"

    mkdir -p "$BIN_DIR"
    tmp=$(mktemp -d)
    # next to the final place, so that moving it there can't fail halfway
    new=$BIN_DIR/.lan-mouse.$$
    trap 'rm -rf "$tmp" "$new"' EXIT
    trap 'exit 1' HUP INT TERM

    download "lan-mouse-linux-$arch.AppImage" "$new"
    # the icons and desktop entry of the same version
    fetch "https://github.com/$REPO/archive/refs/tags/$tag.tar.gz" -o "$tmp/source.tar.gz" ||
        die "could not download the icons"
    mkdir "$tmp/source"
    tar -xzf "$tmp/source.tar.gz" -C "$tmp/source" --strip-components=1

    chmod 755 "$new"
    "$new" --version >/dev/null ||
        die "this build does not run on your system, nothing was changed"

    mkdir -p "$ICON_DIR" "$DATA_DIR/applications"
    cp -R "$tmp/source/resources/icons/hicolor/." "$ICON_DIR/"
    # the desktop may not look for programs in ~/.local/bin
    awk -v exec="Exec=\"$BIN\"" '/^Exec=/ { print exec; next } { print }' \
        "$tmp/source/$APP_ID.desktop" >"$tmp/desktop"
    cp "$tmp/desktop" "$DESKTOP_FILE"
    mv -f "$new" "$BIN"
    refresh_desktop

    say "Lan Mouse $tag is installed. Open it from the application menu."
    if is_running; then
        say "The previous version is still running: quit it in the system tray first."
    fi
    case ":$PATH:" in
        *":$BIN_DIR:"*) ;;
        *) say "To use the lan-mouse command in a terminal, add $BIN_DIR to your PATH." ;;
    esac
}

install_macos() {
    [ "$arch" = arm64 ] || die "there is only a build for Apple silicon"
    [ -w "${MAC_APP%/*}" ] || die "you are not allowed to change ${MAC_APP%/*}"

    tmp=$(mktemp -d)
    new=${MAC_APP%/*}/.lan-mouse.$$
    trap 'rm -rf "$tmp" "$new"' EXIT
    trap 'exit 1' HUP INT TERM

    download lan-mouse-macos-arm64.zip "$tmp/app.zip"
    ditto -x -k "$tmp/app.zip" "$new"
    app="$new/Lan Mouse.app"
    "$app/Contents/MacOS/lan-mouse" --version >/dev/null ||
        die "this build does not run on your system, nothing was changed"
    rm -rf "$MAC_APP"
    mv "$app" "$MAC_APP"

    say "Lan Mouse $tag is installed in $MAC_APP"
    if is_running; then
        say "The previous version is still running: quit it in the menu bar first."
    fi
    say "It needs your permission in System Settings > Privacy & Security > Accessibility."
    if [ "$action" = update ]; then
        say "If it does not work after the update, remove it from that list and allow it again."
    fi
}

remove_macos() {
    rm -rf "$MAC_APP"
    after_remove "menu bar"
    say "If it is still listed in System Settings > General > Login Items, remove it there."
}

main() {
    case $(uname -s) in
        Linux) os=linux installed=$BIN ;;
        Darwin) os=macos installed=$MAC_APP ;;
        *) die "this script is for Linux and macOS" ;;
    esac
    case $(uname -m) in
        x86_64 | amd64) arch=amd64 ;;
        aarch64 | arm64) arch=arm64 ;;
        *) die "there is no build for $(uname -m)" ;;
    esac
    if [ "$(id -u)" = 0 ]; then
        die "run this without sudo, it installs Lan Mouse for your user"
    fi
    has curl || die "curl is required"

    action=install
    if [ -e "$installed" ]; then
        say "Lan Mouse is already installed in $installed"
        action=$(ask_action)
    fi
    case $action in
        remove) "remove_$os" ;;
        *) "install_$os" ;;
    esac
}

# at the end, so that nothing runs if the download of this script is incomplete
main
