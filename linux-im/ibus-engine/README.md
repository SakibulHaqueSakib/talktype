# TalkType on GNOME Wayland

Build the core workspace in release mode. The desktop crate uses the IBus 1.5.29 development headers and dynamically links libibus. Register the engine for your login account from the checkout.

```sh
python3 linux-im/ibus-engine/install.py core/target/release/talktype-dictate
```

The installer writes `$XDG_DATA_HOME/ibus/component/talktype.xml` (by default `~/.local/share/ibus/component/talktype.xml`) with the absolute binary path. Use `--models /path/to/models/cache` if the binary should load models outside its build checkout.

IBus 1.5.29 only scans the system component directory by default. For a systemd-managed GNOME session, add the following to `~/.config/environment.d/60-talktype-ibus.conf` and sign out and back in. Use your chosen data directory if it differs from the default. Preserve any existing component directories in the path.

```ini
IBUS_COMPONENT_PATH=${HOME}/.local/share/ibus/component:/usr/share/ibus/component
```

If your session starts IBus another way, set that variable in the environment of the IBus daemon. Use `ibus list-engine --name-only` to check that it lists `talktype`.

In GNOME **Settings → Keyboard → Input Sources**, add **TalkType** (listed under English), then select it with **Super+Space**. Focus a text field and use **Ctrl+Shift+Space** to start or stop. Hold **Right Ctrl** while speaking a command. The currently focused input source must be TalkType. A password or PIN field is refused before recording starts.

The XML starts `talktype-dictate --ibus-engine` on demand. The desktop service can also supply the same IBus component if it starts first. Keep one TalkType process per IBus daemon.

The engine clears inline preedit and ends recording when the input context loses focus. Erase and undo require surrounding text from the same context and caret. The GTK IBus modules may omit the selection anchor, so the engine also checks the focused widget over AT-SPI before editing. If a GTK client delays its post-edit IBus update until the next key, TalkType re-reads the same widget over AT-SPI and requires IBus to catch up before another edit. Clients that lack surrounding text are refused.

The line-break command forwards Shift+Return. The GTK 4 IBus module drops forwarded non-text keys, so this route commits a newline through that module.

Run the GTK 3 and GTK 4 test from the checkout after building the release binary. It uses Xvfb, a private D-Bus session, IBus and AT-SPI, the GTK IBus modules, and Python GObject introspection for GTK and IBus.

```sh
/usr/bin/python3 -B linux-im/ibus-engine/live_ibus.py
```
