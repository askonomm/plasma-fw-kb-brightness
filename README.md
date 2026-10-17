# KDE Plasma Framework Keyboard Brightness

A native Linux bridge that makes the Framework Laptop 16 keyboard/numpad backlight available to KDE Plasma's Brightness and Color widget.

The Framework keyboard/numpad runs QMK and exposes brightness through the VIA raw-HID protocol rather than the standard Linux LED interface. This daemon creates a virtual `framework::kbd_backlight` LED with the kernel's `uleds` driver and translates brightness changes in both directions.

## How it works

1. Discovers a supported Framework Laptop 16 keyboard by USB vendor/product ID and verifies its QMK raw-HID report descriptor.
2. Reads and writes brightness with VIA's QMK backlight channel.
3. Registers `/sys/class/leds/framework::kbd_backlight` with brightness range `0..255`.
4. Plasma and UPower see that device as a normal keyboard backlight.
5. Polls the modules so brightness changes made with `Fn`+`Space`, are reflected in Plasma.
6. Turns off the backlight breathing effect whenever a module reports it, for example after the breathing toggle key was pressed.

Plasma shows a single keyboard backlight slider, so the keyboard and the numpad share it: the slider sets both, and a brightness change on one module is copied to the other. At startup the numpad takes over the keyboard's brightness. Modules attached or detached while the daemon runs are picked up within a few seconds.

Supported modules:

| Module | USB ID |
|---|---|
| ANSI keyboard | `32ac:0012` |
| ISO keyboard | `32ac:0018` |
| JIS keyboard | `32ac:0019` |
| Numpad | `32ac:0014` |

## Requirements

- Framework Laptop 16 keyboard and/or numpad module with stock QMK/VIA-compatible firmware
- Linux kernel with `CONFIG_LEDS_USER`/the `uleds` module
- KDE Plasma and UPower
- Rust toolchain, GCC, Make, and `pkg-config` to build
- `sudo` access to install the system service

## Install

### From a release (recommended)

On Linux x86-64 or ARM64, install the latest stable release without Git, Rust, or Make:

```sh
curl -fsSL https://git.nmm.ee/asko/plasma-fw-kb-brightness/raw/branch/master/install.sh | sh
```

The installer requires `curl`, `tar` with gzip support, `sha256sum`, standard Linux utilities, systemd, and `modprobe`. It downloads the architecture-specific archive, verifies its SHA-256 checksum, installs the executable and service configuration, loads `uleds`, and enables/restarts the service. It uses `sudo` for installation unless already running as root. Checksums detect corruption; they are not independent signatures of the release.

To inspect the script first or install a specific version:

```sh
curl -fsSL https://git.nmm.ee/asko/plasma-fw-kb-brightness/raw/branch/master/install.sh -o install.sh
# Review install.sh before running it.
sh install.sh v0.1.0
```

Rerun the installer to upgrade. Release archives contain statically linked musl executables, the systemd service, module-load configuration, and license. The same Framework hardware, kernel, and Plasma requirements still apply; an ARM64 build does not imply support for other keyboard hardware.

### Build from source

After cloning this repository:

```bash
make install
```

This builds the release binary, installs it to `/usr/local/bin`, loads `uleds`, and enables the system service immediately. Log out and back in, or restart PowerDevil, if Plasma does not refresh the slider automatically.

### Check status

```bash
systemctl status kde-plasma-framework-keyboard-brightness.service
journalctl -u kde-plasma-framework-keyboard-brightness.service -f
```

The virtual device should report a valid range:

```bash
cat /sys/class/leds/framework::kbd_backlight/max_brightness
cat /sys/class/leds/framework::kbd_backlight/brightness
```

## Uninstall

```bash
make uninstall
```

The virtual LED disappears when the service stops. The uninstall target removes the binary, service, and module-load configuration. It does not unload `uleds`, because another process may be using it; the unused module will disappear after reboot.

If you installed from a release and have no checkout:

```sh
sudo systemctl disable --now kde-plasma-framework-keyboard-brightness.service
sudo rm -f /usr/local/bin/kde-plasma-framework-keyboard-brightness \
  /etc/systemd/system/kde-plasma-framework-keyboard-brightness.service \
  /etc/modules-load.d/kde-plasma-framework-keyboard-brightness.conf
sudo systemctl daemon-reload
```

## Development

```bash
cargo test
cargo build
make build
python3 -m unittest discover -s tests
```

Running the daemon manually requires root because Fedora restricts `/dev/uleds` and `/dev/hidraw*`:

```bash
sudo target/debug/kde-plasma-framework-keyboard-brightness
```

### Publishing a release

Configure a repository Actions secret named `RELEASE_TOKEN` with permission to write repository releases. Push a version tag from a commit containing the release workflow:

```sh
git tag v0.1.0
git push origin v0.1.0
```

The Forgejo workflow tests the project, builds Linux AMD64 and ARM64 executables, and publishes two `.tar.gz` archives with matching `.sha256` files. Tags containing `-` (such as `v0.2.0-rc.1`) are marked as prereleases; the installer's default selects the latest stable release. Use version tags containing only letters, digits, dots, underscores, and hyphens.

New releases remain drafts until all uploads succeed. Rerunning the workflow replaces only its four named assets, preserving release notes and unrelated attachments. No release deletion is needed.

To build the same archives locally:

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
sh scripts/build-release.sh
```

Artifacts are written to `target/release-assets/`. Python 3 is only needed for the publishing script and installer/publisher tests, not for installation.

## Safety

- The daemon accepts only Framework's keyboard USB IDs and the exact QMK raw-HID descriptor.
- Brightness updates are volatile VIA commands, avoiding EEPROM writes and flash wear while dragging the slider.
- The systemd service restricts device access to `uleds` and hidraw and applies filesystem and process hardening.
- No keyboard firmware modification is required.

## License

MIT
