//! Speakers in the local network: DLNA renderers and Chromecast devices.
use crate::INVALID;
use reqwest::{Url, blocking::Client, header::CONTENT_TYPE, redirect::Policy};
use roxmltree::Document;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const TRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:";
const CONNECTIONS: &str = "urn:schemas-upnp-org:service:ConnectionManager:";
const UNREACHABLE: &str = "The speaker did not answer.";
const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
pub struct Speaker {
    /// Stays the same when the address changes.
    pub id: String,
    pub name: String,
    pub address: IpAddr,
    kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
enum Kind {
    /// The service versions and where to send commands.
    Dlna {
        transport: (String, Url),
        connections: Option<(String, Url)>,
    },
    Chromecast(u16),
}

/// How a speaker wants the uncompressed sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Wav,
    /// Without a header, high byte first.
    L16,
}

impl Format {
    pub fn mime(self) -> &'static str {
        match self {
            Self::Wav => "audio/wav",
            Self::L16 => "audio/L16;rate=48000;channels=2",
        }
    }
}

/// Ask the local network and wait this long for answers.
pub fn speakers(time: Duration) -> Vec<Speaker> {
    let (mut found, casts) = thread::scope(|scope| {
        let casts = scope.spawn(|| chromecasts(time).unwrap_or_default());
        (
            renderers(time).unwrap_or_default(),
            casts.join().unwrap_or_default(),
        )
    });
    found.extend(casts);
    found.sort_by_cached_key(|s| (s.name.to_lowercase(), s.id.clone()));
    found.dedup_by(|a, b| a.id == b.id);
    found
}

/// Send a question to a multicast group and collect the answers.
fn ask(
    group: (Ipv4Addr, u16),
    question: &[u8],
    time: Duration,
    mut answer: impl FnMut(&[u8], IpAddr),
) -> io::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_multicast_ttl_v4(2)?;
    let start = Instant::now();
    let mut buffer = [0; 9000];
    let mut asked = 0;
    while let Some(left) = time.checked_sub(start.elapsed()) {
        // Packets get lost, so ask twice.
        if asked < 2 && start.elapsed() >= time / 4 * asked {
            socket.send_to(question, group)?;
            asked += 1;
        }
        socket.set_read_timeout(Some(left.min(time / 4).max(Duration::from_millis(1))))?;
        if let Ok((size, from)) = socket.recv_from(&mut buffer) {
            answer(&buffer[..size], from.ip());
        }
    }
    Ok(())
}

fn client() -> Result<Client, String> {
    Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| "Could not start HTTP client.".into())
}

fn renderers(time: Duration) -> Result<Vec<Speaker>, String> {
    let question = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\n\
        MAN: \"ssdp:discover\"\r\nMX: 2\r\n\
        ST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n";
    let group = (Ipv4Addr::new(239, 255, 255, 250), 1900);
    let mut places = HashSet::new();
    ask(group, question.as_bytes(), time, |data, from| {
        if let Some(url) = location(&String::from_utf8_lossy(data), from) {
            places.insert(url);
        }
    })
    .map_err(|e| e.to_string())?;
    let client = client()?;
    Ok(thread::scope(|scope| {
        let tasks: Vec<_> = places
            .into_iter()
            .take(64)
            .map(|url| {
                let client = &client;
                scope.spawn(move || {
                    let response = client.get(url.clone()).send().ok()?;
                    let mut text = String::new();
                    response.take(256 * 1024).read_to_string(&mut text).ok()?;
                    renderer(&text, &url)
                })
            })
            .collect();
        tasks
            .into_iter()
            .filter_map(|task| task.join().ok()?)
            .collect()
    }))
}

/// Where a device describes itself. It may only speak for itself.
fn location(answer: &str, from: IpAddr) -> Option<Url> {
    let line = answer.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("location").then(|| value.trim())
    })?;
    let url = Url::parse(line).ok()?;
    let own = url.host_str()?.parse::<IpAddr>().ok()? == from;
    (url.scheme() == "http" && own).then_some(url)
}

fn renderer(text: &str, place: &Url) -> Option<Speaker> {
    let document = Document::parse(text).ok()?;
    let find = |node: roxmltree::Node, name: &str| {
        let node = node.descendants().find(|n| n.tag_name().name() == name)?;
        Some(node.text()?.trim().to_owned()).filter(|s| !s.is_empty())
    };
    let service = |wanted: &str| {
        document
            .descendants()
            .filter(|n| n.tag_name().name() == "service")
            .find_map(|node| {
                let kind = find(node, "serviceType").filter(|k| k.starts_with(wanted))?;
                let url = place.join(&find(node, "controlURL")?).ok()?;
                (url.host_str() == place.host_str()).then_some((kind, url))
            })
    };
    let root = document.root_element();
    Some(Speaker {
        id: format!("dlna:{}", find(root, "UDN")?),
        name: find(root, "friendlyName")?,
        address: place.host_str()?.parse().ok()?,
        kind: Kind::Dlna {
            transport: service(TRANSPORT)?,
            connections: service(CONNECTIONS),
        },
    })
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A command for a DLNA service. Returns the answer.
fn command(service: &(String, Url), action: &str, arguments: &str) -> Result<String, String> {
    let (kind, url) = service;
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
        <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
        s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>\
        <u:{action} xmlns:u=\"{kind}\">{arguments}</u:{action}></s:Body></s:Envelope>"
    );
    let response = client()?
        .post(url.clone())
        .header(CONTENT_TYPE, "text/xml; charset=\"utf-8\"")
        .header("SOAPAction", format!("\"{kind}#{action}\""))
        .body(body)
        .send()
        .map_err(|_| UNREACHABLE)?;
    if !response.status().is_success() {
        return Err("The speaker refused the sound.".into());
    }
    let mut text = String::new();
    let answer = response.take(256 * 1024).read_to_string(&mut text);
    answer.map_err(|_| UNREACHABLE)?;
    Ok(text)
}

fn description(url: &str, format: Format) -> String {
    let kind = format.mime();
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" \
        xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
        xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\">\
        <item id=\"0\" parentID=\"-1\" restricted=\"1\"><dc:title>FerroDeck</dc:title>\
        <upnp:class>object.item.audioItem.musicTrack</upnp:class>\
        <res protocolInfo=\"http-get:*:{kind}:DLNA.ORG_OP=00;DLNA.ORG_CI=1;\
        DLNA.ORG_FLAGS=01700000000000000000000000000000\">{}</res></item></DIDL-Lite>",
        escape(url)
    )
}

impl Speaker {
    /// The address of this computer that the speaker can reach.
    pub fn own_address(&self) -> io::Result<IpAddr> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        socket.connect((self.address, 9))?;
        Ok(socket.local_addr()?.ip())
    }

    pub fn format(&self) -> Format {
        let Kind::Dlna {
            connections: Some(service),
            ..
        } = &self.kind
        else {
            return Format::Wav;
        };
        let known = command(service, "GetProtocolInfo", "").unwrap_or_default();
        let known = known.to_ascii_lowercase();
        let wav = ["audio/wav", "audio/x-wav", "audio/wave"];
        if known.contains("audio/l16") && !wav.iter().any(|k| known.contains(k)) {
            Format::L16
        } else {
            Format::Wav
        }
    }

    /// Fetch and play a program without an end.
    pub fn play(&self, url: &str, format: Format) -> Result<(), String> {
        match &self.kind {
            Kind::Dlna { transport, .. } => {
                // Some renderers accept a new program only after a stop.
                let _ = command(transport, "Stop", "<InstanceID>0</InstanceID>");
                let arguments = format!(
                    "<InstanceID>0</InstanceID><CurrentURI>{}</CurrentURI>\
                    <CurrentURIMetaData>{}</CurrentURIMetaData>",
                    escape(url),
                    escape(&description(url, format))
                );
                command(transport, "SetAVTransportURI", &arguments)?;
                let arguments = "<InstanceID>0</InstanceID><Speed>1</Speed>";
                command(transport, "Play", arguments).map(|_| ())
            }
            Kind::Chromecast(port) => {
                Chromecast::connect((self.address, *port).into())?.play(url, format)
            }
        }
    }

    pub fn stop(&self) -> Result<(), String> {
        match &self.kind {
            Kind::Dlna { transport, .. } => {
                command(transport, "Stop", "<InstanceID>0</InstanceID>").map(|_| ())
            }
            Kind::Chromecast(port) => Chromecast::connect((self.address, *port).into())?.stop(),
        }
    }
}

const CAST: &[&str] = &["_googlecast", "_tcp", "local"];

fn chromecasts(time: Duration) -> io::Result<Vec<Speaker>> {
    // One question for pointers, with the answer sent back to this socket.
    let mut question = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in CAST {
        question.push(label.len() as u8);
        question.extend(label.as_bytes());
    }
    question.extend([0, 0, 12, 0x80, 1]);
    let mut found: Vec<Speaker> = Vec::new();
    let group = (Ipv4Addr::new(224, 0, 0, 251), 5353);
    ask(group, &question, time, |data, from| {
        if let Some(speaker) = chromecast(data, from)
            && found.iter().all(|s| s.id != speaker.id)
        {
            found.push(speaker);
        }
    })?;
    Ok(found)
}

/// Read a name in a DNS packet. Returns its labels and where it ends.
fn labels(data: &[u8], mut at: usize) -> Option<(Vec<String>, usize)> {
    let mut labels = Vec::new();
    let mut end = None;
    for _ in 0..64 {
        let size = usize::from(*data.get(at)?);
        match size {
            0 => return Some((labels, end.unwrap_or(at + 1))),
            1..=63 => {
                let label = data.get(at + 1..at + 1 + size)?;
                labels.push(String::from_utf8_lossy(label).into_owned());
                at += 1 + size;
            }
            // A pointer to an earlier name.
            192.. => {
                end.get_or_insert(at + 2);
                at = (size & 63) << 8 | usize::from(*data.get(at + 1)?);
            }
            _ => return None,
        }
    }
    None
}

fn chromecast(data: &[u8], from: IpAddr) -> Option<Speaker> {
    let number = |at: usize| {
        Some(usize::from(u16::from_be_bytes([
            *data.get(at)?,
            *data.get(at + 1)?,
        ])))
    };
    let mut at = 12;
    for _ in 0..number(4)? {
        at = labels(data, at)?.1 + 4;
    }
    let (mut port, mut id, mut name) = (None, None, None);
    for _ in 0..number(6)? + number(8)? + number(10)? {
        let (owner, start) = labels(data, at)?;
        let (kind, size) = (number(start)?, number(start + 8)?);
        let body = start + 10;
        at = body + size;
        data.get(..at)?;
        let own = owner.len() == CAST.len() + 1
            && (owner[1..].iter().zip(CAST)).all(|(a, b)| a.eq_ignore_ascii_case(b));
        if !own {
            continue;
        }
        match kind {
            33 => port = Some(number(body + 4)? as u16),
            16 => {
                let mut text = data.get(body..body + size)?;
                while let Some((&size, rest)) = text.split_first() {
                    let entry = String::from_utf8_lossy(rest.get(..usize::from(size))?);
                    match entry.split_once('=') {
                        Some(("id", value)) => id = Some(value.to_owned()),
                        Some(("fn", value)) => name = Some(value.to_owned()),
                        _ => {}
                    }
                    text = &rest[usize::from(size)..];
                }
            }
            _ => {}
        }
    }
    Some(Speaker {
        id: format!("cast:{}", id?),
        name: name?,
        address: from,
        kind: Kind::Chromecast(port?),
    })
}

/// Every device signs its own certificate, so there is nothing to compare it with.
#[derive(Debug)]
struct AnyDevice(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyDevice {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let known = &self.0.signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, cert, dss, known)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let known = &self.0.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, dss, known)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// The player that every Chromecast brings along.
const PLAYER: &str = "CC1AD845";
const DEVICE: &str = "receiver-0";

struct Chromecast<S> {
    stream: S,
    deadline: Instant,
}

impl Chromecast<rustls::StreamOwned<rustls::ClientConnection, TcpStream>> {
    // Ring is the provider of every other connection here too.
    #[allow(deprecated)]
    fn connect(address: SocketAddr) -> Result<Self, String> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyDevice(provider)))
            .with_no_client_auth();
        let name = address.ip().into();
        let session = rustls::ClientConnection::new(Arc::new(config), name);
        let session = session.map_err(|e| e.to_string())?;
        let socket = TcpStream::connect_timeout(&address, Duration::from_secs(5))
            .and_then(|s| s.set_read_timeout(Some(PATIENCE)).map(|_| s))
            .and_then(|s| s.set_write_timeout(Some(PATIENCE)).map(|_| s))
            .map_err(|_| UNREACHABLE)?;
        Ok(Self::new(rustls::StreamOwned::new(session, socket)))
    }
}

impl<S: Read + Write> Chromecast<S> {
    fn new(stream: S) -> Self {
        Self {
            stream,
            deadline: Instant::now() + PATIENCE,
        }
    }

    fn send(&mut self, to: &str, topic: &str, message: &Value) -> Result<(), String> {
        let topic = format!("urn:x-cast:com.google.cast.{topic}");
        // A small protocol buffer: version 0, sender, receiver, topic, text.
        let mut data = vec![0x08, 0];
        let message = message.to_string();
        for (tag, text) in [(0x12, "sender-0"), (0x1a, to), (0x22, &*topic)] {
            field(&mut data, tag, text);
        }
        data.extend([0x28, 0]);
        field(&mut data, 0x32, &message);
        let mut packet = (data.len() as u32).to_be_bytes().to_vec();
        packet.extend(data);
        let sent = self.stream.write_all(&packet);
        sent.and_then(|_| self.stream.flush())
            .map_err(|_| UNREACHABLE.into())
    }

    /// Read until a message gives an answer.
    fn wait<T>(
        &mut self,
        answer: impl Fn(&Value) -> Option<Result<T, String>>,
    ) -> Result<T, String> {
        while Instant::now() < self.deadline {
            let mut size = [0; 4];
            self.stream.read_exact(&mut size).map_err(|_| UNREACHABLE)?;
            let size = u32::from_be_bytes(size) as usize;
            if size > 256 * 1024 {
                return Err(INVALID.into());
            }
            let mut data = vec![0; size];
            self.stream.read_exact(&mut data).map_err(|_| UNREACHABLE)?;
            let (from, text) = message(&data).ok_or(INVALID)?;
            let Ok(message) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if message["type"] == "PING" {
                self.send(&from, "tp.heartbeat", &json!({"type": "PONG"}))?;
            } else if let Some(answer) = answer(&message) {
                return answer;
            }
        }
        Err(UNREACHABLE.into())
    }

    fn open(&mut self, to: &str) -> Result<(), String> {
        let connect = json!({"type": "CONNECT", "origin": {}});
        self.send(to, "tp.connection", &connect)
    }

    fn play(&mut self, url: &str, format: Format) -> Result<(), String> {
        self.open(DEVICE)?;
        let launch = json!({"type": "LAUNCH", "appId": PLAYER, "requestId": 1});
        self.send(DEVICE, "receiver", &launch)?;
        let app = self.wait(|m| {
            if m["type"] == "LAUNCH_ERROR" {
                return Some(Err("The speaker refused the sound.".into()));
            }
            running(m, "transportId").map(Ok)
        })?;
        self.open(&app)?;
        let load = json!({"type": "LOAD", "requestId": 2, "autoplay": true, "media": {
            "contentId": url, "contentType": format.mime(), "streamType": "LIVE",
            "metadata": {"metadataType": 0, "title": "FerroDeck"},
        }});
        self.send(&app, "media", &load)?;
        self.wait(|m| match m["type"].as_str()? {
            "MEDIA_STATUS" => {
                let state = m["status"][0]["playerState"].as_str()?;
                matches!(state, "PLAYING" | "BUFFERING").then_some(Ok(()))
            }
            "LOAD_FAILED" | "LOAD_CANCELLED" | "INVALID_REQUEST" => {
                Some(Err("The speaker refused the sound.".into()))
            }
            _ => None,
        })
    }

    fn stop(&mut self) -> Result<(), String> {
        self.open(DEVICE)?;
        let status = json!({"type": "GET_STATUS", "requestId": 1});
        self.send(DEVICE, "receiver", &status)?;
        let session =
            self.wait(|m| (m["type"] == "RECEIVER_STATUS").then(|| Ok(running(m, "sessionId"))))?;
        // Another app may have taken over the device.
        let Some(session) = session else {
            return Ok(());
        };
        let stop = json!({"type": "STOP", "sessionId": session, "requestId": 2});
        self.send(DEVICE, "receiver", &stop)?;
        self.wait(|m| (m["type"] == "RECEIVER_STATUS").then_some(Ok(())))
    }
}

/// A detail of the player, if it runs.
fn running(status: &Value, key: &str) -> Option<String> {
    let apps = status["status"]["applications"].as_array()?;
    let app = apps.iter().find(|app| app["appId"] == PLAYER)?;
    app[key].as_str().map(Into::into)
}

fn field(data: &mut Vec<u8>, tag: u8, text: &str) {
    data.push(tag);
    let mut size = text.len();
    while size > 127 {
        data.push(size as u8 | 128);
        size >>= 7;
    }
    data.push(size as u8);
    data.extend(text.as_bytes());
}

/// The sender and the text of a message.
fn message(data: &[u8]) -> Option<(String, String)> {
    let mut at = 0;
    let number = |at: &mut usize| {
        let mut value = 0usize;
        for shift in (0..35).step_by(7) {
            let byte = *data.get(*at)?;
            *at += 1;
            value |= usize::from(byte & 127) << shift;
            if byte < 128 {
                return Some(value);
            }
        }
        None
    };
    let (mut from, mut text) = (String::new(), String::new());
    while at < data.len() {
        let tag = number(&mut at)?;
        let value = number(&mut at)?;
        if tag & 7 == 2 {
            let bytes = data.get(at..at.checked_add(value)?)?;
            at += value;
            match tag >> 3 {
                2 => from = String::from_utf8_lossy(bytes).into_owned(),
                6 => text = String::from_utf8_lossy(bytes).into_owned(),
                _ => {}
            }
        } else if tag & 7 != 0 {
            return None;
        }
    }
    Some((from, text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, net::TcpListener};

    const HOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    #[test]
    fn a_device_speaks_only_for_itself() {
        let answer =
            |host: &str| format!("HTTP/1.1 200 OK\r\nLocation: http://{host}/d.xml\r\n\r\n");
        assert!(location(&answer("127.0.0.1:80"), HOST).is_some());
        assert_eq!(location(&answer("10.0.0.1"), HOST), None);
        assert_eq!(location("HTTP/1.1 200 OK\r\n", HOST), None);
    }

    #[test]
    fn a_renderer_is_described_and_gets_commands() {
        let listener = TcpListener::bind((HOST, 0)).unwrap();
        let place = format!("http://{}/d.xml", listener.local_addr().unwrap());
        let text = r#"<root xmlns="urn:schemas-upnp-org:device-1-0"><device><friendlyName> Hall </friendlyName><UDN>uuid:1</UDN><serviceList>
            <service><serviceType>urn:schemas-upnp-org:service:ConnectionManager:1</serviceType><controlURL>/cm</controlURL></service>
            <service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType><controlURL>av/control</controlURL></service>
            </serviceList></device></root>"#;
        let place = Url::parse(&place).unwrap();
        let speaker = renderer(text, &place).unwrap();
        assert_eq!((&*speaker.id, &*speaker.name), ("dlna:uuid:1", "Hall"));
        assert_eq!(speaker.own_address().unwrap(), HOST);
        assert_eq!(
            renderer(&text.replace("av/control", "http://10.0.0.1/x"), &place),
            None
        );
        assert_eq!(renderer("<root/>", &place), None);

        let server = thread::spawn(move || {
            let answers = ["http-get:*:audio/L16;rate=44100:*", "", "", ""];
            answers.map(|answer| {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                while !String::from_utf8_lossy(&request).contains("</s:Envelope>") {
                    let size = stream.read(&mut buffer).unwrap();
                    request.extend(&buffer[..size]);
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                )
                .unwrap();
                String::from_utf8(request).unwrap()
            })
        });
        assert_eq!(speaker.format(), Format::L16);
        speaker.play("http://127.0.0.1/a?b&c", Format::Wav).unwrap();
        let requests = server.join().unwrap();
        assert!(requests[1].contains("AVTransport:1#Stop"));
        assert!(requests[2].starts_with("POST /av/control "));
        assert!(requests[2].contains("<CurrentURI>http://127.0.0.1/a?b&amp;c</CurrentURI>"));
        assert!(requests[2].contains("http-get:*:audio/wav:"));
        assert!(requests[3].contains("<Speed>1</Speed>"));
        assert_eq!(
            speaker.play("http://a/", Format::Wav).unwrap_err(),
            UNREACHABLE
        );
    }

    #[test]
    fn a_chromecast_is_found_by_its_records() {
        let mut data = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 2];
        let record = |data: &mut Vec<u8>, kind: u8, body: &[u8]| {
            data.extend([0, kind, 0, 1, 0, 0, 0, 9, 0, body.len() as u8]);
            data.extend(body);
        };
        for label in CAST {
            data.push(label.len() as u8);
            data.extend(label.as_bytes());
        }
        data.push(0);
        // The pointer record holds the full name, and the others point to it.
        let name = data.len() + 10;
        record(&mut data, 12, b"\x04Hall\xc0\x0c");
        data.extend([0xc0, name as u8]);
        record(&mut data, 16, b"\x05id=ab\x07fn=Hall\x02ca");
        data.extend([0xc0, name as u8]);
        record(&mut data, 33, &[0, 0, 0, 0, 0x1f, 0x49, 0]);
        let speaker = chromecast(&data, HOST).unwrap();
        assert_eq!((&*speaker.id, &*speaker.name), ("cast:ab", "Hall"));
        assert_eq!(speaker.kind, Kind::Chromecast(8009));
        for size in 0..data.len() {
            assert_eq!(chromecast(&data[..size], HOST), None);
        }
        // Names that point at themselves end the search.
        data[name] = 0xc0;
        data[name + 1] = name as u8;
        assert_eq!(chromecast(&data, HOST), None);
    }

    /// Answers from a list, and everything that was sent.
    #[derive(Default)]
    struct Fake {
        answers: VecDeque<u8>,
        sent: Vec<u8>,
    }

    impl Read for Fake {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.answers.read(buffer)
        }
    }

    impl Write for Fake {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.sent.write(data)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn talk(answers: &[Value]) -> Chromecast<Fake> {
        let mut device = Chromecast::new(Fake::default());
        for answer in answers {
            device.send("sender-0", "receiver", answer).unwrap();
        }
        let sent = std::mem::take(&mut device.stream.sent);
        device.stream.answers = sent.into();
        device
    }

    #[test]
    fn a_chromecast_starts_its_player_and_stops_only_that() {
        let app = |id: &str| {
            json!({"type": "RECEIVER_STATUS", "status": {"applications": [
                {"appId": id, "transportId": "web-1", "sessionId": "s1"}]}})
        };
        let mut device = talk(&[
            json!({"type": "RECEIVER_STATUS", "status": {}}),
            json!({"type": "PING"}),
            app(PLAYER),
            json!({"type": "MEDIA_STATUS", "status": [{"playerState": "IDLE"}]}),
            json!({"type": "MEDIA_STATUS", "status": [{"playerState": "PLAYING"}]}),
        ]);
        device.play("http://a/b", Format::Wav).unwrap();
        let mut sent = &device.stream.sent[..];
        let mut texts = Vec::new();
        while let Some((size, rest)) = sent.split_first_chunk() {
            let (data, rest) = rest.split_at(u32::from_be_bytes(*size) as usize);
            texts.push(message(data).unwrap().1);
            sent = rest;
        }
        let kinds = ["CONNECT", "LAUNCH", "PONG", "CONNECT", "LOAD"];
        assert_eq!(texts.len(), kinds.len());
        assert!((texts.iter().zip(kinds)).all(|(text, kind)| text.contains(kind)));
        assert!(texts[4].contains(r#""contentId":"http://a/b""#));

        let refused = json!({"type": "LOAD_FAILED"});
        assert!(
            talk(&[app(PLAYER), refused])
                .play("http://a", Format::Wav)
                .is_err()
        );
        let mut device = talk(&[app("other")]);
        device.stop().unwrap();
        assert!(!String::from_utf8_lossy(&device.stream.sent).contains("STOP"));
        let mut device = talk(&[app(PLAYER), app("other")]);
        device.stop().unwrap();
        assert!(String::from_utf8_lossy(&device.stream.sent).contains(r#""sessionId":"s1""#));
        assert_eq!(talk(&[]).stop().unwrap_err(), UNREACHABLE);
        assert_eq!(message(&[0x12, 200, 200, 200, 200, 200, 1]), None);
    }
}
