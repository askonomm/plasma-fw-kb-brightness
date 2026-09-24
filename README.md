# KDE Plasma Framework Keyboard Brightness

A native Linux bridge that makes the Framework Laptop 16 keyboard backlight available to KDE Plasma's Brightness and Color widget.

The Framework keyboard runs QMK and exposes brightness through the VIA raw-HID protocol rather than the standard Linux LED interface. This daemon creates a virtual `framework::kbd_backlight` LED with the kernel's `uleds` driver and translates brightness changes in both directions.

## How it works

1. Discovers a supported Framework Laptop 16 keyboard by USB vendor/product ID and verifies its QMK raw-HID report descriptor.
2. Reads and writes brightness with VIA's QMK backlight channel.
3. Registers `/sys/class/leds/framework::kbd_backlight` with brightness range `0..255`.
4. Plasma and UPower see that device as a normal keyboard backlight.
5. Polls the keyboard so brightness changes made with `Fn`+`Space` are reflected in Plasma.

Supported keyboard modules:

| Module | USB ID |
|---|---|
| ANSI | `32ac:0012` |
| ISO | `32ac:0018` |
| JIS | `32ac:0019` |

## Requirements

- Framework Laptop 16 keyboard with stock QMK/VIA-compatible firmware
- Linux kernel with `CONFIG_LEDS_USER`/the `uleds` module
- KDE Plasma and UPower
- Rust toolchain, GCC, Make, and `pkg-config` to build
- `sudo` access to install the system service

## Install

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

## Development

```bash
cargo test
cargo build
make build
```

Running the daemon manually requires root because Fedora restricts `/dev/uleds` and `/dev/hidraw*`:

```bash
sudo target/debug/kde-plasma-framework-keyboard-brightness
```

## Safety

- The daemon accepts only Framework's keyboard USB IDs and the exact QMK raw-HID descriptor.
- Brightness updates are volatile VIA commands, avoiding EEPROM writes and flash wear while dragging the slider.
- The systemd service restricts device access to `uleds` and hidraw and applies filesystem and process hardening.
- No keyboard firmware modification is required.

## License

MIT
