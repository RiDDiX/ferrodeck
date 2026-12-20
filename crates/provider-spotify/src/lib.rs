//! Spotify Connect requires a separate app registration with its own client ID.
#![cfg(feature = "connect")]

use ferrodeck_providers::{OAuth, Transport, Zone};
use librespot_connect::{ConnectConfig, Spirc};
use librespot_core::{Session, SessionConfig, authentication::Credentials, config::DeviceType};
use librespot_playback::{
    audio_backend::{Sink, SinkError, SinkResult},
    convert::Converter,
    decoder::AudioPacket,
    mixer,
    player::{Player, PlayerEvent},
};
use std::sync::{Arc, Mutex};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    time::{Duration, Instant},
};
use tokio::runtime::Runtime;

// The bundled backend requires an incompatible second version of CPAL.
#[derive(Default)]
struct Output {
    player: Option<rodio::Player>,
    device: Option<rodio::MixerDeviceSink>,
}

impl Output {
    fn connect(mixer: &rodio::mixer::Mixer, first: rodio::buffer::SamplesBuffer) -> rodio::Player {
        // The mixer adopts the channel count and sample rate on connection.
        let (output, queue) = rodio::Player::new();
        output.append(first);
        mixer.add(queue);
        output
    }

    fn wait_until_queued(&self, max: usize) -> SinkResult<()> {
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.player.as_ref().is_some_and(|p| p.len() > max) {
            if Instant::now() >= deadline {
                return Err(SinkError::OnWrite("Device not responding.".into()));
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        Ok(())
    }
}

impl Sink for Output {
    fn start(&mut self) -> SinkResult<()> {
        let mut sink = rodio::DeviceSinkBuilder::open_default_sink()
            .map_err(|e| SinkError::ConnectionRefused(e.to_string()))?;
        sink.log_on_drop(false);
        self.player = None;
        self.device = Some(sink);
        Ok(())
    }

    fn stop(&mut self) -> SinkResult<()> {
        let result = self.wait_until_queued(0);
        // The device still buffers the last samples fetched by the mixer.
        if result.is_ok()
            && self.player.is_some()
            && let Some(device) = &self.device
        {
            let config = device.config();
            let seconds = match config.buffer_size() {
                rodio::cpal::BufferSize::Fixed(frames) => {
                    f64::from(*frames) / f64::from(config.sample_rate().get())
                }
                _ => 0.05,
            };
            std::thread::sleep(Duration::from_secs_f64((2. * seconds).min(0.5)));
        }
        *self = Self::default();
        result
    }

    fn write(&mut self, packet: AudioPacket, converter: &mut Converter) -> SinkResult<()> {
        let device = self
            .device
            .as_ref()
            .ok_or_else(|| SinkError::NotConnected("No audio device".into()))?;
        let samples = packet
            .samples()
            .map_err(|e| SinkError::OnWrite(e.to_string()))?;
        self.wait_until_queued(7)?;
        let source = rodio::buffer::SamplesBuffer::new(
            u16::from(librespot_playback::NUM_CHANNELS)
                .try_into()
                .unwrap(),
            librespot_playback::SAMPLE_RATE.try_into().unwrap(),
            converter.f64_to_f32(samples),
        );
        if let Some(output) = &self.player {
            output.append(source);
        } else {
            self.player = Some(Self::connect(device.mixer(), source));
        }
        Ok(())
    }
}

pub struct Receiver {
    zone: Arc<Mutex<Zone>>,
    device: Spirc,
    runtime: Runtime,
}

const ADDRESS: &str = "127.0.0.1:43821";
pub const REDIRECT: &str = "http://127.0.0.1:43821/spotify";
const FAILED: &str = "Spotify Connect unavailable. Check your account and permissions.";

fn callback(line: &str) -> Option<String> {
    let path = line
        .strip_prefix("GET /spotify?")?
        .strip_suffix(" HTTP/1.1")?;
    if path
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '#')
    {
        return None;
    }
    Some(format!("{REDIRECT}?{path}"))
}

impl Receiver {
    pub fn login(client_id: &str, cancelled: impl Fn() -> bool) -> Result<Self, String> {
        let listener =
            TcpListener::bind(ADDRESS).map_err(|_| "Local sign-in port already in use.")?;
        listener.set_nonblocking(true).map_err(|_| FAILED)?;
        let attempt = OAuth::begin("Spotify", client_id, REDIRECT)?;
        webbrowser::open(attempt.url()).map_err(|_| "System browser unavailable.")?;
        let deadline = Instant::now() + Duration::from_secs(300);
        let token = loop {
            if cancelled() || Instant::now() >= deadline {
                return Err("Spotify sign-in ended.".into());
            }
            let (mut socket, _) = match listener.accept() {
                Ok(pair) => pair,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                Err(_) => return Err(FAILED.into()),
            };
            socket.set_nonblocking(false).map_err(|_| FAILED)?;
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .map_err(|_| FAILED)?;
            let mut line = String::new();
            if BufReader::new((&socket).take(8192))
                .read_line(&mut line)
                .is_err()
                || !line.ends_with("\r\n")
            {
                continue;
            }
            let Some(url) = callback(line.trim_end()) else {
                continue;
            };
            let _=socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nReturn to FerroDeck.");
            drop(socket);
            break attempt.finish(&url)?.access;
        };
        drop(listener);
        if cancelled() {
            return Err("Sign-in cancelled.".into());
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|_| FAILED)?;
        let zone = Arc::new(Mutex::new(Zone {
            id: "spotify".into(),
            name: "FerroDeck".into(),
            title: String::new(),
            artist: String::new(),
            playing: false,
            volume: None,
        }));
        let device = runtime.block_on(async {
            let session = Session::new(
                SessionConfig {
                    client_id: client_id.into(),
                    ..Default::default()
                },
                None,
            );
            let mixer = mixer::find(None).ok_or(FAILED)?(Default::default()).map_err(|_| FAILED)?;

            let player = Player::new(
                Default::default(),
                session.clone(),
                mixer.get_soft_volume(),
                || Box::new(Output::default()),
            );
            let mut events = player.get_player_event_channel();
            let state = zone.clone();
            tokio::spawn(async move {
                while let Some(event) = events.recv().await {
                    let mut current = state.lock().unwrap();
                    match event {
                        PlayerEvent::Playing { .. } => current.playing = true,
                        PlayerEvent::Paused { .. }
                        | PlayerEvent::Stopped { .. }
                        | PlayerEvent::SessionDisconnected { .. }
                        | PlayerEvent::EndOfTrack { .. } => current.playing = false,
                        PlayerEvent::TrackChanged { audio_item } => current.title = audio_item.name,
                        _ => {}
                    }
                }
            });
            let config = ConnectConfig {
                name: "FerroDeck".into(),
                device_type: DeviceType::Computer,
                ..Default::default()
            };
            let start = Spirc::new(
                config,
                session,
                Credentials::with_access_token(token),
                player,
                mixer,
            );
            let (device, task) = tokio::time::timeout(Duration::from_secs(30), start)
                .await
                .map_err(|_| FAILED)?
                .map_err(|_| FAILED)?;
            tokio::spawn(task);
            Ok::<_, &str>(device)
        })?;
        Ok(Self {
            device,
            runtime,
            zone,
        })
    }

    pub fn zone(&self) -> Zone {
        self.zone.lock().unwrap().clone()
    }

    pub fn control(&self, command: Transport) -> Result<(), String> {
        match command {
            Transport::Play => self.device.play(),
            Transport::Pause => self.device.pause(),
            Transport::Previous => self.device.prev(),
            Transport::Next => self.device.next(),
            Transport::VolumeUp | Transport::VolumeDown => {
                return Err("This action is unavailable for the zone.".into());
            }
        }
        .map_err(|_| FAILED.into())
    }

    pub fn shutdown(self) {
        let _ = self.device.shutdown();
        self.runtime.shutdown_timeout(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stereo_from_the_first_frame() {
        let channels = 2u16.try_into().unwrap();
        let rate = 44_100u32.try_into().unwrap();
        let (mixer, samples) = rodio::mixer::mixer(channels, rate);
        let frames = [0.25, -0.5].repeat(512);
        let first = rodio::buffer::SamplesBuffer::new(channels, rate, frames.clone());
        let _player = Output::connect(&mixer, first);
        assert!(samples.take(frames.len()).eq(frames));
    }

    #[test]
    fn loopback_only_accepts_our_callback() {
        assert_eq!(
            callback("GET /spotify?state=s&code=c HTTP/1.1").unwrap(),
            format!("{REDIRECT}?state=s&code=c")
        );
        for bad in [
            "GET / HTTP/1.1",
            "GET /spotify?x#x HTTP/1.1",
            "POST /spotify?x HTTP/1.1",
            "GET //example.com/spotify?x HTTP/1.1",
        ] {
            assert!(callback(bad).is_none());
        }
        assert!(
            Output::default()
                .write(
                    AudioPacket::Samples(vec![0.; 128]),
                    &mut Converter::new(None)
                )
                .is_err()
        );
    }
}
