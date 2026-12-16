//! Remote control through individual user-initiated HTTP requests.
use super::*;

#[derive(Clone, Debug)]
pub struct Zone {
    pub id: String,
    pub name: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum Transport {
    Previous,
    Play,
    Pause,
    Next,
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
        Ok(Self {
            server: Server::from_address(server, matches!(device, Device::Volumio))?,
            device,
        })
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
                }])
            }
            Device::MusicAssistant(auth) => {
                let players = json(self.assistant(auth, "players/all", json!({})))?;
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
                    .take(LIMIT)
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
                        })
                    })
                    .collect()
            }
        }
    }

    pub fn control(&self, id: &str, command: Transport) -> Result<(), String> {
        let action = match command {
            Transport::Previous if matches!(self.device, Device::Volumio) => "prev",
            Transport::Previous => "previous",
            Transport::Play => "play",
            Transport::Pause => "pause",
            Transport::Next => "next",
        };
        let request = match &self.device {
            Device::Volumio if id == "volumio" => self
                .server
                .client
                .get(self.server.url("api/v1/commands/"))
                .query(&[("cmd", action)]),
            Device::MusicAssistant(auth) if self.zones()?.iter().any(|zone| zone.id == id) => self
                .assistant(
                    auth,
                    &format!("players/cmd/{action}"),
                    json!({"player_id":id}),
                ),
            _ => return Err("Zone no longer available.".into()),
        };
        let body = bytes(send(request)?)?;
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
    fn only_volumio_accepts_an_explicit_private_http_address() {
        let local = "http://192.168.1.10:3000";
        assert!(Remote::connect("Volumio", local, "").is_ok());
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
