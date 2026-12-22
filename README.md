# FerroDeck

FerroDeck plays local files, internet radio and tracks from your media servers. Save music from several libraries in one playlist, download it for the road or send it to a speaker in your network. The full player shows cover art, tags, audio format and the queue. Switch to the compact Deck and the same track keeps playing with the same EQ settings. Both views use Rust and Slint without an embedded browser.

![FerroDeck playing a FLAC file with cover art and a queue](docs/screenshots/full.png)

![Compact Deck with stereo meters](docs/screenshots/deck.png)

[More screenshots and test results](docs/screenshots/README.md)

## Installation

Each [release](https://github.com/RiDDiX/ferrodeck/releases) includes packages and their checksums. Choose `x86_64` or `amd64` for Intel and AMD computers, or `arm64` or `aarch64` for ARM computers.

| System | Package | Installation |
|---|---|---|
| Android 8.0 or later, ARM64 | `android-arm64.apk` | Open the APK on your device and confirm installation. Updates require the same signing key. |
| Windows, portable | `windows-{x86_64,arm64}-portable.exe` | Place the file in a writable folder and run it directly. Keep the `-portable.exe` suffix. Playlists and cache live in the adjacent `FerroDeck-Data` folder. |
| Windows, installer | `windows-{x86_64,arm64}-setup.exe` | Run setup to install the app and add desktop and Start menu shortcuts. Uninstalling preserves your data in `%LOCALAPPDATA%\FerroDeck`. |
| Debian 13 or Ubuntu 24.04 | `linux-{amd64,arm64}.deb` | For x86‑64, run `sudo apt install ./ferrodeck-*-linux-amd64.deb` in your download folder. For ARM64, replace `amd64` with `arm64`. |
| Fedora, openSUSE and other RPM distributions with glibc 2.39 or later | `linux-{x86_64,aarch64}.rpm` | Run `sudo dnf install ./ferrodeck-*-linux-x86_64.rpm` or `sudo zypper install ./ferrodeck-*-linux-x86_64.rpm`. For ARM64, replace `x86_64` with `aarch64`. |
| Arch Linux and Arch Linux ARM | `linux-{x86_64,aarch64}.pkg.tar.zst` | Run `sudo pacman -U ./ferrodeck-*-linux-x86_64.pkg.tar.zst`. For ARM64, replace `x86_64` with `aarch64`. |
| macOS [14.2](https://github.com/RustAudio/cpal#minimum-supported-versions) or later, Intel and Apple Silicon | `macos-universal.dmg` | Open the image, drag **FerroDeck.app** to **Applications** and eject the image. The app has an ad hoc signature and has not been notarized. If macOS blocks the first launch, open **System Settings → Privacy & Security** and choose **Open Anyway**. |
| iOS and iPadOS 17 or later | `ios-arm64-unsigned.ipa` | Connect your iPhone or iPad, drag the IPA into [Sideloadly](https://sideloadly.io/), select your device and Apple Account, then sign and install the app. Keep the IPA intact. |

The Windows files have no Authenticode signature. Compare your download’s checksum with its entry in `SHA256SUMS`. Use `Get-FileHash` on Windows, `sha256sum` on Linux or `shasum -a 256` on macOS.

## Run from source

Rustup uses the version in [rust-toolchain.toml](rust-toolchain.toml). All builds require CMake for the bundled Opus decoder. Windows builds require LLVM with `llvm-rc` on your PATH. Building the installer also requires NSIS 3. On Debian and Ubuntu, install a C compiler, CMake, `pkg-config`, `libfontconfig-dev` and `libasound2-dev`. Playback requires an X11 or Wayland graphical session and an ALSA output device. X11 needs `libxkbcommon-x11-0`. Set up a desktop portal for the Linux file picker.

```sh
cargo run --release --locked -p ferrodeck-desktop
cargo run --release --locked -p ferrodeck-desktop -- "Track 1.flac" "Track 2.mp3"
```

## Using FerroDeck

### Language

FerroDeck follows your system language. English, German and Russian are available. English is the fallback.

| Platform | Change the language |
| --- | --- |
| Windows, macOS and Linux | Open **Settings → Language**. Choose **System** to follow your device again. |
| Android | Tap **EN**, **DE** or **RU** on the player toolbar. |
| iOS and iPadOS | Open **Library → Language** to go to the app’s settings. Choose your preferred language there. |

[Contribute a translation](CONTRIBUTING.md) by pull request or [see the language menu](docs/screenshots/README.md#language-selection).

### Desktop controls

The sidebar leads to the player, queue, playlists, equalizer, sources, connected libraries and settings. In windows narrower than 760 px it becomes a row of icons at the top. Click the track in the bottom bar to return to the player.

- **Ctrl+O** opens the file picker. Your selection replaces the queue. Supported formats include FLAC, MP3, MP2, PCM-WAV, AIFF, CAF, Ogg Vorbis, mono or stereo Opus and M4A with AAC or ALAC. Matroska audio (MKA) can contain FLAC, AAC, MP3, Vorbis or Opus. Search the queue by title or artist.
- **Ctrl+Shift+O** opens a folder, including a mounted NAS share. FerroDeck scans subfolders in the background, skips symbolic links and starts a sorted queue when the scan completes. **Esc** cancels the scan. Choose a smaller folder if the scan exceeds 10,000 files, 4 MiB of paths or 64 directory levels.
- **Space** pauses or resumes playback. Click the progress bar to seek. Click the clock to switch between elapsed and remaining time. Shuffle and repeat apply to the list.
- **Ctrl+D** switches between Full and Deck. Each mode remembers its window size during the session. Long lines scroll during playback with a 1.5 s pause at each end. Pausing playback also stops scrolling. Hover to pause a line. You can turn scrolling off in **Settings**.
- **Ctrl+E** opens the 10-band EQ. Choose a preset or drag the sliders. Double-click a slider to reset it to 0 dB. The preamp ranges from −24 to +12 dB. Press **Esc** to return to the player.
- **Settings** picks the language and the [theme](#themes) and turns artwork colors, scrolling titles and the spectrum on or off. It also holds the [sound options](#sound-and-output).
- **Ctrl+L** shows the [lyrics](#lyrics) of the playing track.
- Right-click a track or album for **Play next**, **Add to queue**, **Play similar tracks**, favorites, downloads and [tags](#music-on-this-device). In the queue you can also move or remove tracks, or drag them by their handle.
- Drop files or folders on the window to play them.
- Media keys, headset buttons and the media controls of Windows, macOS and Linux desktops work while FerroDeck runs in the background.
- FerroDeck reopens with your last queue, position, volume, EQ, shuffle, repeat and appearance settings. Press play to continue. If a second copy is running, only the first one saves these.
- Under **Sources**, [connect a service](docs/PROVIDERS.md). The bottom bar and EQ control this device. Remote controls for Volumio, Roon, MPD and [Music Assistant](docs/PROVIDERS.md#music-assistant) appear under their respective sources.

### Themes

The desktop app includes eight themes under **Settings**: Dark, Light, Black, Forest, Plum, Ember, Paper and Mist. The compact Deck display stays dark in all of them.

To make your own, save four colors in a JSON file and choose **Import**:

```json
{
  "name": "Night Shift",
  "base": "#0b1020",
  "panel": "#141b30",
  "text": "#f2f5ff",
  "accent": "#ffb454"
}
```

`base` is the window background and `panel` the color of the sidebar and cards. FerroDeck derives all other shades. It rejects colors that would be hard to read, so choose a clearly dark or clearly light background. A theme with an existing name replaces the earlier one.

Imported files are stored in the `themes` folder. Delete a file and restart FerroDeck to remove its theme.

| System | Folder |
| --- | --- |
| Windows, installed | `%LOCALAPPDATA%\FerroDeck\themes` |
| Windows, portable | `FerroDeck-Data\themes` |
| macOS | `~/Library/Application Support/FerroDeck/themes` |
| Linux | `~/.local/share/ferrodeck/themes` |

### Artwork and spectrum

The player picks an accent from the current cover and falls back to the theme color when no suitable color is available. To always use the theme color, turn off **Use artwork colors** in the desktop settings or choose **Use fixed colors** in the Android toolbar or the iOS queue menu. **Show spectrum** enables a 24-band audio spectrum on the player. On desktop, use the bar icon beside the track details. Analysis is off by default and requires active playback in a visible player. Remote controls do not receive audio samples.

### Sound and output

Tracks of an album follow each other without a gap. Under **Settings** you can also set:

- **Output device**: a sound device, or a DLNA or Chromecast speaker in your network. Speakers appear a few seconds after you open the settings. FerroDeck sends them the finished sound, including EQ and volume, so changes are heard about two seconds later. The computer and the speaker must reach each other directly, and a firewall must let the speaker connect. The choice lasts until you quit.
- **Even volume**: plays every track or album equally loud, using ReplayGain or R128 values from the tags or the server. Tracks without them play unchanged.
- **Crossfade**: blends one track into the next.
- **Sleep timer**: stops after a set time or at the end of the track.
- **Go on with similar tracks**: adds tracks like the last one when the queue ends. The server that owns the track picks them.
- **Streaming quality**: limits streams from Navidrome, OpenSubsonic, Airsonic, Jellyfin and Emby to 64 to 256 kbps. The server then converts larger tracks to Opus. Plex, WebDAV and Audiobookshelf always send the original.
- **Use the sample rate of each track**: opens the output at the rate of the file instead of converting it. To get every sample to the device unchanged, also choose an output marked **ALSA** on Linux, set the volume to 100 % and turn off EQ, headphone correction, crossfeed and even volume. An ALSA output belongs to FerroDeck alone while it plays. On Windows the system mixer keeps its own rate. Between tracks with different rates there is a short gap.
- **Show the waveform**: draws the track in the seek bar, for files on this device, downloads and tracks that are completely in the cache.

Audiobooks play at 0.75 to 3 times the speed with the same pitch. This applies to Audiobookshelf and to local `.m4b` files.

### Headphones

**Correct headphones** on the equalizer page searches the measurements of the [AutoEq](https://github.com/jaakkopasanen/AutoEq) project and loads the correction for your model. You can also load a file in the format of Equalizer APO. The correction works together with the ten bands. **Crossfeed** mixes a little of each side into the other one, which makes old stereo recordings less tiring.

### ListenBrainz, Last.fm and Discord

Connect these services at the end of **Settings**. FerroDeck reports a play after half of a track or four minutes. Plays that do not arrive are sent again later. ListenBrainz needs your user token, and its recommended playlists then appear on the playlists page. Last.fm and Discord need an API account or application of your own. If your server already reports to ListenBrainz or Last.fm, leave them off here, or every play counts twice.

### Tray and always on top

**Keep running in the tray when closed** leaves an icon with playback controls. On Linux this needs a desktop with a tray. In Deck, the pin keeps the window above others where the system allows it.

### Lyrics

FerroDeck shows lyrics from an `.lrc` file beside the track, from its tags or from your server. Lines with times follow the music, and a click on a line jumps there. **Search lyrics on lrclib.net** is off by default. When it is on, FerroDeck sends the title, artist, album and length of tracks without lyrics to that public service.

### Music on this device

Add folders under **Sources → This device**. FerroDeck reads their tags and lists artists, albums and genres like a server library. It looks for changes at launch and when you choose **Search for changes**. If a drive is missing, its tracks stay in the list. Removing a folder never deletes files.

If a CUE sheet divides one large file into tracks, FerroDeck lists the tracks and plays them without a gap.

Right-click a track and choose **Edit tags** to change the title, artist, album, year and numbers in the file itself. **Ask MusicBrainz** sends the title, artist and album to [musicbrainz.org](https://musicbrainz.org/) and fills the form with the release you pick. Nothing is written until you save. MKA, WebM and CAF files cannot be changed.

### Downloads

On desktop, right-click a track, album or artist of a server and choose **Download**, or use the download button above the queue for the whole list. FerroDeck keeps the original files in the `downloads` folder beside its settings and lists them under **This device**. They play without the server and never expire. Quitting cancels downloads that have not finished. Download only media you may store.

### Internet radio

Open **Sources → Internet radio**, then search for a station by name or enter its address. The heart keeps a station in your list. Searches go to [radio-browser.info](https://www.radio-browser.info/), a public directory. Stations that only offer HLS are not supported.

### Server libraries

Connect a server under **Sources** and choose a music library. To connect another account of the same type, choose **Add another server** on desktop or sign in again on mobile. Select a server before disconnecting it on desktop, use **Disconnect server** in Android Libraries or swipe the library row on iOS. One Plex sign-in lists all reachable servers you own. **WebDAV** accepts the direct HTTPS address of a music folder.

On desktop, **Remember this sign-in on this device** keeps other server accounts in the system credential store and reconnects them at launch. Disconnecting a server removes its saved sign-in. [Storage and recovery](docs/PROVIDERS.md#remembering-other-servers) covers the details.

For Plex, leave **Remember Plex on this device** enabled to keep the registered device key in the system credential store. Desktop restores it at launch. On mobile choose **Use saved Plex sign-in**. A first link is required after upgrading from v0.1.8. [Storage, macOS signing and recovery](docs/PROVIDERS.md#remembering-plex) explain when you may see another prompt.

For a compatible server without its own entry, try **OpenSubsonic**. Open **Albums** to pick a record, **Artists** to browse an artist’s albums, or **Tracks** for the full song list. Select a track to play it. **Back** returns to the previous level. Browsing leaves the playing queue alone.

Search the current library or choose **All libraries** to search across connected servers. Choose **Tracks** (the default), **Artists** or **Albums** in the search menu, enter a name and press **Enter** or **Search**. Open an artist to see their albums or an album to see its tracks. **Back** returns to the search results. Results appear as each server responds. **Load more** continues the submitted search.

- **Desktop** lists libraries in the sidebar after sign-in. In a narrow window, choose the **Libraries** icon at the top. **Queue** returns to the playing queue.
- **Android** lists libraries by service in the **Libraries** tab.
- **iOS and iPadOS** list libraries under **Library → Sources**.

[See the library browser and search results](docs/screenshots/README.md#server-libraries) or [check the search fields for each service](docs/PROVIDERS.md#browsing-and-search).

### Personal playlists

Select the star beside a track in the library, queue or player. On desktop it appears when you point at a row, and you can also right-click a track. Choose an existing playlist or **New playlist** to create one with the song already in it. The playing track stays put. A filled star means the song belongs to a local list. **Add again** allows a duplicate, and **Undo** reverses the last addition while the picker is open.

For a playlist on the original server, choose **Server playlists** and confirm **Save to server**. This sends a change to that server. Local Undo applies only to local playlists. [Supported servers and permissions](docs/PROVIDERS.md#server-playlists) vary.

Press **Ctrl+P** to open playlists. In Deck, use the musical note button. Choose “New playlist” (“New” in a compact window) to create a local list. Use “Add tracks” to include your current selection, then connect other servers or open local files. Drag a handle or use the arrows to reorder tracks. Removing tracks or deleting a playlist changes only the list.

“Export” writes M3U8 with `#EXTINF` or JSON with account and track references. Both include metadata and may contain local file paths. M3U8 uses `ferrodeck://track` for server entries, which require a compatible player. Imported playlists contain no music. Connect the required sources for playback. Saved server references stay tied to their original source. For missing local files, a unique match by title, artist and album can help recover the entry. Unknown tracks stay in the list. All playlists together are limited to 2 MiB and 10,000 entries.

### Smart playlists

On desktop, **New smart playlist** on the playlists page asks for rules instead of tracks: a library, a genre, a range of years, only favorites, an order and a number of tracks. Every time you play it, FerroDeck picks the matching tracks again. This works with music on this device, Jellyfin, Emby, Plex, Navidrome, Airsonic and OpenSubsonic.

### Artists

An artist from your server or this device opens with three buttons. **Top songs** plays the best known songs, or your most played ones if the server has no charts. **Artist radio** mixes the artist with similar music. **Similar artists** lists others in your library.

### Continue on another device

Navidrome, OpenSubsonic and Airsonic keep one play queue per account. Turn on **Continue on other devices** in the settings to leave yours there. On another computer, open the queue and choose **Continue from another device**. Other Subsonic apps that use this queue work too.

### Offline cache

Press **Ctrl+,** or open **Settings → Offline cache** to manage storage. The cache is off by default. Choose 256 MB, 512 MB, 1 GB, 2 GB, 5 GB, 10 GB or a custom whole number of MB. Audio and covers share the limit. “Cache tracks as you listen” controls new audio entries. Disabling the cache also removes cached media.

Once FerroDeck has read a complete track, it can play it again without fetching the audio while the mapping remains valid. Incomplete downloads do not count as hits. The cache evicts the least recently used files first. It provides temporary storage only. To keep music for good, use [downloads](#downloads). Cache only media you own or have permission to store locally.

The player reads the original file during playback. The queue between the network and decoder holds up to 512 KiB. Seeking may take much longer on servers without HTTP partial responses. Saved mobile sign-ins for services other than Plex are still pending.

## Mobile apps

[Android with Compose](apps/android) and [iOS with SwiftUI](apps/ios) play local files and server media through the [Rust audio core](crates/ffi/src/lib.rs). Both offer Full and Deck, a queue, cover art, tags, elapsed time, EQ, stereo meters and system controls. They share Rust modules for server sign-in, remote control, playlists and caching. Both also list genres, favorites and playlists of a server, set favorites, report plays, show lyrics, search radio stations, download music, even out the volume, go on with similar tracks and limit the streaming quality separately for Wi-Fi and mobile data. Downloads stop when the system ends the app. [Available services and requirements](docs/PROVIDERS.md) vary by platform.

Start in the project root and install the matching generator. The [build script](scripts/mobile.sh) generates bindings and platform libraries. Rerun it after changing the Rust core.

```sh
cargo install uniffi --version 0.33.0 --locked --features cli --bin uniffi-bindgen --debug
```

### Android

Android Auto can browse the queue and local playlists and search by voice on supported devices running Android 9 or later. Connect any required media servers on the phone first. The media browser checks the caller’s package, UID and signing certificate.

The phone app requires Android API 26 or later on ARM64. On Linux or macOS, install JDK 17, Gradle 8.11.1, Android SDK 35 and the NDK. Set `ANDROID_HOME` and `ANDROID_NDK_HOME` to the corresponding directories.

```sh
rustup target add aarch64-linux-android
scripts/mobile.sh android
gradle -p apps/android :app:assembleDebug :app:testDebugUnitTest :app:lintDebug
```

For a release, also run `:app:assembleRelease` and sign with `scripts/android.sh ferrodeck-android-arm64.apk`. For local builds, set the environment variables `ANDROID_KEYSTORE_PATH`, `ANDROID_KEYSTORE_PASSWORD` and `ANDROID_KEY_ALIAS`. Set `ANDROID_KEY_PASSWORD` if the key password differs. Back up the keystore separately for updates.

The test app is at `apps/android/app/build/outputs/apk/debug/app-debug.apk`. The file picker opens regular files directly. Virtual documents without direct file access require a temporary copy in the app cache, limited to 256 MiB.

### iOS

For iPhone and iPad running iOS 17 or later, and for the iOS simulator on macOS with Xcode. The simulator uses the Mac’s architecture.

```sh
rustup target add aarch64-apple-ios
if [ "$(uname -m)" = x86_64 ]; then
    rustup target add x86_64-apple-ios
else
    rustup target add aarch64-apple-ios-sim
fi
scripts/mobile.sh ios
open apps/ios/FerroDeck.xcodeproj
```

Select the `FerroDeck` scheme in Xcode. A physical device requires a signing team. CI builds for the simulator and device separately. MusicKit requires an enabled App ID and user consent. Device acceptance testing requires a signed build.

CarPlay builds require [Apple approval for the audio entitlement](https://developer.apple.com/documentation/carplay/preparing-your-ios-app-for-carplay-development) and a matching provisioning profile. Standard builds leave CarPlay disabled. After generating the iOS bindings, build the queue, playlists and Now Playing interface on a Mac with the approved profile.

```sh
python3 scripts/ios-carplay.py -configuration Release -destination 'generic/platform=iOS' \
  DEVELOPMENT_TEAM="$TEAM_ID" PROVISIONING_PROFILE_SPECIFIER="$PROFILE"
```

## Check rendering

Restart for each comparison or change the display scale.

```sh
SLINT_SCALE_FACTOR=1.25 cargo run --locked -p ferrodeck-desktop
SLINT_SCALE_FACTOR=1.50 cargo run --locked -p ferrodeck-desktop
```

The title bar reports the actual content size in logical pixels and the scale. Resize the window freely between test sizes.

| Key | View | Logical size | Pixels at 125% | Pixels at 150% |
|---|---|---|---|---|
| F1 | Full with EQ curve | 640 × 480 | 800 × 600 | 960 × 720 |
| F2 | Full at minimum size | 360 × 480 | 450 × 600 | 540 × 720 |
| F3 | Deck L | 480 × 144 | 600 × 180 | 720 × 216 |
| F4 | Deck M | 360 × 128 | 450 × 160 | 540 × 192 |
| F5 | Deck S at minimum size | 300 × 112 | 375 × 140 | 450 × 168 |

- **F1** shows the EQ curve. “Flat” displays the zero line. “Contour” and “Presence” show the ten-band frequency response without the preamp, using 96 logarithmically spaced points from 20 Hz to 20 kHz. The curve follows the output device’s sample rate. The automated check uses “Contour” at 48 kHz.
- **F2** shows five bands per group. The arrow switches groups. Below 640 logical pixels, the curve is hidden.
- **F3 through F5** show the three Deck sizes. Choose the **Light** theme under **Settings** and check that the display stays dark. The two rows of segments in L and M remain unlit without an audio signal.
- When the queue is empty, Play opens the file picker. The rightmost window button switches between Full and Deck. The settings button in Full shows keyboard shortcuts and the Slint version.

**Automated check.** On each desktop runner, CI opens the window at both scales, switches views with F1 through F5 and checks window dimensions, the play icon and the EQ curve. Each runner stores its PNGs in the `rendering-<Runner>` artifact. Local runs in a graphical session write images to `target/rendering/`.

```sh
SLINT_SCALE_FACTOR=1.25 cargo run --locked -p ferrodeck-desktop --example render
SLINT_SCALE_FACTOR=1.50 cargo run --locked -p ferrodeck-desktop --example render
```

**Linux verification on December 16, 2026** · Slint 1.18.1, Winit, software renderer, Debian 13. Under Xvfb at 125% and 150%, the player’s rendering example matched the table dimensions with a visible play icon and continuous EQ curve. Under ARM64 emulation, the initial X11 width was wrong when only one scale factor was set. For automated X11 checks, set `WINIT_X11_SCALE_FACTOR` and `SLINT_SCALE_FACTOR` to the same value. The earlier rendering prototype was also tested under Sway. Visual verification on physical HiDPI displays is pending.

[B612 Mono](https://github.com/google/fonts/tree/main/ofl/b612mono) Regular and Bold are embedded as subsets. The [SIL Open Font License 1.1](apps/desktop/fonts/OFL.txt) applies.

## Builds and releases

[CI](.github/workflows/ci.yml) checks pull requests and branch pushes. On `main`, the [release workflow](.github/workflows/release.yml) runs the same checks. After package verification succeeds, it tags each push’s commit with `v0.1.<run number>`. Reruns keep the same mapping. Tags do not trigger another run. Before tagging, the workflow verifies 13 files for seven targets and checks their SHA-256 sums.

For Android, the release workflow uses the Actions secrets `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` and optionally `ANDROID_KEY_PASSWORD`. Without them it produces a `-test.apk` signed with a one-time test key. This cannot update a normally signed installation. Export personal playlists before uninstalling.

CI checks the iPhone and iPad app in the simulator. The device archive remains available as a build artifact. [scripts/ios-ipa.py](scripts/ios-ipa.py) packages the unsigned ARM64 app at `Payload/FerroDeck.app`. Signing on the destination computer still requires separate MusicKit approval to use that feature.

For an ad hoc IPA on registered devices, set all three Actions secrets in the repository. Use `IOS_CERTIFICATE_BASE64` for the Base64-encoded Apple Distribution P12, `IOS_CERTIFICATE_PASSWORD` for its password and `IOS_PROFILE_BASE64` for the Base64-encoded profile for `app.ferrodeck.ios`. An incomplete configuration stops the release. The Team ID comes from the profile. Only the release job on `main` uses these secrets. Never commit keys to the repository.

## License

FerroDeck is licensed under either the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option. The embedded B612 Mono fonts use the [SIL Open Font License 1.1](apps/desktop/fonts/OFL.txt). The Opus decoder (libopus) uses the [BSD 3-Clause License](apps/desktop/fonts/OPUS.txt). Every package contains both texts.
