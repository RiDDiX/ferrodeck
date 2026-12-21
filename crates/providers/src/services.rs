use ferrodeck_provider_core::Service;

pub static SERVICES: &[Service] = &[
    Service {
        name: "Jellyfin",
        method: "Quick Connect",
        detail: "Enter the server address and confirm the code in a signed-in Jellyfin app.",
        url: None,
    },
    Service {
        name: "Navidrome",
        method: "API key",
        detail: "Create an API key in Navidrome. It stays in memory until you disconnect.",
        url: None,
    },
    Service {
        name: "Airsonic",
        method: "Username and password",
        detail: "Airsonic uses a token and salt. The password stays in memory until you disconnect.",
        url: None,
    },
    Service {
        name: "Spotify",
        method: "Restricted",
        detail: "Spotify policy prohibits integration with other music services.",
        url: None,
    },
    Service {
        name: "Deezer",
        method: "Open externally",
        detail: "Sign in and play music in the Deezer app or browser.",
        url: Some("https://www.deezer.com/"),
    },
    Service {
        name: "Apple Music",
        method: "Open externally",
        detail: "Sign in and play music in Apple Music. MusicKit is available on iOS.",
        url: Some("https://music.apple.com/"),
    },
    Service {
        name: "TIDAL",
        method: "Open externally",
        detail: "Sign in and play music in the TIDAL app or browser.",
        url: Some("https://listen.tidal.com/"),
    },
    Service {
        name: "Plex",
        method: "Device PIN",
        detail: "Confirm the PIN at plex.tv/link. Your servers need a secure direct connection.",
        url: None,
    },
    Service {
        name: "Emby",
        method: "Server account",
        detail: "Sign in with your Emby server account. The server issues a session token.",
        url: None,
    },
    Service {
        name: "Volumio",
        method: "Remote control",
        detail: "Enter the device address, e.g. http://192.168.1.10. HTTP is unencrypted. Use a trusted LAN only.",
        url: None,
    },
    Service {
        name: "Roon Server",
        method: "Remote control",
        detail: "Enter a private IPv4 address and port, e.g. 192.168.1.10:9330. Approve the extension in Roon. Use a trusted LAN only.",
        url: None,
    },
    Service {
        name: "Music Assistant",
        method: "Remote control",
        detail: "Use the Music Assistant address and a token from Settings → Profile → Security. For the Home Assistant app, use the host IP and port 8095.",
        url: None,
    },
    Service {
        name: "Audiobookshelf",
        method: "Server account",
        detail: "Audiobooks with chapters and saved positions. Single files require download permission.",
        url: None,
    },
    Service {
        name: "OpenSubsonic",
        method: "Server account",
        detail: "Requires formPost v1. Enter a username and password, or leave the username blank and enter an API key.",
        url: None,
    },
    Service {
        name: "WebDAV",
        method: "Username and password",
        detail: "Enter the HTTPS address of a WebDAV music folder. Files are read only.",
        url: None,
    },
    Service {
        name: "MPD",
        method: "Remote control",
        detail: "Enter the private IPv4 address and port of a password-free MPD server on a trusted LAN.",
        url: None,
    },
];
