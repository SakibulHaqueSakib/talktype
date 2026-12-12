# TalkType 0.1.2 for Linux x86_64

Built and tested on Ubuntu 24.04 x86_64. Both files need glibc 2.39 or newer.

## Install and launch

**Debian package**

```sh
sudo apt install ./talktype-0.1.2-x86_64.deb
```

Open **TalkType** from the app menu.

**AppImage**

```sh
chmod +x talktype-0.1.2-x86_64.AppImage
./talktype-0.1.2-x86_64.AppImage
```

Running the AppImage directly may require FUSE 2 (`libfuse2t64` on Ubuntu 24.04, `libfuse2` on older systems). On a machine without FUSE, run `./talktype-0.1.2-x86_64.AppImage --appimage-extract`, then `./squashfs-root/AppRun`.

The AppImage uses your desktop's AT-SPI service. Install `at-spi2-core` if your desktop omits it. Traditional Mandarin also needs OpenCC dictionaries (`libopencc-data` on Ubuntu).

## Dictate

- On X11, focus a text field and press **Ctrl+Shift+Space** to start or stop. Hold **Right Ctrl** while speaking a command.
- GNOME Wayland uses the TalkType IBus engine. The engine and registration script are separate from these packages. The source checkout has setup instructions in `linux-im/ibus-engine/README.md` and the `linux-im/ibus-engine/install.py` installer. Use an X11 session to try dictation with just these files.
- English works offline from the first launch. Download Bengali, Spanish, or Mandarin speech packs from **Models**. Cantonese dictation is unavailable pending model redistribution clearance. Downloads are stored under `~/.local/share/org.talktype.app/models` by default.

## Known limits

- Spanish recognition can take longer to show and finish text, especially for long utterances.
- “Hey TalkType” is off by default and its development model is excluded. Use **Right Ctrl** for voice commands on X11.
- Offline translation among English, Bengali, Spanish, and Mandarin needs the directed model packs shown when you select a language pair. Pairs without English use two packs. Cantonese translation is unavailable.
