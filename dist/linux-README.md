# TalkType for Linux x86_64

Built on Ubuntu 24.04 x86_64. Use the 0.1.5 Debian package for CPUs with SSE4.1 or newer. It requires glibc 2.39 or newer.

## Install and launch

**Debian package**

```sh
sudo apt install ./talktype-0.1.5-x86_64.deb
```

Open **TalkType** from the app menu. If no window appears, run `talktype-app` in a terminal to see the startup error.
The 0.1.2 package used AVX-512 instructions during startup and could exit with `Illegal instruction` on other CPUs.
Version 0.1.4 and later remove that requirement. To check the installed version and runtime, run

```sh
dpkg-query -W talk-type
getconf GNU_LIBC_VERSION
ldd /usr/bin/talktype-app | grep 'not found'
```

**Older AppImage (0.1.2)**

This build predates the CPU compatibility fix and also requires glibc 2.39 or newer.

```sh
chmod +x talktype-0.1.2-x86_64.AppImage
./talktype-0.1.2-x86_64.AppImage
```

Running the AppImage directly may require FUSE 2 (`libfuse2t64` on Ubuntu 24.04, `libfuse2` on older systems). On a machine without FUSE, run `./talktype-0.1.2-x86_64.AppImage --appimage-extract`, then `./squashfs-root/AppRun`.

The AppImage uses your desktop's AT-SPI service. Install `at-spi2-core` if your desktop omits it. Traditional Mandarin also needs OpenCC dictionaries (`libopencc-data` on Ubuntu).

## Dictate

- On X11, focus a text field and press **Ctrl+Shift+Space** to start or stop. Hold **Right Ctrl** (or the overlay's **CMD** button) while speaking a command, then release it.
- Commands that work in 0.1.5: **erase** / **delete** (last word), **delete three** / **erase 3 words** (up to 20), **delete that** / **scratch that** / **erase last phrase**, **undo**, **new line**, **new paragraph**, **stop**. A leading “uh” or a trailing “please” is fine.
- Recognized but not carried out yet (the overlay says “Command not supported yet”): backspace, erase sentence, delete all, redo, select word / sentence / all, copy, cut, paste, send.
- A command runs only when it is heard clearly; otherwise the overlay says why and nothing is typed. In Spanish and Cantonese, edits need the same command said twice within 5 seconds.
- GNOME Wayland uses the TalkType IBus engine. The engine and registration script are separate from these packages. The source checkout has setup instructions in `linux-im/ibus-engine/README.md` and the `linux-im/ibus-engine/install.py` installer. Use an X11 session to try dictation with just these files.
- English works offline from the first launch. Download Bengali, Spanish, or Mandarin speech packs from **Models**. Cantonese dictation is unavailable pending model redistribution clearance. Downloads are stored under `~/.local/share/org.talktype.app/models` by default.

## Known limits

- Spanish recognition can take longer to show and finish text, especially for long utterances.
- “Hey TalkType” is turned off in the desktop app (and `--wake` is rejected). Use **Right Ctrl** or **CMD** for voice commands.
- Voice edits are verified in GTK 3 text fields; other apps refuse them (“use the app's Undo”).
- Offline translation among English, Bengali, Spanish, and Mandarin needs the directed model packs shown when you select a language pair. Pairs without English use two packs. Cantonese translation is unavailable.
