use super::{INVALID, Transport, Zone, lan_endpoint};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddrV4, TcpStream},
    time::Duration,
};

pub struct Mpd(SocketAddrV4);

impl Mpd {
    pub fn connect(address: &str) -> Result<Self, String> {
        lan_endpoint(address).map(Self)
    }

    fn request(&self, command: &str) -> Result<String, String> {
        const TIMEOUT: Duration = Duration::from_secs(5);
        const UNREACHABLE: &str = "MPD is unavailable.";
        let socket =
            TcpStream::connect_timeout(&self.0.into(), TIMEOUT).map_err(|_| UNREACHABLE)?;
        socket
            .set_read_timeout(Some(TIMEOUT))
            .map_err(|_| UNREACHABLE)?;
        socket
            .set_write_timeout(Some(TIMEOUT))
            .map_err(|_| UNREACHABLE)?;
        let mut reader = BufReader::new(socket.take(64 * 1024));
        let mut reply = String::new();
        reader.read_line(&mut reply).map_err(|_| INVALID)?;
        if !reply.starts_with("OK MPD ") || !reply.ends_with('\n') {
            return Err(INVALID.into());
        }
        writeln!(reader.get_mut().get_mut(), "{command}").map_err(|_| UNREACHABLE)?;
        reply.clear();
        loop {
            let start = reply.len();
            if reader.read_line(&mut reply).map_err(|_| UNREACHABLE)? == 0 {
                return Err(INVALID.into());
            }
            match &reply[start..] {
                "OK\n" => return Ok(reply),
                line if line.starts_with("ACK ") => return Err("MPD rejected the command.".into()),
                _ => {}
            }
        }
    }

    pub fn zones(&self) -> Result<Vec<Zone>, String> {
        let reply = self.request("command_list_begin\nstatus\ncurrentsong\ncommand_list_end")?;
        let field = |key| reply.lines().find_map(|line| line.strip_prefix(key));
        Ok(vec![Zone {
            id: "mpd".into(),
            name: format!("MPD · {}", self.0),
            title: field("Title: ")
                .or_else(|| field("Name: "))
                .unwrap_or_default()
                .into(),
            artist: field("Artist: ").unwrap_or_default().into(),
            playing: match field("state: ") {
                Some("play") => true,
                Some("pause" | "stop") => false,
                _ => return Err(INVALID.into()),
            },
            volume: field("volume: ")
                .and_then(|v| v.parse().ok())
                .filter(|v| *v <= 100),
        }])
    }

    pub fn control(&self, zone: &str, action: Transport) -> Result<(), String> {
        if zone != "mpd" {
            return Err("Zone no longer available.".into());
        }
        let command = match action {
            Transport::Previous => "previous",
            Transport::Play => "play",
            Transport::Pause => "pause 1",
            Transport::Next => "next",
            Transport::VolumeUp | Transport::VolumeDown => {
                let Some(level) = self.zones()?[0].volume else {
                    return Err("This action is unavailable for the zone.".into());
                };
                let next = if matches!(action, Transport::VolumeUp) {
                    (level + 5).min(100)
                } else {
                    level.saturating_sub(5)
                };
                return self.request(&format!("setvol {next}")).map(drop);
            }
        };
        self.request(command).map(drop)
    }
}

#[test]
fn private_mpd_reads_metadata_and_sends_only_explicit_transport() {
    use std::net::TcpListener;
    assert!(Mpd::connect("8.8.8.8:6600").is_err());
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Mpd::connect(&server.local_addr().unwrap().to_string()).unwrap();
    let worker = std::thread::spawn(move || {
        for (command, reply) in [
            (
                "command_list_begin\nstatus\ncurrentsong\ncommand_list_end\n",
                "state: play\nvolume: -1\nTitle: A: B\nArtist: Band\nOK\n",
            ),
            ("pause 1\n", "OK\n"),
            ("next\n", "ACK [4@0] {next} denied\n"),
        ] {
            let (mut socket, _) = server.accept().unwrap();
            socket.write_all(b"OK MPD 0.24.0\n").unwrap();
            let mut bytes = vec![0; command.len()];
            socket.read_exact(&mut bytes).unwrap();
            assert_eq!(bytes, command.as_bytes());
            socket.write_all(reply.as_bytes()).unwrap();
        }
    });
    let zone = client.zones().unwrap().pop().unwrap();
    assert!(zone.playing);
    assert_eq!(zone.title, "A: B");
    assert_eq!(zone.volume, None);
    assert!(client.control("other", Transport::Play).is_err());
    client.control("mpd", Transport::Pause).unwrap();
    assert!(client.control("mpd", Transport::Next).is_err());
    worker.join().unwrap();
}
