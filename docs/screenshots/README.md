# FerroDeck in use

## Local playback

The Linux screenshots show the same FLAC track playing. Switching modes with **Ctrl+D** preserves the queue.

![Playback with cover art, track details, the queue and the navigation sidebar](full.png)

![Compact Deck with elapsed time, progress and levels for both channels](deck.png)

We measured the Linux release build with the Russian interface on Debian 13 under Xvfb at 125% scaling. Each run allowed ten seconds to settle, followed by 60 seconds with no playback or network transfers. The second run reversed the order of the two modes.

| Mode | Resident memory | CPU time over 60 seconds |
| --- | --- | --- |
| Full (640 × 480) | 27.97 and 27.93 MiB | 0 ms in both runs |
| Deck (480 × 144) | 25.55 and 27.23 MiB | 10 ms (0.017%) and 0 ms |

At 960 × 640 the current layout used 29.4 MiB and 4 ms of CPU time over 30 idle seconds. Version 0.1.10, measured alongside it, used 29.6 MiB and 4 ms.

The [ARM64 package running under QEMU](linux-arm64.png) shows the smaller Deck of an earlier version at 125% scaling.

## Themes

The settings page shows a preview of every theme. The last one was added from a JSON file. Artwork colors are off here, so the accent comes from the selected theme.

![Settings with previews of the eight included themes and an imported one](themes.png)

## Server libraries

The desktop screenshots use local Navidrome and Jellyfin test servers. Select a library in the sidebar to browse albums with cover art, look up an artist or open the track list.

![Music library showing album covers and the Artists, Albums and Tracks tabs](library-albums.png)

**All libraries** combines every connected server. The line below each title names the server.

![All libraries selected with two connected servers in the sidebar](libraries.png)

![A search for “tide” finds the track on both servers](library-search.png)

Separate tests with Jellyfin 12.4.0 and Navidrome 0.65.0 used two libraries containing 235 and 3 FLAC files. Both servers returned track 233 in the larger library, excluded it from the other library and streamed the original bytes. Searches by artist and album returned all 238 tracks.

## Language selection

The Linux player switched between German and Russian without restarting. On the next launch, it retained Russian even with a German system locale. The main playback screenshots above use English.

| German in Settings | Russian with the menu open |
|---|---|
| ![Settings in German with Deutsch selected](language-de.png) | ![The desktop language menu in Russian with System, English, German and Russian options](language.png) |

## Library

| Personal playlist mixing Jellyfin and Navidrome | Disk usage for audio and covers |
|---|---|
| ![Reordering tracks from two music servers](playlists.png) | ![Cache size, automatic caching and clearing the cache](cache.png) |

The playlist retained its new order after restart. Canceling the confirmation dialog left all four cache files intact. Confirming removed the media files while preserving the playlist and settings.

The English player resumed a sample book at 22.5 seconds. Selecting its last chapter sent a progress update of 65 seconds to the local Audiobookshelf test server. Track names and chapter titles retain their original language.

![Choosing an audiobook chapter in Audiobookshelf](chapters.png)

## Windows

These captures show the layout before the sidebar was added. They include the x64 installer and the installed app running under Wine. Setup installs for the current user. The [ARM64 rendering test at 150%](windows-arm64.png) comes from a CI run on Windows 11 ARM64.

![Windows installer destination folder](windows-setup.png)

![Windows player at 150% with a local queue](windows.png)

The Windows player retained the selected language after restart. We checked the cache and EQ in all three languages. The two captures below show the same Contour preset in English.

| Windows x64 at 125% | Windows x64 at 150% |
|---|---|
| ![Contour preset with ten bands at 125%](windows-eq-125.png) | ![Contour preset with ten bands at 150%](windows-eq-150.png) |

## macOS

The native rendering tests in CI show the “Contour” preset in the smallest wide window. These screenshots come from the Slint example of an earlier version. DMG verification is separate.

| Apple Silicon at 125% | Intel at 150% |
|---|---|
| ![Ten-band equalizer at 125%](macos-eq-125.png) | ![Ten-band equalizer at 150%](macos-eq-150.png) |

## Mobile devices

The signed ARM64 APK ran on Android 14 in an emulator with ARM64 translation. The installed APK matched the download’s SHA-256 hash. Tap **EN** in the toolbar to select a language. The EQ capture shows +2.5 dB at 125 Hz and −1.5 dB at 2 kHz. During these tests, Android occasionally reported an unresponsive system UI.

<img src="android.png" width="235" alt="FerroDeck on Android with controls to choose music and connect sources"> <img src="android-language.png" width="235" alt="System default, English, German and Russian in the Android language menu"> <img src="android-eq.png" width="235" alt="Android equalizer with preamp and ten frequency bands">

Each CI run stores iPhone and iPad simulator screenshots in the `simulator-ios` artifact. They come from the same Xcode build as the device archive. To install on an iPhone or iPad, [sign the IPA](../../README.md#installation).

## Package verification on December 16, 2026

The table lists manual checks. In addition, every release builds all packages on native runners. It installs and removes the Linux and Windows packages, installs the RPM and Arch packages in Fedora and Arch Linux containers, mounts and launches the DMG and starts the APK in an Android emulator.

| Package | Verified | Still pending |
|---|---|---|
| Linux amd64 | Installation and removal on Debian 13 and Ubuntu 24.04, Full and Deck under Xvfb, FLAC through a virtual 48 kHz stereo output | Audio hardware |
| Linux arm64 | Program from the Debian package under QEMU, five window sizes at 125% and 150% | Native ARM device |
| Linux RPM and Arch | Installation, dependency resolution, library check and removal on Fedora and Arch Linux (x86_64) | Desktop session |
| Windows x64 | Installation, update, shortcuts, playback and removal with user data preserved under Wine. Verified portable data in the program folder | Native run of the new packages |
| Windows ARM64 | Architecture, DLL imports, embedded icons and an exact match between the executable inside setup and the portable file. Setup rejects x64 systems | Native launch |
| macOS Universal | HFS+ file system, DMG readback, `/Applications` link target, both architectures, executable permission, page and resource hashes of the ad hoc signature | Mount and launch on macOS |
| iOS and iPadOS | Xcode device archive, unchanged ARM64 executable, both device families, package structure, executable permission, test signing of an extracted copy | Signing with an Apple Account and installation on a device |
| Android ARM64 | Release signature v2 and v3, 16 KiB alignment, installation, launch and opening the EQ in the Android 14 emulator | Physical ARM64 device |
