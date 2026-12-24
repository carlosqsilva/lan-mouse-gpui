# faster to compile than `release`, use `just profile=release install` to change it
profile := "release-fast"

app := "target" / profile / "bundle/osx/Lan Mouse.app"

# list the commands
default:
    @just --list --unsorted

# build Lan Mouse
[linux]
build: deps
    cargo build --profile {{ profile }}

# build Lan Mouse
[macos]
build: deps
    cargo xtask bundle-macos --profile {{ profile }}

# build and run it, e.g. `just run --help`
[linux]
run *args: build
    target/{{ profile }}/lan-mouse {{ args }}

# build and run it, e.g. `just run --help`
[macos]
run *args: build
    "{{ app }}/Contents/MacOS/lan-mouse" {{ args }}

# build and install it to ~/.local, with icons and a menu entry
[linux]
install: build
    #!/bin/sh
    set -eu
    bin=$HOME/.local/bin/lan-mouse
    data=${XDG_DATA_HOME:-$HOME/.local/share}
    mkdir -p "${bin%/*}" "$data/icons/hicolor" "$data/applications"
    # a running program can be replaced, but not written to
    cp "target/{{ profile }}/lan-mouse" "$bin.new"
    mv -f "$bin.new" "$bin"
    cp -R resources/icons/hicolor/. "$data/icons/hicolor/"
    # the desktop may not look for programs in ~/.local/bin
    sed "s|^Exec=.*|Exec=\"$bin\"|" carlosqsilva.LanMouse.desktop \
        >"$data/applications/carlosqsilva.LanMouse.desktop"
    echo "Installed $bin. Quit Lan Mouse and open it again if it is running."

# build and install it to /Applications
[macos]
install: build
    #!/bin/sh
    set -eu
    app="/Applications/Lan Mouse.app"
    new="/Applications/.Lan Mouse.new.app"
    rm -rf "$new"
    ditto "{{ app }}" "$new"
    rm -rf "$app"
    mv "$new" "$app"
    echo "Installed $app. Quit Lan Mouse and open it again if it is running."
    echo "If it does not work, remove it from System Settings > Privacy & Security >"
    echo "Accessibility and allow it again."

# check for missing dependencies and show how to install them
[linux]
deps:
    #!/bin/sh
    has() { command -v "$1" >/dev/null 2>&1; }
    missing=
    has cc && has c++ || missing="$missing compiler"
    has pkg-config || missing="$missing pkg-config"
    for lib in fontconfig xkbcommon; do
        pkg-config --exists "$lib" 2>/dev/null || missing="$missing $lib"
    done
    if [ -n "$missing" ]; then
        if has pacman; then
            install="sudo pacman -S --needed"
            names="compiler=base-devel pkg-config=pkgconf fontconfig=fontconfig xkbcommon=libxkbcommon"
        elif has apt-get; then
            install="sudo apt install"
            names="compiler=build-essential pkg-config=pkg-config fontconfig=libfontconfig-dev xkbcommon=libxkbcommon-dev"
        elif has dnf; then
            install="sudo dnf install"
            names="compiler=gcc-c++ pkg-config=pkgconf-pkg-config fontconfig=fontconfig-devel xkbcommon=libxkbcommon-devel"
        else
            install=
        fi
        echo "Missing:$missing" >&2
        if [ -n "$install" ]; then
            for name in $names; do
                case " $missing " in
                    *" ${name%%=*} "*) install="$install ${name#*=}" ;;
                esac
            done
            echo "  $install" >&2
        else
            echo "  install them with the package manager of your system" >&2
        fi
    fi
    if ! has cargo; then
        echo "Missing: Rust" >&2
        echo "  curl -fsSL https://sh.rustup.rs | sh" >&2
        missing=1
    fi
    [ -z "$missing" ]

# check for missing dependencies and show how to install them
[macos]
deps:
    #!/bin/sh
    missing=
    need() {
        echo "Missing: $1" >&2
        echo "  $2" >&2
        missing=1
    }
    xcrun --find clang >/dev/null 2>&1 || need "Xcode command line tools" "xcode-select --install"
    command -v cargo >/dev/null || need "Rust" "curl -fsSL https://sh.rustup.rs | sh"
    command -v cargo-bundle >/dev/null || need "cargo-bundle" "cargo install --locked cargo-bundle"
    [ -z "$missing" ]
