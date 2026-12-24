# Lan Mouse

[![CI](https://github.com/carlosqsilva/lan-mouse-gpui/actions/workflows/rust.yml/badge.svg)](https://github.com/carlosqsilva/lan-mouse-gpui/actions/workflows/rust.yml) [![Release](https://github.com/carlosqsilva/lan-mouse-gpui/actions/workflows/release.yml/badge.svg)](https://github.com/carlosqsilva/lan-mouse-gpui/actions/workflows/release.yml)

This is a fork of [feschber/lan-mouse](https://github.com/feschber/lan-mouse) for MacOS on Apple silicon and KDE Plasma on Wayland.

Lan Mouse is a *cross-platform* mouse and keyboard sharing software similar to universal-control on Apple devices.
It allows for using multiple PCs via a single set of mouse and keyboard.
This is also known as a Software KVM switch.

Goal of this project is to be an open-source alternative to proprietary tools like [Synergy 2/3](https://symless.com/synergy), [Share Mouse](https://www.sharemouse.com/de/)
and other open source tools like [Deskflow](https://github.com/deskflow/deskflow) or [Input Leap](https://github.com/input-leap) (Synergy fork).

Focus lies on performance, ease of use and a maintainable implementation that can be expanded to support additional backends for e.g. Android, iOS, ... in the future.

***blazingly fast™*** because it's written in rust.

<picture>
    <source media="(prefers-color-scheme: dark)" srcset="/screenshots/dark.png?raw=true">
    <source media="(prefers-color-scheme: light)" srcset="/screenshots/light.png?raw=true">
    <img alt="Screenshot of Lan-Mouse" src="/screenshots/dark.png" width="480">
</picture>


## Encryption

Lan Mouse encrypts all network traffic using DTLS 1.2, implemented by [dimpl](https://crates.io/crates/dimpl).
There are currently no mitigations in place for timing side-channel attacks.

## OS Support

This fork supports
- KDE Plasma >= 6.1 on Wayland
- MacOS

GNOME >= 45 offers the same `libei` interface as KDE, but is not tested.
Windows, X11 and wlroots based compositors are not supported. Use
[upstream Lan Mouse](https://github.com/feschber/lan-mouse) for those.

For more detailed information about os support see [Detailed OS Support](#detailed-os-support)

### Android & IOS

A proof of concept for an Android / IOS Application by [rohitsangwan01](https://github.com/rohitsangwan01) can be found [here](https://github.com/rohitsangwan01/lan-mouse-mobile).
It can be used as a remote control for any device supported by Lan Mouse.

## Installation

```sh
curl -fsSL https://raw.githubusercontent.com/carlosqsilva/lan-mouse-gpui/main/install.sh | sh
```

This installs the latest release for your system:
- **Linux** (`amd64` and `arm64`): for your user in `~/.local`, with an entry in the application menu.
- **MacOS** (Apple silicon): in `/Applications`. Grant the Accessibility permission when Lan Mouse asks for it.

Run the same command again to update or remove Lan Mouse. Your settings in `~/.config/lan-mouse` are kept.

> [!NOTE]
> Depending on your system, you may have to allow UDP port `4242` in the firewall, or the port you selected in
> Lan Mouse. This is not needed if no firewall is active, as on many Linux systems. Otherwise, use e.g.
> `sudo ufw allow 4242/udp` for `ufw`, or for `firewalld`:
> ```sh
> sudo firewall-cmd --permanent --add-port=4242/udp && sudo firewall-cmd --reload
> ```

### Without the script

<details>
    <summary>Linux</summary>

The [releases section](https://github.com/carlosqsilva/lan-mouse-gpui/releases) has an AppImage and a plain binary,
each for `amd64` and `arm64`. To run the AppImage:

```sh
chmod +x lan-mouse-linux-amd64.AppImage
./lan-mouse-linux-amd64.AppImage
```

Both need `libxkbcommon`, which is already installed on systems with KDE Plasma.
See [Manual Installation](#manual-installation) for the icons, desktop entry and firewall.
</details>

<details>
    <summary>MacOS</summary>

- Download `lan-mouse-macos-arm64.zip` from the [releases section](https://github.com/carlosqsilva/lan-mouse-gpui/releases) (Apple silicon only)
- Unzip it
- Remove the quarantine with `xattr -rd com.apple.quarantine "Lan Mouse.app"`.
  The app is not notarized by Apple, so macOS otherwise refuses to open it, saying that it could not be checked for malware.
  Alternatively, try to open it once and then click "Open Anyway" in System Settings → Privacy & Security.
- Launch the app
- Use the menu bar item to open the settings window or quit Lan Mouse. Bundled macOS builds run as a menu bar app and do not keep a Dock icon visible.
- Grant accessibility permissions in System Preferences

</details>

### Manual Installation

<details>
    <summary>Install the files yourself or compile from source</summary>

The `lan-mouse` binary can be downloaded from the releases page or compiled from source (see below).
For compiling, first [install the necessary dependencies](#dependencies--compiling-from-source).

#### Installing desktop file, app icon and firewall rules (optional)
```sh
# install lan-mouse (replace path/to/ with the correct path)
sudo cp path/to/lan-mouse /usr/local/bin/

# install app icon and tray icon
sudo mkdir -p /usr/local/share/icons
sudo cp -r resources/icons/hicolor /usr/local/share/icons

# install desktop entry
sudo mkdir -p /usr/local/share/applications
sudo cp carlosqsilva.LanMouse.desktop /usr/local/share/applications

# when using firewalld: install firewall rule
sudo cp firewall/lan-mouse.xml /etc/firewalld/services
# -> enable the service in firewalld settings
```

Instead of downloading from the releases, the `lan-mouse` binary
can be easily compiled via cargo:

#### Compiling and installing manually:
```sh
# compile in release mode
cargo build --release

# install lan-mouse
sudo cp target/release/lan-mouse /usr/local/bin/
```

#### Compiling and installing via cargo:
```sh
# run in the root of this repository, will end up in ~/.cargo/bin
cargo install --path .
```

#### Conditional compilation
Support for other platforms is omitted automatically based on the active
rust toolchain.

Additionally, available backends and frontends can be configured manually via
[cargo features](https://doc.rust-lang.org/cargo/reference/features.html).

E.g. the following command produces an executable without the graphical frontend, which is based on [GPUI](https://www.gpui.rs):
```sh
cargo build --no-default-features --features libei_capture,libei_emulation
```

For a detailed list of available features, checkout the [Cargo.toml](./Cargo.toml)
</details>



## Development

### Git pre-commit hook

This repository includes a local git hooks directory `.githooks/` with a `pre-commit` script that enforces formatting, lints, and tests before allowing a commit.  It is optional to enable it, but it will prevent you from committing code with failing unit tests or that needs clippy/fmt fixes. To enable the hook locally:

1. Make the hook executable:

```sh
chmod +x .githooks/pre-commit
```

2. Point git to the hooks directory (one-time per clone):

```sh
git config core.hooksPath .githooks
```

The `pre-commit` script runs `cargo fmt --all` (and fails if files were modified), `cargo clippy --workspace --all-targets --all-features -- -D warnings`, and `cargo test --workspace --all-features`.

### Dependencies & Compiling from Source
<details>
    <summary>MacOS</summary>

```sh
# Install dependencies
cargo install --locked cargo-bundle
# Create the .app bundle: runs `cargo bundle`, adds the icons and signs the app.
# Pass --release for a release build, or --profile release-fast for an optimized
# local build that compiles faster.
cargo xtask bundle-macos
```
</details>

<details>
    <summary>Ubuntu and derivatives</summary>

```sh
sudo apt install build-essential pkg-config libfontconfig-dev libxkbcommon-dev
```
</details>

<details>
    <summary>Arch and derivatives</summary>

```sh
sudo pacman -S base-devel fontconfig libxkbcommon
```
</details>

<details>
    <summary>Fedora and derivatives</summary>

```sh
sudo dnf install gcc gcc-c++ pkgconf fontconfig-devel libxkbcommon-devel
```
</details>

## Usage
<details>
    <summary>Graphical Frontend</summary>

By default the graphical frontend will open when running `lan-mouse`.

Closing the window keeps Lan Mouse running in the background. Reopen the window or quit from the menu bar (MacOS) or the system tray (Linux).
Without a system tray, closing the window quits.

To start it whenever you log in, turn on `Start at login` in the tab "This computer". It then runs in the background
without opening the window.

To connect a device you want to control, simply click the `Add` button and enter the hostname
of the device.

Drag the device to where it is, next to the screens of your computer. Several devices can share a side. To place one
along an entire side instead, choose its `Position` or click `Use whole side` in its settings. The size of a device is
known once it was connected. The same goes for the name in
parentheses, which is the one you gave the device when allowing it to control this computer.

Arranging them on one computer is enough: if the other one has this computer in its list too and allows it to connect,
it is updated to match.

KDE asks whether Lan Mouse may capture input when it starts. To be asked only once, tick
`Allow the application to do this without asking next time` before clicking `Allow`.

The cursor enters the other device at the same relative height (or width) where it left this one, if both run
a version supporting this.

When you first move the cursor to it, the *remote* device asks whether your *local* device may control it.
Click `Allow` there if the fingerprint, of the form "aa:bb:cc:...", is the one shown on your *local* device
under "Fingerprint" in the tab "This computer". It can also be entered in advance with the `Add fingerprint` button.

Your *local* device also remembers the fingerprint of the *remote* device when it connects for the first time.
If another one answers later, Lan Mouse does not connect, as that device could see what you type. The list of devices
shows the new fingerprint. If it matches the one shown on the *remote* device, e.g. because Lan Mouse was set up again
there, click `Trust new fingerprint` or use `lan-mouse cli trust-fingerprint <id> <fingerprint>`.

Authorized devices can be persisted using the configuration file (see [Configuration](#configuration)).

If the device still can not be entered, make sure you have UDP port `4242` (or the one selected) opened up in your firewall.
</details>

<details>
    <summary>Command Line Interface</summary>

The cli interface can be accessed by passing `cli` as a commandline argument.
Use
```sh
lan-mouse cli help
```
 to list the available commands and
```sh
lan-mouse cli <cmd> help
```
for information on how to use a specific command.

</details>

<details>
    <summary>Daemon Mode</summary>

Lan Mouse can be launched in daemon mode to keep it running in the background (e.g. for use in a systemd-service).

To do so, use the `daemon` subcommand:

```sh
lan-mouse daemon
```
</details>

<details>
    <summary>Logs</summary>

Lan Mouse logs to the terminal it is started from.

The log level is set with the environment variable `LAN_MOUSE_LOG_LEVEL`
(`error`, `warn`, `info`, `debug` or `trace`).
</details>

## Systemd Service

In order to start lan-mouse with a graphical session automatically,
the [systemd-service](service/lan-mouse.service) can be used:

Copy the file to `~/.config/systemd/user/` and enable the service:

```sh
cp service/lan-mouse.service ~/.config/systemd/user
systemctl --user daemon-reload
systemctl --user enable --now lan-mouse.service
```
> [!Important]
> Make sure to point `ExecStart=/usr/bin/lan-mouse daemon` to the actual `lan-mouse` binary (in case it is not under `/usr/bin`, e.g. when installed manually.


## Configuration
To automatically load clients on startup, the file `$XDG_CONFIG_HOME/lan-mouse/config.toml` is parsed.
`$XDG_CONFIG_HOME` defaults to `~/.config/`.

To create this file you can copy the following example config:

### Example config
> [!TIP]
> key symbols in the release bind are named according
> to their names in [input-event/src/scancode.rs#L172](input-event/src/scancode.rs#L176).
> This is bound to change

```toml
# example configuration

# configure release bind
release_bind = [ "KeyA", "KeyS", "KeyD", "KeyF" ]

# optional port (defaults to 4242)
port = 4242

# list of authorized tls certificate fingerprints that
# are accepted for incoming traffic
[authorized_fingerprints]
"bc:05:ab:7a:a4:de:88:8c:2f:92:ac:bc:b8:49:b8:24:0d:44:b3:e6:a4:ef:d7:0b:6c:69:6d:77:53:0b:14:80" = "iridium"

# define a client on the right side with host name "iridium"
[[clients]]
# position (left | right | top | bottom)
position = "right"
# optional part of that side occupied by the client, from 0 (top / left end)
# to 1 (bottom / right end), defaults to the entire side
# (set by dragging the client in the window)
range = [0.0, 0.5]
# hostname
hostname = "iridium"
# activate this client immediately when lan-mouse is started
activate_on_startup = true
# optional list of (known) ip addresses
ips = ["192.168.178.156"]

# define a client on the left side with IP address 192.168.178.189
[[clients]]
position = "left"
# The hostname is optional: When no hostname is specified,
# at least one ip address needs to be specified.
hostname = "thorium"
# ips for ethernet and wifi
ips = ["192.168.178.189", "192.168.178.172"]
# optional port
port = 4242
```

Where `left` can be either `left`, `right`, `top` or `bottom`.

Multiple clients can be active on the same side if their `range`s don't overlap. The whole edge of the client is
mapped to its range. A range can extend past 0 and 1, e.g. `[-0.2, 1.1]`, for a client that is larger than the side
next to it. The range can also be changed with `lan-mouse cli set-range <id> <start> <end>`.

If two devices have each other as a client, moving one of them also updates the other one, see
[Keeping the arrangement in sync](DOC.md#keeping-the-arrangement-in-sync). `placed_at` is saved to know which change is
the latest. Changes to the config file itself are not sent to other devices.

Lan Mouse also saves the screen sizes of each client as `displays` and its `fingerprint`, to show it and the name given
to that fingerprint while it is not connected. Only a device with this fingerprint is connected to.
These are updated automatically. Without a `fingerprint`, the next device that answers is accepted.

## Roadmap
- [x] Graphical frontend (GPUI)
- [x] respect xdg-config-home for config file location.
- [x] IP Address switching
- [x] Liveness tracking Automatically ungrab mouse when client unreachable
- [x] Liveness tracking: Automatically release keys, when server offline
- [x] MacOS KeyCode Translation
- [x] Libei Input Capture
- [x] MacOS Input Capture
- [x] Encryption
- [ ] Latency measurement and visualization
- [ ] Bandwidth usage measurement and visualization
- [ ] Clipboard support


## Detailed OS Support

In order to use a device for sending events, an **input-capture** backend is required, while receiving events requires
a supported **input-emulation** *and* **input-capture** backend.

A suitable backend is chosen automatically based on the active desktop environment / compositor.

The following sections detail the emulation and capture backends provided by lan-mouse and their support in desktop environments / operating systems.

### Input Emulation Support

| Desktop / Backend         | libei                    | macos                    |
|---------------------------|--------------------------|--------------------------|
| Wayland (KDE)             | :heavy_check_mark:       |                          |
| MacOS                     |                          | :heavy_check_mark:       |

- `libei`: This backend uses [libei](https://gitlab.freedesktop.org/libinput/libei) through the [remote-desktop portal](https://flatpak.github.io/xdg-desktop-portal/#gdbus-org.freedesktop.portal.RemoteDesktop).
- `macos`: Backend for MacOS.

### Input Capture Support

| Desktop / Backend         | libei                    | macos                    |
|---------------------------|--------------------------|--------------------------|
| Wayland (KDE)             | :heavy_check_mark:       |                          |
| MacOS                     |                          | :heavy_check_mark:       |

- `libei`: This backend uses [libei](https://gitlab.freedesktop.org/libinput/libei) through the input-capture portal. In the configuration it is called `input-capture-portal`.
- `macos`: Backend for input capture on MacOS.
