# FerroDeck · Playback and sign-in

Provider terms as of December 16, 2026

## Available in the desktop player

Under **Sources**, connect several library accounts and use one remote control at a time. When the same service has several connections, the host and a short account fingerprint distinguish them. One Plex account can supply multiple servers. Desktop can keep sign-ins for [Plex](#remembering-plex) and [other servers](#remembering-other-servers).

Local server tests covered Navidrome 0.65.0 with cached playback and seeking while the server was stopped, Jellyfin 12.4.0 with Quick Connect, cover art and FLAC, and Audiobookshelf 2.39.0 with M4B, chapter navigation and resume after signing in again. An isolated Plex Media Server 1.43.6 test covered two music libraries, artists, albums, search and FLAC streaming. It used a local connection without Plex account sign-in. An isolated Music Assistant 2.11.1 server with two demo players covered transport, volume, track search across two pages, playback and adding tracks to a group queue. The OpenSubsonic adapter streamed FLAC from Navidrome 0.65.0 using both sign-in methods. A local MPD 0.24.4 instance with a null output and software mixer covered play, pause, next, metadata and volume. A read-only rclone WebDAV server covered nested folders, saved tracks and byte-range seeks. Other protocols were tested with simulated responses. Tests with personal accounts and physical devices are still pending. The mobile apps use the same Rust adapters through UniFFI.

| Service | Sign-in and current capabilities |
|---|---|
| Jellyfin | Enter the HTTPS address and confirm the Quick Connect code in an app where you are signed in. Load tracks, cover art and original files through the session. |
| Plex | Request a device PIN and confirm it at plex.tv/link in the system browser. FerroDeck lists music libraries from reachable servers you own. Each needs a verified direct HTTPS connection through an IPv4 `plex.direct` address. Shared servers and relay connections are excluded. The registered device can renew its authorization. |
| Navidrome | Enter your own OpenSubsonic API key. |
| OpenSubsonic | The server must advertise [formPost v1](https://opensubsonic.github.io/docs/extensions/formpost/). Enter a username and password, or leave the username blank and enter an [API key](https://opensubsonic.github.io/docs/extensions/apikeyauth/) if the server advertises that extension. |
| Airsonic | Use your server account. The adapter generates a new salt for each Subsonic request. |
| Emby | Sign in to your server with your username and password. Subsequent requests use the session token. |
| Audiobookshelf | Use a server account with download permission. Supports single-file items from each accessible book library. Fetch chapters and listening position through `GET /api/items/{id}?expanded=1&include=progress` and sync progress in seconds through `PATCH /api/me/progress/{id}`. |
| WebDAV | Enter a direct HTTPS folder address, username and password. Read-only [WebDAV](https://www.rfc-editor.org/rfc/rfc4918.html) listing and streaming with HTTP Basic authentication. |
| MPD | Enter a private IPv4 address and port such as `192.168.1.10:6600`. Use a trusted LAN and a server that accepts [MPD commands](https://mpd.readthedocs.io/en/stable/protocol.html) without a password. The connection is unencrypted. Supports transport, metadata and volume where available. |
| Volumio | REST at the device address. Use unencrypted HTTP only on a trusted local network with a private IPv4 address. |
| Roon Server | Enter a private IPv4 address and port. Approve the extension in Roon and choose a zone. The adapter checks zone state after each action. An unchanged display or delayed response may leave the action unconfirmed. |
| Music Assistant | [Connect directly](#music-assistant) with a profile token. Search tracks, add them to a player’s queue and control playback and volume. |
| Apple Music, Deezer, TIDAL | Open the provider’s website externally. Sign-in and playback take place there. The player has no session of its own. |
| Spotify | Disabled in the overview with an explanation. The optional Connect adapter is off in the default build. |

### Remembering other servers

**Remember this sign-in on this device** is on by default for Jellyfin, Navidrome, OpenSubsonic, Airsonic, Emby, Audiobookshelf and WebDAV on desktop. After a successful sign-in, FerroDeck stores one entry per account in macOS Keychain, Windows Credential Manager or Linux Secret Service. Jellyfin, Emby and Audiobookshelf entries hold session tokens. Navidrome and OpenSubsonic API keys are stored as entered. Airsonic, WebDAV and OpenSubsonic accounts with a username need the password itself, because these protocols issue no token. Settings on disk contain only the service name and a fingerprint of the account.

At launch the player reconnects in the background. If the store is locked or the server is unreachable, open the service and choose **Retry saved sign-in**. The entry stays intact. **Forget saved sign-in** or disconnecting the server deletes it. Portable Windows builds and a second running copy keep sign-ins in memory only. Mobile apps do not save these accounts yet.

### Remembering Plex

**Remember Plex on this device** saves the registered device identifier and its private key after successful linking. Desktop uses macOS Keychain, Windows Credential Manager or Linux Secret Service. Portable Windows builds keep the sign-in in memory. Mobile uses the iOS Keychain or Android Keystore-protected storage. No credential is stored with downloaded music or exported playlists.

Desktop retrieves the credential in the background and requests fresh authorization from [Plex](https://developer.plex.tv/pms/). If the store is locked or the network is down, unlock or reconnect and choose **Retry saved sign-in**. A failed restore leaves the key intact. After revocation, choose **Forget saved sign-in** and request another code. Disconnecting Plex on desktop also removes the saved sign-in. On mobile choose **Use saved Plex sign-in** to reconnect. Disconnecting one server leaves stored keys intact. The disconnect-all action deletes them.

On macOS, keep the bundle ID `app.ferrodeck.desktop` and set `FERRODECK_MACOS_SIGN_IDENTITY` to the same installed signing identity when running `scripts/macos.sh` for successive builds. Default packages are ad hoc signed. A changed [code signing identity](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements) can trigger another Keychain access prompt. Test by replacing the installed app with a newer signed build, then reopening an existing Plex playlist.

New Plex playlist entries use the verified server machine identifier and metadata rating key. The player resolves the current audio part at playback. Older file-part references require the original server address and part. Songs saved that way do not show as saved in the library, so saving one again adds a second entry. If a library was rebuilt or the source identifier changed, add the track again from its current library.

### Server playlists

The star opens local mixed-source playlists first. Choose **Server playlists** to fetch destinations from the track’s own server. Plex supports ordinary audio playlists with numeric metadata IDs. Smart playlists are excluded. Jellyfin creates private audio playlists. Emby and the Subsonic family (Navidrome, Airsonic and OpenSubsonic) use their respective create and append operations. Available ownership and read-only flags filter results, and the server decides whether the account can write. Server saves may append duplicates. After an interrupted request, check the server before trying again.

### Browsing and search

Choose a music library to browse **Albums**, **Artists** or **Tracks**. Open an artist to see their albums, then open an album to see its tracks in playback order. **Refresh** reloads collections on connected servers. If a server is offline, its last known collections stay visible while the others update.

Choose **Tracks** for playable results, **Artists** for artists whose albums you can browse, or **Albums** for records you can open. **All libraries** searches connected libraries and shows the source of each artist or album. The artist and album options search music libraries only. Select one library to restrict the search to that collection. Local files, remote playback zones and external services stay outside this search.

| Service | Library selection and search |
| --- | --- |
| Jellyfin and Emby | **Artists** searches album artists, so guest performers may be absent. **Albums** searches music albums. **Tracks** also expands matching artists and albums into playable tracks and removes duplicate matches within the library. |
| Plex | Each music section appears separately, with the server name when several servers are online. **Artists** and **Albums** search names in the selected category. **Tracks** matches track, artist and album titles. |
| Navidrome, OpenSubsonic and Airsonic | Search requests only the chosen result type from Subsonic `search3` in the selected music folder. Matching depends on the server index. Opening an artist uses `getArtist`, which can include albums from other folders of the same account. Airsonic uses its directory tree for the full track list. The OpenSubsonic adapter uses an empty search to list all tracks and artists, which requires server support. |
| WebDAV | **Tracks** searches file and folder names within the selected tree. Listings use `PROPFIND` with depth 1, up to 2 MiB per directory. The player follows direct children only and skips unsupported names, including paths over 768 UTF-8 bytes and names containing a percent sign. Saved references use relative paths, so renaming a file requires adding it again. |
| Audiobookshelf | Choose a book library. FerroDeck checks each page of book metadata for matching titles, authors or series. A rare match can take longer to find in a large collection. |

The browser requests up to 200 items per page from paginated endpoints. It can search three servers at once and shows results as they arrive. A library with few matches yields after four pages. **Load more** continues from there. A failed page can be retried without losing earlier results. If one server does not respond, the other libraries still return their results, and **Load more** retries that server. The desktop count shows how many items are loaded and adds a plus sign when more pages are available.

### Plays and favorites

FerroDeck tells the server of a track that it plays, so play counts and “recently played” stay right. Subsonic servers count a play after half of a track or four minutes. Jellyfin, Emby and Plex apply their own rules. Turn this off with **Report plays to the server** in the settings.

The heart marks a favorite on the server itself: a star on Subsonic servers, a favorite on Jellyfin and Emby and the highest rating on Plex.

### Artists and similar music

Subsonic servers need an outside service such as Last.fm for top songs and similar artists. Without it, FerroDeck sorts the songs of the artist by their play count, and the list of similar artists stays empty. Jellyfin and Emby compare genres. Plex uses its own analysis and offers it only for libraries that have one. WebDAV and Audiobookshelf offer neither.

### Shared queue

The Subsonic API keeps one queue per account. With **Continue on other devices**, FerroDeck saves its queue there on every track change, on pause and every 30 seconds. It contains only tracks of the server that owns the current track, and at most 1000 of them around the current one.

### Smart playlists

Jellyfin, Emby and Plex apply all rules themselves. The Subsonic API cannot sort songs, so FerroDeck combines its lists: random songs, songs of a genre, starred songs, or the songs of the first 60 albums in the chosen order. A song from an album further down may then be missing. WebDAV and Audiobookshelf offer no rules.

### Playback

The player shows track number, year, genre, bit depth and bitrate when the service reports them. Original media passes to the decoder through a queue capped at 512 KiB. When the [cache](../README.md#offline-cache) is enabled, permitted audio and covers share a disk LRU. Track IDs are scoped to a provider and an account fingerprint. Changing the Navidrome key changes that fingerprint. Switching or disconnecting discards the previous fetch. A network request already in progress may continue until it times out.

For seeking, the player checks HTTP 206 and `Content-Range`. If the server ignores the range request and returns HTTP 200, the decoder reads from the beginning to the requested position where the format allows it. The seek control stays disabled without known length or duration. A slow Jellyfin test server serving FLAC covers playback before transfer completion, both seek paths and a forced disconnection.

Each cover and JSON response is limited to 2 MiB. The unpaged Subsonic artist list (`getArtists`) may use up to 8 MiB. Library accounts require HTTPS, with an HTTP exception for local loopback tests. Redirects are disabled.

Remote controls show a snapshot. **Refresh** fetches the latest state. Previous, play, pause and next act on the selected zone. The local EQ and bottom control bar still apply to this device.

### Music Assistant

1. Open Music Assistant and create a [long-lived access token](https://www.music-assistant.io/api/) under **Settings → Profile → Security**. Home Assistant access tokens do not work here.
2. In FerroDeck, choose **Sources → Music Assistant**. Enter the direct HTTPS address of the Music Assistant server and paste the token. Leave off `/api`.
3. If you run the [Home Assistant app](https://www.music-assistant.io/integration/installation/) on a trusted LAN without HTTPS, use the host’s private IPv4 address with port 8095, for example `http://192.168.1.10:8095`. **Connect via HTTP** sends the token unencrypted. The Home Assistant dashboard on port 8123 and its sidebar links are unsuitable for this connection.
4. Choose a player. Open **Tracks** on desktop or **Browse tracks** on mobile to search the Music Assistant library. Use the arrows to move through pages of 50 tracks.
5. Choose **Play** to start a track now or **+** beside the track to add it to the queue. A grouped player may share its active queue with other players. The **−** and **+** controls beside the volume adjust it on supported players. Use **Refresh** to see changes made elsewhere.

Music Assistant plays the audio on the selected player. Its tracks stay separate from **All libraries**, the local queue, EQ and offline cache.

## Mobile accounts

Server adapters use their own sign-in methods. The iOS app also includes MusicKit search with `ApplicationMusicPlayer`. The Android app does not bundle a MusicKit SDK. No Deezer partner access is available.

The optional public build settings `FERRODECK_SPOTIFY_CLIENT_ID` and `FERRODECK_TIDAL_CLIENT_ID` come from Xcode or Gradle, or from Actions variables with the same names. Both are empty by default. For an approved app, register the exact redirect URI. On iOS use `app.ferrodeck.ios://auth/spotify` or `app.ferrodeck.ios://auth/tidal`. On Android use `app.ferrodeck.android://auth/spotify` or `app.ferrodeck.android://auth/tidal`. The Rust adapter generates state and PKCE S256 for each attempt, validates the destination and expiry, and exchanges the code once. iOS presents sign-in through ASWebAuthenticationSession and uses Keychain. Android uses Custom Tabs and Keystore-protected storage. Connecting an account alone does not enable mobile Spotify or TIDAL playback.

## Target support on five platforms

Each cell uses the sign-in method in its row unless it specifies a variant. **D** means direct decoding in Rust, **N** a native provider player on this device and **R** remote control of another player. **L** opens an existing public link externally without a session in FerroDeck. **–** means no access is planned. **P** allows a preview at most. `*` indicates a conditional option that requires the checks below.

**Full tracks from Deezer and TIDAL play outside FerroDeck.** FerroDeck opens the link in the provider app or browser. OAuth sign-in in the system browser is a separate operation and does not unlock playback inside FerroDeck.

| Service | Linux (X11/Wayland) | macOS | Windows | iOS | Android | Sign-in and protocol |
|---|---|---|---|---|---|---|
| Spotify | – (R*) | – (R*) | – (R*) | – (R* App Remote) | – (R* App Remote) | Blocked in the multi-service product. Technical options include Web API with code + PKCE, a Connect target or app authorization |
| Deezer | L | L | L | L | L | External app/website. OAuth and catalog access require confirmed app access. No verified public path for full tracks |
| Apple Music | L | N on macOS 14+ | L | N on iOS 15+ | N* | MusicAuthorization on Apple platforms, MusicKit Auth and an externally signed developer token on Android |
| TIDAL | L | L | L | L (P*) | L (P*) | Code + PKCE for permitted user data. Device Login only when enabled. Previews only in the official player |
| Plex | D | D | D | D | D | Device PIN in the system browser, JWK/JWT, server selection and authorized media path |
| Jellyfin | D | D | D | D | D | Quick Connect or user sign-in through the server API, then a session token |
| Emby | D | D | D | D | D | Server and user sign-in, client-specific AccessToken |
| Navidrome | D | D | D | D | D | OpenSubsonic with a personal API key, or Subsonic with token and salt |
| OpenSubsonic | D | D | D | D | D | Discover extensions before sending credentials. Use form POST with token and salt or a supported API key |
| Airsonic | D | D | D | D | D | Subsonic with token and salt. Verify OpenSubsonic extensions before use |
| WebDAV | D | D | D | D | D | HTTPS Basic authentication, directory listing and range reads |
| MPD | R | R | R | R | R | Password-free private IPv4 endpoint on a trusted LAN |
| Volumio | R | R | R | R | R | Device address, local REST and Socket.IO interfaces. Access depends on installation and proxy |
| Roon Server | R | R | R | R | R | Enable the extension on the server, authorization token per Core, pairing and zone selection |
| Music Assistant | R (D*) | R (D*) | R (D*) | R (D*) | R (D*) | Server login or long-lived token, HTTP or WebSocket API. A dedicated Sendspin receiver needs separate evaluation |
| Audiobookshelf | D | D | D | D | D | Server sign-in with JWT and refresh or an API key. Books and podcasts, chapters and progress |

**Controls.** D supports local gain, EQ, ReplayGain and actual level measurement. Seeking requires verified time or byte addressing and a suitable decoder. For N, P and R, each session determines which commands it accepts. Volume may affect a zone, depend on system buttons or be unavailable. L and – have no transport bar for that service. A link only opens a known destination. It gives FerroDeck no status information or control over the external app.

## Limits of the four online services

**Cover accent.** Apple Music and TIDAL use the default accent. Neither the [MusicKit terms, section 3.3.6 D](https://developer.apple.com/support/terms/apple-developer-program-license-agreement/) nor the [TIDAL guidelines](https://developer.tidal.com/documentation/guidelines/guidelines-design-guidelines) establish permission for the proposed custom color analysis. Exclude these covers from analysis and the accent cache.

### Spotify

The [Developer Policy, section III.5](https://developer.spotify.com/policy) prohibits integration with streams or content from other services. This already affects a multi-source product. Separate tabs or a remote switch do not establish an exception. **Keep Spotify sign-in, content, search and controls out of the combined release without a documented exception.** [As of December 8](https://developer.spotify.com/personal/blog/2026-12-08-updates-to-spotify-for-developers), the personal offering covers up to five users. Spotify lists January 7, 2027 as the transition date for existing developers.

- The [Web API](https://developer.spotify.com/personal/documentation/web-api/reference/start-a-users-playback) controls an active Connect device. Start/Resume requires Premium. [iOS](https://developer.spotify.com/personal/documentation/ios/getting-started) and [Android](https://developer.spotify.com/personal/documentation/android/tutorials/getting-started) can control the Spotify app, which owns the audio session.
- [Soloist](https://developer.spotify.com/personal/documentation/soloist) is a separate official Connect player for Linux, Apple Silicon and Windows x86_64. Personal-use builds last 90 days. Soloist does not provide an embeddable PCM decoder. Do not install it automatically or bundle it.

**Reference review.** [Spotifast at 8ded37c](https://github.com/crmne/spotifast/blob/8ded37c6c07a41f2639e957a45b5d454eafee6e6/docs/_reference/how-it-connects.md) separates Web API access from playback. [Sign-in](https://github.com/crmne/spotifast/blob/8ded37c6c07a41f2639e957a45b5d454eafee6e6/src/auth.rs) uses a system browser and PKCE. The [build](https://github.com/crmne/spotifast/blob/8ded37c6c07a41f2639e957a45b5d454eafee6e6/Cargo.toml) integrates several components from a custom librespot fork. Soloist runs as a separate player.

**Separate test build.** `cargo run --locked -p ferrodeck-desktop --features spotify` enables a native [librespot](https://github.com/librespot-org/librespot) receiver in `ferrodeck-provider-spotify`. Use it only with your own approval and client ID. Register `http://127.0.0.1:43821/spotify` as the redirect URI. The app requests the `streaming` scope. After signing in successfully, select “FerroDeck” as the Connect target. Output uses Rodio 0.23 and CPAL 0.18. It cannot access the shared playlist or disk cache. The adapter uses no client ID from the reference project. Verify with the provider whether your account and app registration allow this flow. The standard release excludes this receiver.

### Deezer

[In November 2026, Deezer was not accepting new app registrations](https://en.deezercommunity.com/features-feedback-44/request-for-permission-to-use-the-deezer-api-for-a-commercial-web-application-83619?postid=269448). The Deezer team describes [restrictions on new private API access](https://en.deezercommunity.com/features-feedback-44/api-auth-impossible-80857?postid=254887) and [the lack of public playback for individual developers](https://en.deezercommunity.com/features-feedback-44/apis-to-enable-3rd-party-apps-ndk-not-available-javascript-sdk-not-working-76108?postid=222090). These statements make no commitments about current partner agreements. Do not assume an existing app identifier, PKCE support, a Connect endpoint or full-track access. Before enabling the service, verify registration, allowed redirects, token exchange and the SDK on each target platform. Until then, only external links are available.

### Apple Music

[MusicKit](https://developer.apple.com/musickit/) lists Swift, Android and Web. [ApplicationMusicPlayer](https://developer.apple.com/documentation/musickit/applicationmusicplayer) runs inside the app. On iOS/macOS, configure the App ID and MusicKit capability. Use the framework to check user consent, token management and subscription capabilities. The OS requirements apply only to this feature. FerroDeck has its own minimum versions. Android has a separate native authentication and playback SDK. Before release, demonstrate the complete sign-in, playback and background flow with a signed build on a device. Keep the private signing key outside the app at all times. [Token management](https://developer.apple.com/documentation/applemusicapi/user-authentication-for-musickit) and [key management](https://developer.apple.com/help/account/capabilities/create-a-media-identifier-and-private-key/) are separate tasks.

No equivalent public native MusicKit SDK has been verified for Linux or Windows. The REST API supplies no unrestricted audio stream. [FairPlay Streaming](https://developer.apple.com/streaming/fps/) grants no general access to protected subscription music. On Android the provider handles content protection. Under the [MusicKit terms](https://developer.apple.com/support/terms/apple-developer-program-license-agreement/), users must initiate playback. Provide standard controls and present content unchanged in its intended context. Do not capture audio, apply a custom EQ or permanently copy provider content.

### TIDAL

The [authorization documentation](https://developer.tidal.com/documentation/api-sdk/api-sdk-authorization) describes PKCE. The public sample players for [iOS](https://github.com/tidal-music/tidal-sdk-ios/blob/main/Sources/Player/README.md) and [Android](https://github.com/tidal-music/tidal-sdk-android/blob/main/player/README.md) describe only Client Credentials for 30-second previews. User and device flows in the SDK do not establish permission for full tracks. If a client secret is needed, keep it on a confidential service. Set up that service only after access is confirmed.

The [Developer Terms](https://developer.tidal.com/documentation/guidelines/guidelines-developer-terms-3_0) limit public access and describe an exception for embeds. The [SDK rules](https://developer.tidal.com/documentation/api-sdk/api-sdk-overview) require the official, unmodified player and the [design guidelines](https://developer.tidal.com/documentation/guidelines/guidelines-design-guidelines) require attribution with a backlink. Do not use web embeds, fetch streams directly or claim generic TIDAL Connect client support. Offer a separately labeled preview only after approval for this specific application type and a successful device test. Full tracks remain blocked.

## Self-hosted services and reference tests

| Service | Approach and reference | Checks before release |
|---|---|---|
| Plex | [PMS, JWT authentication and Direct Play](https://developer.plex.tv/pms/) recommend the PIN flow with a public device key for new apps. Confirm the PIN, refresh the JWT and identify permitted servers and Media/Part. | Test rejection, expiry, server switching and transcoding. Send the token only to the intended server. Protect the device key in secure storage. |
| Jellyfin | [Quick Connect](https://jellyfin.org/docs/general/server/quick-connect/) generates a visible code and an internal secret. After confirmation, sign in through the [session API](https://kotlin-sdk.jellyfin.org/guide/authentication.html). AuthenticateByName is an alternative. Evaluate PlaybackInfo and the [audio stream](https://typescript-sdk.jellyfin.org/functions/generated-client.AudioApiAxiosParamCreator.html). | Test disabled Quick Connect, cancellation, expired connections, user permissions, original and transcoded playback, and Start/Progress/Stop with correct ticks. Do not default to admin API keys. |
| Emby | Implement [user authentication](https://dev.emby.media/doc/restapi/User-Authentication.html) and the [audio API](https://dev.emby.media/reference/RestAPI/AudioService/getAudioByIdByStreamfilename.html) separately. | Keep device IDs stable. Test loss of permissions, logout, audio format and seeking. Verify behavior independently of Jellyfin. |
| Navidrome | Follow the [server contract](https://navidrome.org/docs/developers/subsonic-api/) and [API key extension](https://opensubsonic.github.io/docs/extensions/apikeyauth/). Send the API key alone. After sign-in, verify extensions, stream, cover art, ReplayGain and transcode offset. | Never combine API keys with user parameters. Test older servers without extensions, partial responses and JSON errors despite HTTP 200. |
| Airsonic | Use the [Subsonic baseline](https://airsonic.github.io/docs/api/) with ping, search, album, cover and stream. Legacy authentication needs a fresh salt per request. The client must retrieve the password from secure storage or ask the user again. | Test with and without extensions, incompatible LDAP sign-in and missing range support. Never switch automatically to passwords in URLs or hex encoding. |
| Volumio | Use [REST](https://developers.volumio.com/api/rest-api) for state and commands, [Socket.IO](https://developers.volumio.com/api/websocket-api) for pushState. The documented LAN examples provide no universal SSO flow. | Check Engine.IO version and access protection per firmware. A bare WebSocket cannot substitute for Socket.IO. Without push, refresh after actions and indicate data freshness. |
| Roon Server | Use [extension authorization](https://github.com/RoonLabs/node-roon-api/blob/master/README.md) and [transport](https://roonlabs.github.io/node-roon-api/RoonApiTransport.html) over LAN. Consider [roon-api](https://docs.rs/roon-api/latest/roon_api/) for SOOD, MOO, Browse and zones in Rust. Connect TokenStore to OS storage. | Test manual addressing when discovery fails, pairing, revocation, disabled seeking and fixed zone volume. Use the Node reference for documentation only. |
| Music Assistant | Send `players/all`, `players/cmd/…`, `music/tracks/library_items`, `player_queues/get_active_queue` and `player_queues/play_media` to the [server API](https://www.music-assistant.io/api/) via `POST /api` with a Music Assistant bearer token. | Validate the schema and reload the snapshot on reconnect. [Sendspin](https://www.music-assistant.io/player-support/sendspin/) requires its own clock-synchronized receiver. Offer a local path only after checking permissions, clock drift, buffering and latency. |
| Audiobookshelf | Use [JWT rotation](https://github.com/advplyr/audiobookshelf/discussions/4460), an [API key](https://audiobookshelf.org/docs/documentation/server-management/api-keys/) or, on compatible servers, [OIDC](https://audiobookshelf.org/docs/documentation/server-management/oidc-authentication/). Use the [API](https://api.audiobookshelf.org/) for play sessions, chapters, progress, sync and close. | Test multi-file books, episode IDs, resume across file boundaries, conflicting progress and server versions. Offer only supported direct tracks. HLS needs a separate transport. |

**Roon carries no local PCM in this design.** Public transport commands address a zone. The [Connect stream example](https://github.com/RoonLabs/roon-connect-stream-example) sends a source to Roon. It does not turn FerroDeck into a [Roon Ready receiver with RAAT](https://roon.app/en/compatibility/audio). Such an endpoint requires a partner integration that has yet to be confirmed.

**The documented Audiobookshelf [library schema](https://github.com/advplyr/audiobookshelf/blob/master/docs/objects/Library.yaml) covers only books and podcasts.** Music entered as a book can play using the available data. A dedicated music library with albums, genres and song search requires a verified server extension.

## Proposed shared sign-in contract

1. **Start.** Rust creates a short-lived ID for each attempt with the provider, instance, expected issuer and redirect destination. For OAuth public clients, use Authorization Code, PKCE S256, cryptographically random state and, for OIDC, a nonce. Request only required scopes. Never distribute a shared static app key. Follow [RFC 8252](https://www.rfc-editor.org/rfc/rfc8252.html) and [RFC 9700](https://www.rfc-editor.org/rfc/rfc9700.html).
2. **System dialog.** On desktop, bind to a free port on 127.0.0.1 before opening the system browser. An example with a registered path is `http://127.0.0.1:<port>/auth/callback`. Check each provider’s port rules, such as [Spotify’s](https://developer.spotify.com/personal/documentation/web-api/concepts/redirect_uri). Use [ASWebAuthenticationSession](https://developer.apple.com/documentation/authenticationservices/aswebauthenticationsession/) on iOS and [Auth Tab or Custom Tabs](https://developer.chrome.com/docs/android/custom-tabs/guide-auth-tab) on Android. Prefer verified HTTPS app links. `ferrodeck://auth/callback` is a possible project-specific return route. It does not prove ownership. For OAuth with a private scheme, use a registered reverse domain under your control in accordance with RFC 8252. Never invent a domain.
3. **Return.** Validate scheme, host, path, port, state, expiry and provider binding. With multiple issuers, also verify the issuer or register separate redirects. Use the verifier and code exactly once. On timeout or cancellation, close the listener and discard pending operations. If the process terminates without a valid transaction, restart the flow.
4. **PIN and device code.** Show only the user-facing code and the verification address supplied by the provider. Keep device keys and internal secrets inside the adapter. Poll only during an active attempt and at the provider’s interval. For OAuth device flows, follow [RFC 8628](https://www.rfc-editor.org/rfc/rfc8628.html), including slow_down, expiry and cancellation. Plex and Jellyfin have their own flows.
5. **Runtime.** Allow only one refresh at a time per account. Replace rotated tokens before subsequent requests and require reauthentication on revocation. Retry only safe, repeatable requests once. Never duplicate transport commands. On disconnect, cancel tasks, revoke access on the server where possible and delete the local key, images and account data. Report failed revocation.
6. **Networking and storage.** Use TLS with system trust and no global certificate exceptions. Send credentials only to the bound origin. Treat signed media URLs as secrets. Exclude queries, codes, headers, keys and tokens from logs, telemetry, cache keys and view state. Clearly label unencrypted device protocols and restrict them to explicitly selected LAN targets. Never forward credentials automatically over HTTP.
7. **Local network.** Request permission only when adding a LAN service. On [iOS](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy), explain local network access and check multicast entitlement for discovery methods that require it. On [Android 17 targeting API 37 or later](https://developer.android.com/privacy-and-security/local-network-permission), account for the runtime permission for direct LAN access. Manual addresses can replace unavailable discovery. They cannot override denied network access.

The client combines only sources that explicitly allow it. Routing media through an intermediate server grants no additional usage rights.
