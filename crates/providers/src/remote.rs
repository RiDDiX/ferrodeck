//! Remote control through individual user-initiated HTTP requests.
use super::*;

const PAGE: u32 = 50;

#[derive(Clone, Debug)]
pub struct RemoteTrack {
    pub id: u64,
    pub title: String,
    pub artist: String,
}

#[derive(Clone, Debug)]
pub struct Zone {
    pub id: String,
    pub name: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub volume: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
pub enum Transport {
    Previous,
    Play,
    Pause,
    Next,
    VolumeUp,
    VolumeDown,
}

#[derive(Clone)]
enum Device {
    Volumio,
    MusicAssistant(HeaderValue),
}

#[derive(Clone)]
pub struct Remote {
    server: Server,
    device: Device,
}

impl Remote {
    pub fn connect(name: &str, server: &str, secret: &str) -> Result<Self, String> {
        let device = match name {
            "Volumio" if secret.is_empty() => Device::Volumio,
            "Volumio" => return Err("Leave credentials blank for Volumio.".into()),
            "Music Assistant" => {
                let token = secret.trim();
                if token.is_empty()
                    || token.len() > 8192
                    || !token.bytes().all(|b| b.is_ascii_graphic())
                {
                    return Err("Enter a valid long-lived token.".into());
                }
                Device::MusicAssistant(sensitive(&format!("Bearer {token}"))?)
            }
            _ => return Err("Unknown remote control.".into()),
        };
        let address = server.trim();
        let server = Server::from_address(address, true)?;
        if matches!(device, Device::MusicAssistant(_)) {
            let url = &server.base;
            let loopback = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
            if url.port() == Some(8123)
                || url.path().contains("/hassio_ingress/")
                || url.path().contains("/hassio/ingress/")
                || (url.scheme() == "http"
                    && (strip_http(address).is_none()
                        || (!loopback && (url.port() != Some(8095) || url.path() != "/"))))
            {
                return Err("Use the direct Music Assistant address, usually on port 8095.".into());
            }
        }
        Ok(Self { server, device })
    }

    pub fn is_assistant(&self) -> bool {
        matches!(self.device, Device::MusicAssistant(_))
    }

    fn assistant(&self, command: &str, args: Value) -> Result<RequestBuilder, String> {
        let Device::MusicAssistant(auth) = &self.device else {
            return Err("This action is unavailable for the zone.".into());
        };
        Ok(self
            .server
            .client
            .post(self.server.url("api"))
            .header(AUTHORIZATION, auth)
            .json(&json!({
                "message_id": Uuid::new_v4().simple().to_string(),
                "command": command,
                "args": args,
            })))
    }

    /// One page of tracks, and whether another page follows.
    pub fn tracks(&self, query: &str, page: u32) -> Result<(Vec<RemoteTrack>, bool), String> {
        let offset = page.checked_mul(PAGE).ok_or(INVALID)?;
        let tracks = json(self.assistant(
            "music/tracks/library_items",
            json!({"search":query.trim(), "limit":PAGE + 1, "offset":offset}),
        )?)?;
        let items = tracks
            .as_array()
            .filter(|items| items.len() <= PAGE as usize + 1)
            .ok_or(INVALID)?;
        let rows = items
            .iter()
            .take(PAGE as usize)
            .map(|item| {
                if item.get("provider").is_some_and(|p| p != "library")
                    || item.get("media_type").is_some_and(|kind| kind != "track")
                {
                    return Err(INVALID.into());
                }
                let id = catalog::item_id(&item["item_id"])?
                    .parse::<u64>()
                    .ok()
                    .filter(|&id| id > 0)
                    .ok_or(INVALID)?;
                let artist = item["artists"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|artist| artist["name"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                Ok(RemoteTrack {
                    id,
                    title: required(&item["name"])?.into(),
                    artist,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok((rows, items.len() > PAGE as usize))
    }

    fn zone(&self, id: &str) -> Result<Zone, String> {
        self.zones()?
            .into_iter()
            .find(|zone| zone.id == id)
            .ok_or_else(|| "Zone no longer available.".into())
    }

    pub fn play_track(&self, id: &str, track: u64, append: bool) -> Result<(), String> {
        if !self.is_assistant() || track == 0 {
            return Err("This action is unavailable for the zone.".into());
        }
        self.zone(id)?;
        // A synced player can be listening to its leader's or group's queue.
        let queue =
            json(self.assistant("player_queues/get_active_queue", json!({"player_id":id}))?)?;
        let queue_id = required(&queue["queue_id"]).map_err(|_| "Zone no longer available.")?;
        self.execute(self.assistant(
            "player_queues/play_media",
            json!({
                "queue_id":queue_id,
                "media":format!("library://track/{track}"),
                "option":if append { "add" } else { "play" },
            }),
        )?)
    }

    pub fn zones(&self) -> Result<Vec<Zone>, String> {
        match &self.device {
            Device::Volumio => {
                let state = json(self.server.client.get(self.server.url("api/v1/getState")))?;
                Ok(vec![Zone {
                    id: "volumio".into(),
                    name: "Volumio".into(),
                    title: state["title"].as_str().unwrap_or_default().into(),
                    artist: state["artist"].as_str().unwrap_or_default().into(),
                    playing: required(&state["status"])? == "play",
                    volume: None,
                }])
            }
            Device::MusicAssistant(_) => {
                let players =
                    json(self.assistant("players/all", json!({"return_unavailable": false}))?)?;
                players
                    .as_array()
                    .ok_or(INVALID)?
                    .iter()
                    .filter(|player| {
                        player["available"] == true
                            && player["enabled"] != false
                            && player["hide_in_ui"] != true
                            && player["private"] != true
                    })
                    .map(|player| {
                        let media = &player["current_media"];
                        Ok(Zone {
                            id: required(&player["player_id"])?.into(),
                            name: required(&player["name"])
                                .or_else(|_| required(&player["display_name"]))?
                                .into(),
                            title: media["title"].as_str().unwrap_or_default().into(),
                            artist: media["artist"].as_str().unwrap_or_default().into(),
                            playing: player.get("playback_state").unwrap_or(&player["state"])
                                == "playing",
                            volume: player["volume_level"]
                                .as_u64()
                                .filter(|&level| level <= 100 && player["volume_control"] != "none")
                                .map(|level| level as u32),
                        })
                    })
                    .collect()
            }
        }
    }

    pub fn control(&self, id: &str, command: Transport) -> Result<(), String> {
        let volume = match self.device {
            Device::Volumio => None,
            Device::MusicAssistant(_) => self.zone(id)?.volume,
        };
        let action = match command {
            Transport::Previous if matches!(self.device, Device::Volumio) => "prev",
            Transport::Previous => "previous",
            Transport::Play => "play",
            Transport::Pause => "pause",
            Transport::Next => "next",
            Transport::VolumeUp if volume.is_some() => "volume_up",
            Transport::VolumeDown if volume.is_some() => "volume_down",
            _ => return Err("This action is unavailable for the zone.".into()),
        };
        let request = match &self.device {
            Device::Volumio if id == "volumio" => self
                .server
                .client
                .get(self.server.url("api/v1/commands/"))
                .query(&[("cmd", action)]),
            Device::MusicAssistant(_) => {
                self.assistant(&format!("players/cmd/{action}"), json!({"player_id":id}))?
            }
            _ => return Err("Zone no longer available.".into()),
        };
        self.execute(request)
    }

    fn execute(&self, request: RequestBuilder) -> Result<(), String> {
        let response = perform(request)?;
        if self.is_assistant() && response.status() == 400 {
            let body = bytes(response)?;
            if serde_json::from_slice::<Value>(&body).is_ok_and(|error| error["error_code"] == 8) {
                return Err("The queue is empty. Add music in Music Assistant.".into());
            }
            return Err("Control unavailable. Refresh the zone.".into());
        }
        let body = bytes(checked(response)?)?;
        if body.is_empty() {
            return Ok(());
        }
        let result: Value = serde_json::from_slice(&body).map_err(|_| INVALID)?;
        if result.get("error_code").is_some()
            || !result["error"].is_null()
            || !result["Error"].is_null()
            || result["success"] == false
            || result["status"] == "error"
            || result == false
        {
            return Err("Control unavailable. Refresh the zone.".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::mock;

    const JSON: &str = "application/json";

    #[test]
    fn assistant_browses_a_page_and_targets_the_active_group_queue() {
        const PLAYERS: &str = r#"[{"player_id":"bed","name":"Room","available":true}]"#;
        const QUEUE: &str = r#"{"queue_id":"upstairs"}"#;
        let (base, worker) = mock(vec![
            (
                JSON,
                r#"[
                {"item_id":"4294967297","provider":"library","media_type":"track","name":"One",
                 "artists":[{"name":"Nord"},{"name":"Süd"}]},
                {"item_id":2,"name":"Two"}
            ]"#,
            ),
            (JSON, PLAYERS),
            (JSON, QUEUE),
            (JSON, "null"),
            (JSON, PLAYERS),
            (JSON, QUEUE),
            (JSON, "null"),
        ]);
        let remote = Remote::connect("Music Assistant", &base, "sample").unwrap();
        assert!(remote.is_assistant());
        let (tracks, more) = remote.tracks(" Nord ", 1).unwrap();
        assert!(!more);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].title, "One");
        assert_eq!(tracks[0].artist, "Nord, Süd");
        assert_eq!(tracks[1].artist, "");
        remote.play_track("bed", tracks[0].id, false).unwrap();
        remote.play_track("bed", tracks[1].id, true).unwrap();
        let requests: Vec<Value> = worker
            .join()
            .unwrap()
            .iter()
            .map(|request| {
                assert!(request.starts_with("POST /media/api "));
                assert!(request.contains("authorization: Bearer sample"));
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
            })
            .collect();
        assert_eq!(requests[0]["command"], "music/tracks/library_items");
        assert_eq!(
            requests[0]["args"],
            json!({"search":"Nord","offset":50,"limit":51})
        );
        for (i, option, id) in [(1, "play", 4294967297_u64), (4, "add", 2)] {
            assert_eq!(requests[i]["command"], "players/all");
            assert_eq!(requests[i + 1]["command"], "player_queues/get_active_queue");
            assert_eq!(requests[i + 1]["args"], json!({"player_id":"bed"}));
            assert_eq!(requests[i + 2]["command"], "player_queues/play_media");
            assert_eq!(
                requests[i + 2]["args"],
                json!({
                    "queue_id":"upstairs","option":option,"media":format!("library://track/{id}")
                })
            );
        }
    }

    #[test]
    fn assistant_offers_a_next_page_only_when_more_tracks_exist() {
        let page = |len: u32| {
            let items: Vec<_> = (1..=len)
                .map(|id| json!({"item_id":id,"name":"One"}))
                .collect();
            Value::from(items).to_string()
        };
        let (full, extra) = (page(PAGE), page(PAGE + 1));
        let (base, worker) = mock(vec![(JSON, &full), (JSON, &extra)]);
        let remote = Remote::connect("Music Assistant", &base, "sample").unwrap();
        for more in [false, true] {
            let (tracks, next) = remote.tracks("", 0).unwrap();
            assert_eq!((tracks.len(), next), (PAGE as usize, more));
        }
        assert!(remote.tracks("", u32::MAX).is_err());
        worker.join().unwrap();
    }

    #[test]
    fn assistant_rejects_non_library_tracks_and_unavailable_queues() {
        let (base, worker) = mock(vec![
            (
                JSON,
                r#"[{"item_id":"42","provider":"other","name":"One"}]"#,
            ),
            (JSON, r#"[{"item_id":"http://example","name":"Two"}]"#),
            (JSON, r#"[{"player_id":"bed","available":false}]"#),
            (
                JSON,
                r#"[{"player_id":"bed","name":"Room","available":true}]"#,
            ),
            (JSON, "null"),
        ]);
        let volumio = Remote::connect("Volumio", &base, "").unwrap();
        assert!(!volumio.is_assistant());
        assert!(volumio.tracks("", 0).is_err());
        assert!(volumio.play_track("volumio", 42, true).is_err());
        let remote = Remote::connect("Music Assistant", &base, "sample").unwrap();
        assert!(remote.tracks("", 0).is_err());
        assert!(remote.tracks("", 0).is_err());
        assert!(remote.play_track("bed", 0, true).is_err());
        assert!(remote.play_track("bed", 42, true).is_err());
        assert!(remote.play_track("bed", 42, false).is_err());
        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 5);
        assert!(requests.iter().all(|r| !r.contains("play_media")));
    }

    #[test]
    fn remote_http_is_limited_to_explicit_private_addresses() {
        let local = "http://192.168.1.10:3000";
        assert!(Remote::connect("Volumio", local, "").is_ok());
        assert!(Remote::connect("Volumio", "HTTP://192.168.1.10:3000", "").is_ok());
        assert!(Remote::connect("Volumio", local, "unexpected").is_err());
        assert!(Remote::connect("Music Assistant", local, "sample").is_err());
        assert!(Remote::connect("Music Assistant", "https://host", "").is_err());
        assert!(Remote::connect("Music Assistant", "https://host", "a\r\nb").is_err());
        for address in [
            "http://10.1",
            "http://host.local",
            "http://8.8.8.8",
            "http://169.254.1.1",
            "http://192.168.1.10.example.com",
        ] {
            assert!(Remote::connect("Volumio", address, "").is_err());
            assert!(
                Remote::connect("Music Assistant", &format!("{address}:8095"), "sample").is_err()
            );
        }
    }

    #[test]
    fn music_assistant_uses_the_direct_server_not_home_assistant_ingress() {
        let local = "http://192.168.1.10:8095/";
        assert!(Server::new(local).is_err());
        for address in [
            local,
            "http://10.0.0.2:8095",
            "HTTP://10.0.0.3:8095",
            "https://music.example/prefix",
        ] {
            let remote = Remote::connect("Music Assistant", address, "sample").unwrap();
            assert_eq!(
                remote.server.url("api").as_str(),
                format!("{}/api", address.trim_end_matches('/').to_ascii_lowercase())
            );
        }
        for address in [
            "http://192.168.1.10:8123",
            "http://192.168.1.10:8095/path",
            "http://192.168.1.10:8095?token=x",
            "http://user@192.168.1.10:8095",
            "https://ha.example/api/hassio_ingress/session",
            "https://ha.example/hassio/ingress/music_assistant",
        ] {
            assert!(Remote::connect("Music Assistant", address, "sample").is_err());
        }
    }

    #[test]
    fn volumio_state_and_commands_need_no_credentials() {
        let (base, worker) = mock(vec![
            (JSON, r#"{"title":"Title","artist":"Band","status":"play"}"#),
            (JSON, r#"{"response":"prev Success"}"#),
            (JSON, r#"{"Error":"Failed to execute command"}"#),
        ]);
        let remote = Remote::connect("Volumio", &base, "").unwrap();
        let zones = remote.zones().unwrap();
        assert_eq!(zones[0].title, "Title");
        assert!(zones[0].playing);
        assert_eq!(zones[0].volume, None);
        assert!(remote.control("volumio", Transport::VolumeUp).is_err());
        assert!(remote.control("unknown", Transport::Next).is_err());
        remote.control(&zones[0].id, Transport::Previous).unwrap();
        assert!(remote.control(&zones[0].id, Transport::Pause).is_err());
        let requests = worker.join().unwrap();
        assert!(requests[0].starts_with("GET /media/api/v1/getState "));
        assert!(requests[1].starts_with("GET /media/api/v1/commands/?cmd=prev "));
        assert!(requests[2].starts_with("GET /media/api/v1/commands/?cmd=pause "));
        assert!(requests.iter().all(|r| !r.contains("authorization:")));
    }

    #[test]
    fn music_assistant_volume_is_checked_against_the_current_player() {
        const PLAYERS: &str = r#"[
            {"player_id":"bed","name":"Room","available":true,"volume_level":0,"volume_control":"native"},
            {"player_id":"fixed","name":"Line","available":true,"volume_level":100,"volume_control":"none"},
            {"player_id":"unknown","name":"Deck","available":true,"volume_level":101}
        ]"#;
        let (base, worker) = mock(vec![
            (JSON, PLAYERS),
            (JSON, PLAYERS),
            (JSON, "null"),
            (JSON, PLAYERS),
            (JSON, "null"),
            (JSON, PLAYERS),
            (JSON, PLAYERS),
            ("bad-request", r#"{"error_code":8}"#),
        ]);
        let remote = Remote::connect("Music Assistant", &base, "sample").unwrap();
        let zones = remote.zones().unwrap();
        assert_eq!(zones[0].volume, Some(0));
        assert_eq!(zones[1].volume, None);
        assert_eq!(zones[2].volume, None);
        remote.control("bed", Transport::VolumeUp).unwrap();
        remote.control("bed", Transport::VolumeDown).unwrap();
        assert!(remote.control("fixed", Transport::VolumeDown).is_err());
        assert!(
            remote
                .control("bed", Transport::Play)
                .unwrap_err()
                .contains("queue")
        );
        let requests = worker.join().unwrap();
        for (request, command) in [(&requests[2], "volume_up"), (&requests[4], "volume_down")] {
            let body: Value =
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(body["command"], format!("players/cmd/{command}"));
            assert_eq!(body["args"], json!({"player_id":"bed"}));
        }
    }

    #[test]
    fn music_assistant_filters_and_checks_target_before_control() {
        const PLAYERS: &str = r#"[
            {"player_id":"bed","name":"Room","available":true,"playback_state":"playing","current_media":{"artist":"Band","title":"Title"}},
            {"player_id":"private","available":true,"private":true},
            {"player_id":"hidden","available":true,"hide_in_ui":true},
            {"player_id":"offline","available":false}
        ]"#;
        let (base, worker) = mock(vec![
            (JSON, PLAYERS),
            (JSON, PLAYERS),
            (JSON, "null"),
            (JSON, "[]"),
        ]);
        let remote = Remote::connect("Music Assistant", &base, "sample").unwrap();
        let zones = remote.zones().unwrap();
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].artist, "Band");
        assert!(zones[0].playing);
        remote.control("bed", Transport::Previous).unwrap();
        assert!(remote.control("bed", Transport::Play).is_err());
        let requests = worker.join().unwrap();
        for r in &requests {
            assert!(r.starts_with("POST /media/api "));
            assert!(r.contains("authorization: Bearer sample"));
        }
        let body: Value =
            serde_json::from_str(requests[2].split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body["command"], "players/cmd/previous");
        assert_eq!(body["args"], json!({"player_id":"bed"}));
        assert!(requests[3].contains("players/all"));
    }
}
