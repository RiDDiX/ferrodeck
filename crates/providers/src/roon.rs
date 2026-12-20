//! Direct LAN connection to an explicitly selected Roon installation.
use super::{Transport, Zone};
use roon_api::{ControlAction, Core, PlayState, RoonClientBuilder, RoonEvent};
use std::{cell::RefCell, net::SocketAddrV4, time::Duration};
use tokio::{runtime::Runtime, sync::broadcast::Receiver, time::timeout};

pub struct Roon {
    core: RefCell<Core>,
    events: RefCell<Receiver<RoonEvent>>,
    runtime: Runtime,
}

fn endpoint(server: &str) -> Result<SocketAddrV4, String> {
    server
        .trim()
        .parse::<SocketAddrV4>()
        .ok()
        .filter(|s| s.port() != 0 && (s.ip().is_private() || s.ip().is_loopback()))
        .ok_or_else(|| "Enter a private IPv4 address and port.".into())
}

impl Roon {
    pub fn connect(server: &str) -> Result<Self, String> {
        let address = endpoint(server)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|_| "Could not start the Roon connection.")?;
        let client = RoonClientBuilder::new(
            "app.ferrodeck.desktop",
            "FerroDeck",
            env!("CARGO_PKG_VERSION"),
            "FerroDeck",
            "",
        )
        .require_transport()
        .build()
        .map_err(|_| "Roon registration failed.")?;
        let core = runtime
            .block_on(async {
                timeout(
                    Duration::from_secs(60),
                    client.connect(&address.ip().to_string(), address.port()),
                )
                .await
            })
            .map_err(|_| "Roon authorization expired.")?
            .map_err(|_| "Roon is unreachable or the extension is not authorized.")?;
        Ok(Self {
            core: RefCell::new(core),
            events: RefCell::new(client.events()),
            runtime,
        })
    }

    fn current_core(&self) -> Core {
        // The SDK provides a fresh handle after a disconnect.
        let mut core = self.core.borrow_mut();
        while let Ok(event) = self.events.borrow_mut().try_recv() {
            if let RoonEvent::CorePaired(next) = event
                && next.core_id() == core.core_id()
            {
                *core = next;
            }
        }
        core.clone()
    }

    fn snapshot(&self) -> Result<Vec<roon_api::Zone>, String> {
        let transport = self.current_core().transport();
        self.runtime
            .block_on(async { timeout(Duration::from_secs(6), transport.get_zones()).await })
            .map_err(|_| "Roon is not responding.")?
            .map_err(|_| "Could not load zones. Reconnect.".into())
    }

    pub fn zones(&self) -> Result<Vec<Zone>, String> {
        Ok(self
            .snapshot()?
            .into_iter()
            .map(|z| {
                let (title, artist) = match z.now_playing {
                    Some(track) => match track.two_line {
                        Some(lines) => (lines.line1, lines.line2.unwrap_or_default()),
                        None => (track.one_line.line1, String::new()),
                    },
                    None => Default::default(),
                };
                Zone {
                    id: z.zone_id,
                    name: z.display_name,
                    title,
                    artist,
                    playing: z.state == PlayState::Playing,
                    volume: None,
                }
            })
            .collect())
    }

    fn zone(&self, id: &str) -> Result<roon_api::Zone, String> {
        self.snapshot()?
            .into_iter()
            .find(|z| z.zone_id == id)
            .ok_or_else(|| "Zone no longer available.".into())
    }

    pub fn control(&self, id: &str, command: Transport) -> Result<(), String> {
        let z = self.zone(id)?;
        let action = match command {
            Transport::Play if z.is_play_allowed => ControlAction::Play,
            Transport::Pause if z.is_pause_allowed => ControlAction::Pause,
            Transport::Previous if z.is_previous_allowed => ControlAction::Previous,
            Transport::Next if z.is_next_allowed => ControlAction::Next,
            _ => return Err("This action is unavailable for the zone.".into()),
        };
        let transport = self.current_core().transport();
        self.runtime
            .block_on(async {
                timeout(Duration::from_secs(6), transport.control(id, action)).await
            })
            .map_err(|_| "Roon is not responding. Refresh the status.")?
            .map_err(|_| "Control unavailable. Refresh the zone.")?;

        // roon-api 0.5.3 discards the control result even when a command fails.
        if confirmed(command, &z, &self.zone(id)?) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(300));
        if confirmed(command, &z, &self.zone(id)?) {
            return Ok(());
        }
        Err("No change confirmed. Refresh the zone.".into())
    }
}

fn confirmed(command: Transport, before: &roon_api::Zone, after: &roon_api::Zone) -> bool {
    match command {
        Transport::VolumeUp | Transport::VolumeDown => false,
        Transport::Play => after.state == PlayState::Playing,
        Transport::Pause => matches!(after.state, PlayState::Paused | PlayState::Stopped),
        Transport::Previous | Transport::Next => {
            fn track(z: &roon_api::Zone) -> Option<(&str, Option<&str>)> {
                let t = z.now_playing.as_ref()?;
                Some(match &t.two_line {
                    Some(lines) => (&lines.line1, lines.line2.as_deref()),
                    None => (&t.one_line.line1, None),
                })
            }
            let position = |z: &roon_api::Zone| {
                z.seek_position
                    .or_else(|| z.now_playing.as_ref()?.seek_position)
            };
            track(before) != track(after)
                || before.queue_items_remaining != after.queue_items_remaining
                || matches!((position(before), position(after)), (Some(old), Some(new)) if new < old)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_zone_does_not_confirm_rejected_commands() {
        let zone: roon_api::Zone = serde_json::from_value(serde_json::json!({
            "zone_id": "a", "display_name": "Office", "state": "paused",
            "now_playing": { "one_line": { "line1": "Title" }, "seek_position": 30 }
        }))
        .unwrap();
        assert!(!confirmed(Transport::Play, &zone, &zone));
        assert!(!confirmed(Transport::Next, &zone, &zone));
        let mut after = zone.clone();
        after.state = PlayState::Playing;
        assert!(confirmed(Transport::Play, &zone, &after));
        assert!(confirmed(Transport::Pause, &after, &zone));
        after.seek_position = Some(0.0);
        assert!(confirmed(Transport::Previous, &zone, &after));
    }

    #[test]
    fn direct_connections_stay_in_lan() {
        assert_eq!(endpoint("192.168.3.2:9330").unwrap().port(), 9330);
        for bad in [
            "10.0.0.1:0",
            "example.org:9330",
            "8.8.8.8:9330",
            "ws://192.168.1.1:9330",
            "169.254.0.1:9330",
        ] {
            assert!(endpoint(bad).is_err());
        }
    }
}
