//! Remote control through individual user-initiated HTTP requests.
use super::*;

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

    fn assistant(&self, auth: &HeaderValue, command: &str, args: Value) -> RequestBuilder {
        self.server
            .client
            .post(self.server.url("api"))
            .header(AUTHORIZATION, auth)
            .json(&json!({
                "message_id": Uuid::new_v4().simple().to_string(),
                "command": command,
                "args": args,
            }))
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
            Device::MusicAssistant(auth) => {
                let players = json(self.assistant(
                    auth,
                    "players/all",
                    json!({"return_unavailable": false}),
                ))?;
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
            Device::MusicAssistant(_) => {
                self.zones()?
                    .into_iter()
                    .find(|zone| zone.id == id)
                    .ok_or("Zone no longer available.")?
                    .volume
            }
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
            Device::MusicAssistant(auth) => self.assistant(
                auth,
                &format!("players/cmd/{action}"),
                json!({"player_id":id}),
            ),
            _ => return Err("Zone no longer available.".into()),
        };
        let response = perform(request)?;
        if matches!(self.device, Device::MusicAssistant(_)) && response.status() == 400 {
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
