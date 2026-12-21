# still. 0.0.18

still. is a portable YouTube radio player for Windows x64. Keep a live station playing from the system tray, browse the videos from your favorite channels, or build a playlist in your own order. The player runs natively in Rust with GPUI, libmpv and SQLite.

## Download and start

1. Download **release.zip** from [GitHub Releases](https://github.com/jg3rme1ster/still/releases/latest).
2. Extract the entire archive into a folder you can write to.
3. Start `still.exe` and approve the one-time playback setup. The player opens after verification.

The Windows ZIP contains `still.exe`. Setup downloads libmpv, Deno and yt-dlp from their GitHub releases into a `lib` folder beside the player. It verifies SHA-256 checksums before unpacking archives and installing each file. If interrupted, restart to install the remaining components. Setup needs a writable folder and a recent Windows `tar.exe` with 7-Zip support. Your library lives in `data` beside the executable unless `STILL_DATA_DIR` is set. [Manual setup](DISTRIBUTION.md#runtime-components)

### Updates

still. checks the latest stable GitHub release at startup and daily. To update, open **Settings → Check for updates** and choose **Install & restart**. The updater verifies the SHA-256 checksum and package layout, then replaces `still.exe`.

For a manual update, quit still. from the tray and replace `still.exe` with the one from the ZIP. Keep your `lib` and `data` folders. Versions up to 0.0.15 need this manual update once, because the project address, the folder name inside the ZIP and the name of the executable changed: copy `still.exe` into the program folder and delete the former `still-radio.exe`.

## Player and system tray

The compact player has four tabs at the bottom: **Player**, **Library**, **Playlists** and **Settings**. Switch to the full window when you need more room. The compact and full layouts target 430 × 820 and 1180 × 820 respectively and fit within the monitor’s work area. Drag the app header to move the window.

- **Hover over the tray icon** for a compact preview. Moving the pointer away hides it. Click the icon to pin the player open and click again to hide it. Returning from the full window puts the compact player above the tray icon, within the screen edges.
- **Right-click the icon** to open either view, play or pause, skip tracks, or quit. Windows draws the tray menu using its system colors and high-contrast settings. The header’s tray button and Alt+F4 hide the window, and **Settings → Quit still.** ends the application. Opening still. again with the same data folder brings back the running instance. The tray tooltip names the current track.
- **Use the media keys** on your keyboard or headset to play, pause and skip. The Windows media flyout shows the current track and channel.
- **Select a track** to start its queue. Browse the library while it plays. The compact player shows the queue below the current track. The full window displays it alongside the player. The next track is always at the top: **Shuffle** reorders the queue itself and plays every track once before any repeats, and turning it off restores the original order. **Repeat** cycles through all, one and off. With repeat off, playback stops after the last track. The transport controls stay in place, and the other compact tabs have a mini player.
- **Set the volume** with the slider, the mouse wheel over it or the arrow keys. The speaker icon mutes without losing the level. Dragging the seek bar previews the position and seeks when you release it. During playback the sound fades out briefly before a seek and fades back in when playback resumes.
- **A video that YouTube removed, made private or blocked in your country** is skipped when the queue has other tracks. Any other playback error stops playback and stays visible under the title.
- **Toggle the camera** to switch between the video and the animated record. Audio and video load together, so switching preserves the position and pause state. The record and equalizer animate at up to 24 frames per second and rest while paused, hidden or when Windows animations are off.
- **Hover over the video or record** to seek back or forward 15 seconds. The left and right controls also work while paused. For live streams, the seek bar is disabled and the seek controls are hidden.
- **Use the share icon** beside the camera to open the current video on YouTube. The three dots beside the title manage the current track. Click outside a dialog or press Escape to go back one step; a dialog opened from **Manage channels** returns to that list. Enter confirms a form.

New libraries start with video hidden. Existing libraries keep their preferences. Older WebView profiles can remain in place.

## Library, channels and radio

A new library contains the 22 channel sources in `channels.json`. Refresh the channels to populate the library. It starts without demo tracks or automatically generated playlists. The mixed-content `@claude` channel starts with indexing turned off. `@loficlaude` is a separate source.

**Library → Channels** shows channels with available tracks. Click a row to open the channel and a track to play it. Starred channels appear first, with alphabetical order inside each group. In a channel, the sort button cycles through **Newest first**, **Oldest first**, **A–Z** and **Z–A**. Time-based sorting uses the YouTube publication date and puts unknown dates last. The refresh icon beside the star indexes that channel.

Channels, tracks, individual videos and radio stations scroll continuously. The search field stays at the top. Channel search matches channel names and track titles. Inside a channel it searches that channel’s titles. Use **×** to clear a query. Each list remembers its search, scroll position and **Show removed** setting across navigation and restarts. The three-dot menu can open a channel or track on YouTube.

**Settings → Manage channels** lists all sources, including empty channels. Use **+** to add one with the same form as in the library. Each channel has actions to refresh it, include it in a full refresh, or remove it. Turning indexing off keeps existing tracks available. Removing a channel clears its indexed metadata and associated playlist references. Videos you explicitly saved or imported stay in your library.

**Library → +** is one form for videos and channels. Paste a public YouTube video link, a channel link or an `@handle`; the form names what it recognized and offers the matching buttons. A new channel appears in the library after its first refresh and cannot be added while indexing runs. For a video, choose **Play** to listen immediately or **Save video** to keep it without interrupting playback. Links to the same video resolve to a single entry. Known titles are available immediately. For new links, yt-dlp fetches the title, duration and live status in the background. If YouTube is unavailable, the player keeps the video ID and retries when the link is added again or the app restarts.

**Library → Radio** contains streams that were live at the last refresh. Click a station to play it and click again to pause or resume. Scheduled streams and recorded mixes are excluded. YouTube can restrict playback when it requires sign-in or when a video is private, deleted or region-restricted.

## Playlists and favorites

Create a playlist, add tracks and put them in the order you want. A track can belong to several playlists. Removing it from one playlist leaves its other entries intact. **Favorites** appears automatically when at least one available track has a filled heart. Removing the last favorite hides the playlist.

Use a track’s menu to add it to a playlist, remove it from the library, or restore it under **Show removed**. These choices survive reindexing and metadata expiry. Imported or older smart playlists retain their rules when renamed. Older libraries migrate custom lists and only remove the unmodified category playlists generated by early versions. Legacy category assignments remain available for playlist-file compatibility.

### Import and export

Use **Import** and **Export** in the Playlists tab. The overview exports all playlists to JSON. An individual playlist can also be saved as M3U8.

| Format | Contents |
| --- | --- |
| JSON | One or more playlists with names, types, manual order, smart rules, exclusions and track snapshots. |
| M3U8 or M3U | One ordered list with a name, track titles, durations and public YouTube links. |

The JSON format uses `"format": "still-playlists"` and `"version": 1`. Category names and stable YouTube video IDs travel with the file. API keys, cookies, temporary stream URLs, playback positions and local paths are excluded.

Imports create new playlists in one transaction. Reimporting the same file creates another copy. Existing hide and block choices take precedence. Imported tracks play without a channel subscription, and imported favorites appear in Favorites. For a missing title, the player displays `YouTube · <video ID>`. A later channel refresh can supply newer metadata without losing the imported track.

Files must be UTF-8 and at most 8 MiB. JSON supports up to 100 playlists and 20,000 track or exclusion entries per file. The importer validates IDs, versions, fields and public links. M3U8 accepts HTTPS YouTube links or video IDs, keeps the first occurrence of a duplicate, and creates a manual playlist.

## Optional signed-in playback

Playback starts signed out by default. **Settings → YouTube playback → Import cookies.txt** accepts an existing YouTube session for the next track load or manual retry. Sign in on YouTube in your browser and use a YouTube-only Netscape cookie export as described in the [yt-dlp documentation](https://github.com/yt-dlp/yt-dlp/wiki/Extractors#exporting-youtube-cookies). The file must be UTF-8, at most 512 KiB, and contain a current login. still. never asks for a password or reads browser profiles. A saved session is not proof that YouTube will accept it.

**Keep the export private.** It grants access to your account. Never send it to anyone or put it in a repository. yt-dlp warns that YouTube can restrict or ban accounts. A session does not guarantee playback or remove verification and request limits. If asked to verify, open the track on YouTube. If rate limited, wait before retrying.

The player stores the session under `data/youtube-session.dpapi`, encrypted for your Windows user. It gives yt-dlp a separate, temporary plaintext copy while resolving a track. The copy is removed after loading or failure; an abnormal shutdown can leave a copy in the Windows temporary folder. The original export remains your responsibility. Import a fresh file to replace an expired session. **Forget session** removes the saved copy for future loads. It does not sign you out in the browser or revoke a stream already requested. Channel indexing, link metadata and playlist exports never use the session.

## Channel indexing

**yt-dlp** is the default. It reads public channel metadata without a YouTube API key or browser session cookies. libmpv buffers media separately for playback.

The default limit is 200 entries per channel section. You can also choose 50, 1,000 or all entries. Indexing scans uploads and optionally the streams section. The full rescan removes the limit. Shorts have no separate indexing pass. Both modes compare YouTube IDs with the local library and count only newly found tracks. Hidden tracks stay hidden. The indexer revisits live and upcoming streams, missing dates and metadata near expiry as needed. Canceling stops the helper and keeps completed work. Hiding still. in the tray lets indexing continue.

For keyless indexing, YouTube sometimes supplies approximate publication dates. The player uses the source order to break ties. YouTube channel metadata expires after 30 days and is replenished on refresh. Favorites, playback positions, playlist references and imports are stored separately.

To use the **YouTube Data API** instead, select it in Settings and enter your own YouTube Data API v3 key. Windows DPAPI encrypts the saved key for your Windows account. The player uses it only in API mode. That mode applies the upload limit per channel and makes a separate live-stream search, which uses additional API quota. If the stream search fails, regular uploads can still be indexed.

## Build and test

The Windows build uses Rust for `x86_64-pc-windows-gnu`, MinGW-w64 with `gcc` and `windres`, and the Windows SDK shader compiler `fxc.exe`. Put the GNU tools on `PATH` and set `GPUI_FXC_PATH` to the full path of `fxc.exe`. A short source path is helpful with MinGW.

Run these commands from the directory containing `Cargo.toml`.

```powershell
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo test --locked --lib --no-default-features
cargo build --locked --release --target x86_64-pc-windows-gnu
```

Routine and release tests run without contacting YouTube. For a live diagnosis, enable the `youtube-live-tests` feature and select one ignored test by its exact name. Stop on the first verification prompt or HTTP 429 response.

The executable is written to `target/x86_64-pc-windows-gnu/release`. First launch offers setup. Developers can explicitly select their own trusted binaries with absolute `STILL_YT_DLP`, `STILL_MPV` and `STILL_DENO` paths. These overrides bypass the pinned downloads and hash checks.

The pinned runtime versions and upstream sources are listed in [DISTRIBUTION.md](DISTRIBUTION.md).

To publish an update, tag the matching source `v<version>` and attach the tested `release.zip` to a stable release marked **Latest**. Its only entry must be `still_<version>/still.exe`. Link the matching source code, dependency downloads and license notices from the release notes. Check that those links work before publishing.

### Source layout

| Files | Purpose |
| --- | --- |
| `src/native_ui.rs`, `src/native_input.rs` | GPUI views and native text input. |
| `src/desktop.rs`, `src/tray_hover.rs`, `src/native_tray_menu.rs` | Windows shell, tray placement, native menu colors and single-instance activation. |
| `src/media_keys.rs` | Windows media keys and the media flyout. |
| `src/player.rs` | libmpv worker and playback state. |
| `src/app.rs`, `src/native_worker.rs` | Background indexing, persistence and work shared by the views. |
| `src/store.rs`, `src/model.rs` | SQLite storage, migrations and library models. |
| `src/domain.rs`, `src/playlist_io.rs` | Filtering, queues and portable playlists. |
| `src/yt_dlp.rs`, `src/youtube.rs`, `src/secret.rs` | Metadata, the optional API and Windows credential protection. |
| `src/updates.rs`, `src/update.ps1` | Release checks, package verification, installation and recovery. |
| `channels.json` | Built-in channel sources. |

GPUI 0.2.2 uses its DXGI rendering mode for this process (`GPUI_DISABLE_DIRECT_COMPOSITION=1`) so the native libmpv video surface stays visible. [Microsoft’s DirectComposition documentation](https://learn.microsoft.com/en-us/windows/win32/api/dcomp/nf-dcomp-idcompositiondevice-createtargetforhwnd)

## License

Open **Settings → Export licenses** to save the embedded license texts offline. You can also [download the notices](third-party-notices.zip) or [find the matching sources](DISTRIBUTION.md).

Copyright © 2026 jg3rme1ster and contributors. The current version of still. is distributed under the [GNU General Public License, version 3 only](LICENSE), without warranty. You may use, modify and redistribute it under those terms.

Third-party components are distributed with their applicable license notices. [Distribution and source information](DISTRIBUTION.md)
