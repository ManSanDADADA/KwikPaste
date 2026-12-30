<a href="https://paste.fastthree.com/en/?lang=en">
  <picture>
    <source media="(prefers-reduced-motion: reduce) and (prefers-color-scheme: dark)" srcset="./assets/readme/en/clipboard-still-dark.webp">
    <source media="(prefers-reduced-motion: reduce)" srcset="./assets/readme/en/clipboard-still-light.webp">
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/en/clipboard-dark.webp">
    <img src="./assets/readme/en/clipboard-light.webp" width="100%" alt="KwikPaste demo. Hover over an invitation, then copy just the meeting ID 881 234 5678.">
  </picture>
</a>

<p align="center">
  <strong>KwikPaste</strong> · Open-source clipboard manager
</p>
<p align="center">
  <a href="https://github.com/ManSanDADADA/KwikPaste/releases/latest"><strong>Download</strong></a> · <a href="https://paste.fastthree.com/en/?lang=en">Demos</a> · <a href="./CHANGELOG.md">Changelog</a> · <a href="../README.md">简体中文</a>
</p>

Press <kbd>Alt+C</kbd> on Windows or <kbd>⌃⌥C</kbd> on Mac to find text, images and files you copied earlier. Search clips and notes, or filter by source app and content type.

## Pure Rust, GPU-rendered UI

The KwikPaste 2.x desktop app is written entirely in Rust. Clipboard monitoring, SQLite FTS5 search and the UI run in the main process without an embedded WebView. [GPUI](https://www.gpui.rs) renders directly on the GPU using Direct3D 11 on Windows and Metal on macOS.

In our Windows test, **the main process’s private working set fell 88%, from 20.8 MiB to 2.5 MiB**, one minute after we hid the panel.

<picture>
  <source media="(max-width: 660px) and (prefers-color-scheme: dark)" srcset="./assets/readme/en/memory-narrow-dark.webp">
  <source media="(max-width: 660px)" srcset="./assets/readme/en/memory-narrow-light.webp">
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/en/memory-dark.webp">
  <img src="./assets/readme/en/memory-light.webp" width="100%" alt="Windows x64 test. The private working set dropped about 30 seconds after hiding the panel and reached 2.5 MiB at 60 seconds. The first frame on reopen took 8.0 ms.">
</picture>

<sub>KwikPaste 2.1.1 · Windows x64 · 1,000 synthetic clips · Median of three runs</sub>

- **On demand.** The list fetches nearby pages and caches thumbnails at display size, even for 4K originals.
- **On hide.** KwikPaste cancels pending decodes, removes thumbnails from the GPU atlas and keeps at most the first 30 rows in the list cache.
- **At idle.** After 30 seconds with all windows hidden, KwikPaste asks Windows to trim its working set. Reopening the panel resets the timer.

<details>
<summary>Method, measurements and memory management code</summary>

We used the portable Windows x64 release build of KwikPaste 2.1.1 with the real list and database. Self-test mode disables system clipboard monitoring. The 1,000 synthetic clips included 111 images, six of them 4K. Each run started a fresh process. We sampled memory two seconds after opening the panel, then once per second after hiding it. We reopened the panel after 60 seconds. Each metric and each point on the chart is the median of three runs.

| Main process | Open | Hidden 60 s |
| --- | ---: | ---: |
| Private working set | 20.8 MiB | 2.5 MiB |
| Total working set | 68.0 MiB | 6.3 MiB |
| Private commit | 176.9 MiB | 90.6 MiB |

The chart shows physical memory resident exclusively in the main process. The total working set includes shared pages. Private commit also counts committed memory that isn’t currently resident.

**The first frame appeared in 8.0 ms on reopen.** Timing starts when the running app receives the show command and excludes cold startup. Results vary with hardware, extensions and usage.

[Samples (CSV)](./assets/readme/windows-x64-2.1.1.csv) · [Paging](../crates/kwikpaste-app/src/clipboard/model/list_model.rs) · [Thumbnail cache](../crates/kwikpaste-app/src/clipboard/view/image_cache.rs) · [Working set](../crates/kwikpaste-app/src/platform/trim.rs) · [Frame timing](../crates/kwikpaste-app/src/platform/panel.rs)

</details>

## Just the meeting ID, please

Hover over the invitation to read it in full. KwikPaste highlights the time, meeting ID, email address and link. Click one to copy or paste it, or switch to **Words** and drag across the exact phrase you need.

<picture>
  <source media="(max-width: 660px) and (prefers-color-scheme: dark)" srcset="./assets/readme/en/selection-narrow-dark.webp">
  <source media="(max-width: 660px)" srcset="./assets/readme/en/selection-narrow-light.webp">
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/en/selection-dark.webp">
  <img src="./assets/readme/en/selection-light.webp" width="100%" alt="Text preview highlights the time, meeting ID, email and link. In Words mode, you can pick individual words.">
</picture>

## Recent clips on the left, favorites on the right

Keep the invitation and event poster in a group so they stay handy as new clips arrive. When a teammate needs the brief and the meeting details, select both clips and paste them together.

<picture>
  <source media="(max-width: 660px) and (prefers-color-scheme: dark)" srcset="./assets/readme/en/library-narrow-dark.webp">
  <source media="(max-width: 660px)" srcset="./assets/readme/en/library-narrow-light.webp">
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/en/library-dark.webp">
  <img src="./assets/readme/en/library-light.webp" width="100%" alt="Split view shows history beside favorites. In multi-select mode, the link and the invitation are ready to paste together.">
</picture>

<sub>Screenshots show the Windows app with sample data. Animations come from the website demos.</sub>

<details>
<summary>More ways to work · Plain text, drag and drop, and automatic groups</summary>

- **Paste without formatting.** KwikPaste keeps HTML and RTF. Assign a global shortcut to paste plain text when you want the destination document’s style.
- **Drag and drop.** Drag an image or file from history into a chat, or reveal the original file in its folder.
- **Organize automatically.** Route new clips into groups by source app. Pin important items and add searchable notes.

</details>

## Translate a poster and keep the layout

Enable **Text in Images** to search the words in a picture on your device. With **Screenshots** and **Translate**, select the poster and either copy the translated text or save the translated image.

<a href="https://paste.fastthree.com/en/?lang=en#capture">
  <picture>
    <source media="(prefers-reduced-motion: reduce) and (prefers-color-scheme: dark)" srcset="./assets/readme/en/translate-still-dark.webp">
    <source media="(prefers-reduced-motion: reduce)" srcset="./assets/readme/en/translate-still-light.webp">
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/en/translate-dark.webp">
    <img src="./assets/readme/en/translate-light.webp" width="100%" alt="Website demo of a Design Week poster translated from French to English, with the date and entrance details in place.">
  </picture>
</a>

**Screenshot translation** works on macOS and Windows x64. Windows needs a PP-OCRv6 model; macOS uses the system's text recognition by default. Only the text goes to your chosen translation provider. The original image stays on your device. Both Windows and macOS support local text recognition for images copied to the clipboard.

## Choose what to keep and what to share

- **Local history.** KwikPaste stores your clips, search index, cache and preferences on your device. Exclude apps and set retention limits. Detected private keys and tokens are saved but masked by default. You can turn off collection for these matches.
- **Optional sync.** Pair devices directly on a local network or use remote sync across networks. Either can send just favorites and grouped clips. LAN sync still works in offline mode.
- **Portable backups.** Back up a single group or export an encrypted `.kwikpastebak` file. You can also export clips to Excel or Markdown.

<details>
<summary>More screenshots · Appearance and LAN sync</summary>

**Appearance and layout** · Preview the theme, window material and text size.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/en/appearance-dark.webp">
  <img src="./assets/readme/en/appearance-light.webp" width="100%" alt="Appearance and layout preferences with a live preview of the theme, window material and text size.">
</picture>

**LAN sync** · Choose which clips to send and whether incoming clips go straight to your clipboard.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/en/sync-dark.webp">
  <img src="./assets/readme/en/sync-light.webp" width="100%" alt="LAN sync preferences for sending only favorites and grouped clips, and for writing received items to the clipboard.">
</picture>

</details>

## Install and get started

Download a build from the [website](https://paste.fastthree.com/en/?lang=en#download-section) or [GitHub Releases](https://github.com/ManSanDADADA/KwikPaste/releases/latest).

- **Windows** · Pick x64 or ARM64, then choose the `-setup.exe` installer or the `_portable.zip` archive.
- **macOS** · Pick the `aarch64` DMG for Apple silicon or `x64` for Intel. You can also install with [Homebrew](https://github.com/ManSanDADADA/homebrew-tap).

```bash
brew install --cask \
  mansandadada/tap/kwikpaste
```

| Action | Windows | macOS |
| --- | --- | --- |
| History | `Alt+C` | `⌃⌥C` |
| Preferences | `Alt+X` | `⌥X` |
| Screenshots | `Alt+A` | `⌃⌥A` |

These are the defaults for new installations. Upgrades keep your shortcuts. On Mac, `⌃` means Control and `⌥` means Option. On Windows, you can also assign `Win+V` to KwikPaste.

<details>
<summary>First launch, portable builds and upgrading from 1.x</summary>

- **First launch.** The installers lack platform code signatures, so your system may show a warning. Verify the download source first. Check **More info** on Windows or **System Settings → Privacy & Security** on macOS. KwikPaste verifies the signature of every in-app update before installing it.
- **Windows portable.** Unzip and run `KwikPaste\KwikPaste.exe`. Keep `portable.txt` beside the executable. History, preferences and logs live in the adjacent `data` folder. Move the entire folder to switch computers. The installed and portable builds cannot run together.
- **Upgrading from 1.x.** Export a backup in 1.x first, then download and install 2.x over it. Your history, groups, preferences and images carry over. Version 1.x cannot upgrade to 2.x automatically or read the upgraded data. To roll back, restore your 1.x backup.

</details>

<details>
<summary>Troubleshooting macOS permissions</summary>

On macOS 27.3 or later, copy a line of text in TextEdit, open KwikPaste history and check **System Settings → Privacy & Security**.

- **No new clip.** Check whether **Paste from Other Apps** allows KwikPaste to read the clipboard.
- **The clip appears but Return doesn’t paste it.** Add KwikPaste under **System & App Protection Override** and select the destination apps. You can also right-click a clip, choose **Copy** and press `⌘V` in the destination app.

Ordinary copy and paste works without Full Disk Access. See [Apple’s guide to app-specific permissions](https://support.apple.com/en-us/149699). The Screenshots extension requires macOS 12.3 or later and Screen Recording permission.

</details>

## Contributing

[Contributing guide](./CONTRIBUTING.md) · [Report an issue](https://github.com/ManSanDADADA/KwikPaste/issues) · [Apache-2.0 license](../LICENSE)

KwikPaste 1.x was derived from [EcoPaste](https://github.com/EcoPasteHub/EcoPaste) under Apache-2.0. Version 2.0 was rewritten in Rust.
