//! Independent zone controller. Playback and EQ stay local.
use crate::{PlayerWindow, RemoteAction, RemotePanel, ZoneView};
use ferrodeck_providers::{Remote, Roon, Transport, Zone};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

type Request = (String, RemoteAction);

struct Controller {
    tx: mpsc::Sender<Request>,
    active: Arc<AtomicBool>,
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Relaxed);
    }
}

enum Target {
    Http(Remote),
    Roon(Roon),
    #[cfg(feature = "spotify")]
    Spotify(ferrodeck_provider_spotify::Receiver),
}

impl Target {
    fn connect(name: &str, address: &str, key: &str, _active: &AtomicBool) -> Result<Self, String> {
        #[cfg(feature = "spotify")]
        if name == "Spotify" {
            return ferrodeck_provider_spotify::Receiver::login(address, || {
                !_active.load(Ordering::Relaxed)
            })
            .map(Self::Spotify);
        }
        if name == "Roon Server" {
            Roon::connect(address).map(Self::Roon)
        } else {
            Remote::connect(name, address, key).map(Self::Http)
        }
    }

    fn perform(&self, (id, action): Request) -> Result<Vec<Zone>, String> {
        let command = match action {
            RemoteAction::Refresh => None,
            RemoteAction::Previous => Some(Transport::Previous),
            RemoteAction::Next => Some(Transport::Next),
            RemoteAction::Play => Some(Transport::Play),
            RemoteAction::Pause => Some(Transport::Pause),
            RemoteAction::VolumeDown => Some(Transport::VolumeDown),
            RemoteAction::VolumeUp => Some(Transport::VolumeUp),
        };
        match self {
            #[cfg(feature = "spotify")]
            Self::Spotify(target) => {
                if let Some(cmd) = command {
                    target.control(cmd)?;
                }
                Ok(vec![target.zone()])
            }
            Self::Http(target) => {
                if let Some(cmd) = command {
                    target.control(&id, cmd)?;
                }
                target.zones()
            }
            Self::Roon(target) => {
                if let Some(cmd) = command {
                    target.control(&id, cmd)?;
                }
                target.zones()
            }
        }
    }
}

pub fn bind(ui: &PlayerWindow) {
    let panel = ui.global::<RemotePanel>();
    panel.on_uses_http(|address| address.trim().to_ascii_lowercase().starts_with("http://"));
    let controller = Rc::new(RefCell::new(None::<Controller>));
    let weak = ui.as_weak();
    panel.on_disconnect({
        let weak = weak.clone();
        let controller = controller.clone();
        move || {
            controller.take();
            if let Some(ui) = weak.upgrade() {
                let panel = ui.global::<RemotePanel>();
                panel.set_name("".into());
                panel.set_zones(Default::default());
                panel.set_status("".into());
                panel.set_busy(false);
            }
        }
    });
    panel.on_send({
        let weak = weak.clone();
        let controller = controller.clone();
        move |id, action| {
            if let Some(ui) = weak.upgrade()
                && let Some(connection) = controller.borrow().as_ref()
            {
                let panel = ui.global::<RemotePanel>();
                if !panel.get_busy() && connection.tx.send((id.to_string(), action)).is_ok() {
                    panel.set_busy(true);
                    panel.set_status("Updating zone…".into());
                }
            }
        }
    });
    panel.on_connect(move |name, address, key| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let panel = ui.global::<RemotePanel>();
        if panel.get_busy() || !panel.get_name().is_empty() {
            return;
        }
        panel.set_name(name.clone());
        panel.set_status("Connecting…".into());
        panel.set_busy(true);
        let (tx, rx) = mpsc::channel::<Request>();
        let active = Arc::new(AtomicBool::new(true));
        *controller.borrow_mut() = Some(Controller {
            tx,
            active: active.clone(),
        });
        let weak = weak.clone();
        thread::spawn(move || {
            let target = Target::connect(&name, &address, &key, &active);
            drop(key);
            let first = std::iter::once((String::new(), RemoteAction::Refresh));
            for (index, request) in first.chain(rx).enumerate() {
                if !active.load(Ordering::Relaxed) {
                    break;
                }
                let result = target
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|t| t.perform(request));
                let failed =
                    target.is_err() || (index == 0 && name == "Music Assistant" && result.is_err());
                let live = active.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    if !live.load(Ordering::Relaxed) {
                        return;
                    }
                    let panel = ui.global::<RemotePanel>();
                    panel.set_busy(false);
                    match result {
                        Err(e) => {
                            if failed {
                                panel.set_name("".into());
                            }
                            panel.set_status(e.into());
                        }
                        Ok(zones) => {
                            panel.set_status(
                                if zones.is_empty() {
                                    "No zones available."
                                } else {
                                    "Snapshot · Playback controls below affect this device."
                                }
                                .into(),
                            );
                            let views = zones
                                .into_iter()
                                .map(|z| ZoneView {
                                    id: z.id.into(),
                                    name: z.name.into(),
                                    playing: z.playing,
                                    volume: z.volume.map_or(-1, |v| v as i32),
                                    track: [z.title, z.artist]
                                        .into_iter()
                                        .filter(|s| !s.is_empty())
                                        .collect::<Vec<_>>()
                                        .join("  ·  ")
                                        .into(),
                                })
                                .collect::<Vec<_>>();
                            panel.set_zones(ModelRc::new(VecModel::from(views)));
                        }
                    }
                });
                if failed {
                    break;
                }
            }
            #[cfg(feature = "spotify")]
            if let Ok(Target::Spotify(receiver)) = target {
                receiver.shutdown();
            }
        });
    });
}
