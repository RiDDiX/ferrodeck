//! Plays for ListenBrainz and Last.fm. What does not arrive waits on this device.
use crate::{
    PlayerWindow, ScrobblePanel,
    playback::{Command, entry},
    plex,
    state::Store,
};
use ferrodeck_providers::{LastFmLogin, MadeFor, Refused, Scrobbler, Tune, begin_last_fm};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};
use std::{
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender},
    },
    thread,
};

#[derive(Default)]
struct State {
    services: Vec<Arc<Scrobbler>>,
    login: Option<Arc<LastFmLogin>>,
    made: Vec<MadeFor>,
}

type Shared = Arc<Mutex<State>>;
/// A service and what it has not heard of yet.
type Waiting = Vec<(String, Tune)>;

fn credential(service: &str) -> keyring_core::Result<keyring_core::Entry> {
    plex::entry(&format!("scrobble-{service}"))
}

/// Send in order. The first failure of a service keeps the rest for later.
fn deliver(
    waiting: &mut Waiting,
    services: &[&str],
    send: impl Fn(&str, &Tune) -> Result<(), Refused>,
) {
    for service in services {
        let mut down = false;
        waiting.retain(|(to, tune)| {
            if to != service || down {
                return true;
            }
            down = send(service, tune) == Err(Refused::Later);
            down
        });
    }
}

fn work(plays: mpsc::Receiver<(Tune, bool)>, state: Shared, store: Arc<Store>) {
    const MOST: usize = 2000;
    let mut waiting = store.unsent();
    for (tune, heard) in plays {
        let services = state.lock().unwrap().services.clone();
        if !heard {
            for service in &services {
                let _ = service.send(&tune, false);
            }
            continue;
        }
        waiting.extend((services.iter()).map(|s| (s.service().to_owned(), tune.clone())));
        let extra = waiting.len().saturating_sub(MOST);
        waiting.drain(..extra);
        let _ = store.save_unsent(&waiting);
        let names: Vec<_> = services.iter().map(|s| s.service()).collect();
        deliver(&mut waiting, &names, |name, tune| {
            (services.iter().find(|s| s.service() == name)).map_or(Ok(()), |s| s.send(tune, true))
        });
        let _ = store.save_unsent(&waiting);
    }
}

struct Bound {
    ui: Weak<PlayerWindow>,
    tx: Arc<Sender<Command>>,
    store: Arc<Store>,
    state: Shared,
    plays: Sender<(Tune, bool)>,
}

impl Bound {
    /// Show who is signed in, and tell the player whether anyone listens.
    fn refresh(self: &Arc<Self>) {
        let services = self.state.lock().unwrap().services.clone();
        let plays = (!services.is_empty()).then(|| self.plays.clone());
        let _ = self.tx.send(Command::Scrobble(plays));
        let user = |name: &str| -> SharedString {
            let service = services.iter().find(|s| s.service() == name);
            service.map_or_else(Default::default, |s| (&*s.user).into())
        };
        let (brainz, last_fm) = (user("ListenBrainz"), user("Last.fm"));
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            let panel = ui.global::<ScrobblePanel>();
            panel.set_brainz(brainz);
            panel.set_last_fm(last_fm);
        });
        let bound = self.clone();
        thread::spawn(move || {
            let mut made = Vec::new();
            for service in &services {
                made.extend(service.made_for().unwrap_or_default());
            }
            let names: Vec<SharedString> = made.iter().map(|m| (&*m.name).into()).collect();
            bound.state.lock().unwrap().made = made;
            let _ = bound.ui.upgrade_in_event_loop(move |ui| {
                ui.global::<ScrobblePanel>()
                    .set_made(ModelRc::new(VecModel::from(names)));
            });
        });
    }

    fn add(self: &Arc<Self>, service: Scrobbler) {
        let mut state = self.state.lock().unwrap();
        state.services.retain(|s| s.service() != service.service());
        state.services.push(Arc::new(service));
        drop(state);
        self.refresh();
    }

    /// Run a sign-in step away from the window.
    fn step(
        self: &Arc<Self>,
        work: impl FnOnce(&Arc<Self>) -> Result<&'static str, String> + Send + 'static,
    ) {
        let bound = self.clone();
        if let Some(ui) = self.ui.upgrade() {
            let panel = ui.global::<ScrobblePanel>();
            if panel.get_busy() {
                return;
            }
            panel.set_busy(true);
            panel.set_status("Signing in…".into());
        }
        thread::spawn(move || {
            let status = work(&bound).map_or_else(SharedString::from, SharedString::from);
            let waiting = bound.state.lock().unwrap().login.is_some();
            let _ = bound.ui.upgrade_in_event_loop(move |ui| {
                let panel = ui.global::<ScrobblePanel>();
                panel.set_busy(false);
                panel.set_waiting(waiting);
                panel.set_status(status);
            });
        });
    }

    fn keep(self: &Arc<Self>, service: Scrobbler) -> &'static str {
        let name = service.service();
        let saved = self.store.writable()
            && !crate::portable()
            && credential(name)
                .and_then(|e| e.set_secret(&service.save()))
                .is_ok();
        if saved {
            self.store.edit(|s| {
                s.scrobblers.retain(|other| other != name);
                s.scrobblers.push(name.into());
            });
        }
        self.add(service);
        if saved {
            ""
        } else {
            "Could not save your sign-in. Connected for this session only."
        }
    }

    /// Look for every song of a list in the connected libraries.
    fn play(self: &Arc<Self>, index: i32) {
        let state = self.state.lock().unwrap();
        let list = state.made.get(index as usize).cloned();
        let service = (state.services.iter())
            .find(|s| s.service() == "ListenBrainz")
            .cloned();
        drop(state);
        let (Some(list), Some(service)) = (list, service) else {
            return;
        };
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<ScrobblePanel>().set_playing(index);
        }
        let bound = self.clone();
        crate::mixes::libraries(&self.tx, move |mut sources| {
            sources.retain(|(library, _)| library.is_music);
            thread::spawn(move || {
                let tunes = service.tunes(&list);
                let error = match tunes {
                    Ok(tunes) => {
                        let found = |tune: &Tune| {
                            sources.iter().find_map(|(library, session)| {
                                let track = session.find_tune(&library.id, tune).ok()??;
                                Some(entry(&library.provider, &track))
                            })
                        };
                        let tracks: Vec<_> = tunes.iter().filter_map(found).collect();
                        if tracks.is_empty() {
                            Some("Your libraries have no track of this list.".into())
                        } else {
                            let _ = bound.tx.send(Command::PlayAll(list.name, tracks));
                            None
                        }
                    }
                    Err(error) => Some(error),
                };
                let _ = bound.ui.upgrade_in_event_loop(move |ui| {
                    ui.global::<ScrobblePanel>().set_playing(-1);
                    if let Some(error) = error {
                        ui.set_message(error.into());
                    }
                });
            });
        });
    }
}

pub fn bind(ui: &PlayerWindow, tx: Arc<Sender<Command>>, store: Arc<Store>) {
    let state = Shared::default();
    let (plays, received) = mpsc::channel();
    let bound = Arc::new(Bound {
        ui: ui.as_weak(),
        tx,
        store: store.clone(),
        state: state.clone(),
        plays,
    });
    thread::spawn(move || work(received, state, store));
    let saved = bound.store.settings().scrobblers;
    if !saved.is_empty() && !crate::portable() {
        let bound = bound.clone();
        thread::spawn(move || {
            for name in saved {
                let secret = credential(&name).and_then(|e| e.get_secret());
                if let Ok(service) = secret
                    .map(zeroize::Zeroizing::new)
                    .map_err(drop)
                    .and_then(|data| Scrobbler::restore(&data).map_err(drop))
                {
                    bound.add(service);
                }
            }
        });
    }
    let panel = ui.global::<ScrobblePanel>();
    panel.on_connect_brainz({
        let bound = bound.clone();
        move |address, token| {
            bound.step(move |b| Ok(b.keep(Scrobbler::listenbrainz(&address, &token)?)));
        }
    });
    panel.on_begin_last_fm({
        let bound = bound.clone();
        move |key, secret| {
            bound.step(move |b| {
                let login = begin_last_fm(&key, &secret)?;
                webbrowser::open(&login.url).map_err(|_| "Could not open the browser.")?;
                b.state.lock().unwrap().login = Some(Arc::new(login));
                Ok("")
            });
        }
    });
    panel.on_finish_last_fm({
        let bound = bound.clone();
        move || {
            bound.step(|b| {
                let login = b.state.lock().unwrap().login.clone();
                let service = login.ok_or("Sign in again.")?.finish()?;
                b.state.lock().unwrap().login = None;
                Ok(b.keep(service))
            });
        }
    });
    panel.set_discord(bound.store.settings().discord.into());
    panel.on_set_discord({
        let bound = bound.clone();
        move |id| {
            let id = id.trim().to_owned();
            let Some(ui) = bound.ui.upgrade() else { return };
            let panel = ui.global::<ScrobblePanel>();
            if !id.is_empty() && !crate::discord::valid(&id) {
                panel.set_status("This is no application ID.".into());
                return;
            }
            panel.set_status(Default::default());
            panel.set_discord((&*id).into());
            bound.store.edit(|s| s.discord.clone_from(&id));
            let _ = bound.tx.send(Command::Discord(id));
        }
    });
    panel.on_disconnect({
        let bound = bound.clone();
        move |name| {
            let bound = bound.clone();
            thread::spawn(move || {
                let _ = credential(&name).and_then(|e| e.delete_credential());
                bound
                    .store
                    .edit(|s| s.scrobblers.retain(|other| other != name.as_str()));
                (bound.state.lock().unwrap().services).retain(|s| s.service() != name.as_str());
                bound.refresh();
            });
        }
    });
    panel.on_play(move |index| bound.play(index));
}

#[test]
fn a_service_that_is_down_keeps_its_plays_in_order() {
    let tune = |title: &str| Tune {
        title: title.into(),
        ..Tune::default()
    };
    let all = |service: &str| ["a", "b", "c"].map(|t| (service.to_owned(), tune(t)));
    let mut waiting: Waiting = [all("one"), all("two")].concat();
    deliver(&mut waiting, &["one", "two"], |service, tune| {
        match (service, &*tune.title) {
            ("one", "b") => Err(Refused::Later),
            ("two", "b") => Err(Refused::Never),
            ("one", "c") => panic!("sent before b"),
            _ => Ok(()),
        }
    });
    assert_eq!(waiting, all("one")[1..]);
    // A service that is not signed in now keeps its plays too.
    deliver(&mut waiting, &["two"], |_, _| Ok(()));
    assert_eq!(waiting.len(), 2);
}
