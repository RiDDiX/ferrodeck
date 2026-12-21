use crate::{Command, PlayerWindow, PlexLogin, SERVICES};
use ferrodeck_providers::{browser::Source, restore_plex};
use keyring_core::{Entry, Error, api::CredentialStoreApi};
use slint::{ComponentHandle, Model};
use std::sync::{Arc, mpsc::Sender};
use std::thread;
use zeroize::Zeroizing;

fn entry() -> keyring_core::Result<Entry> {
    #[cfg(target_os = "macos")]
    use apple_native_keyring_store::keychain::Store;
    #[cfg(windows)]
    use windows_native_keyring_store::Store;
    #[cfg(all(unix, not(target_os = "macos")))]
    use zbus_secret_service_keyring_store::Store;

    // The device key must not roam with a Windows domain account.
    let options =
        cfg!(windows).then(|| std::collections::HashMap::from([("persistence", "Local")]));
    Store::new()?.build("app.ferrodeck.desktop", "Plex", options.as_ref())
}

enum Restore {
    Unavailable,
    Empty,
    Saved(Result<Vec<Source>, String>),
}

fn restore(credential: keyring_core::Result<Vec<u8>>) -> Restore {
    match credential {
        Err(Error::NoEntry) => Restore::Empty,
        Err(_) => Restore::Unavailable,
        Ok(data) => Restore::Saved(
            restore_plex(&Zeroizing::new(data))
                .and_then(|sessions| Source::connect_servers("Plex", sessions)),
        ),
    }
}

pub fn bind(ui: &PlayerWindow, tx: Arc<Sender<Command>>) {
    if cfg!(windows) && std::env::current_exe().is_ok_and(|p| crate::portable_data(&p).is_some()) {
        return;
    }
    let Some(index) = SERVICES.iter().position(|s| s.name == "Plex") else {
        return;
    };
    let login = ui.global::<PlexLogin>();
    let weak = ui.as_weak();
    login.on_forget({
        let weak = weak.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let login = ui.global::<PlexLogin>();
            if !login.get_busy() && login.get_saved() {
                store(&ui, None);
            } else if !login.get_busy() {
                login.set_status("".into());
            }
        }
    });
    login.on_restore(move || {
        let Some(ui) = weak.upgrade() else { return };
        let login = ui.global::<PlexLogin>();
        if login.get_busy() || ui.get_connected().row_data(index) == Some(true) {
            return;
        }
        login.set_busy(true);
        login.set_status("Connecting…".into());
        let (weak, tx) = (weak.clone(), tx.clone());
        thread::spawn(move || {
            let result = restore(entry().and_then(|e| e.get_secret()));
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let login = ui.global::<PlexLogin>();
                login.set_busy(false);
                login.set_enabled(!matches!(result, Restore::Unavailable));
                login.set_saved(matches!(result, Restore::Saved(_)));
                match result {
                    Restore::Empty => login.set_status("".into()),
                    Restore::Unavailable => {
                        login.set_status("Could not read the saved Plex sign-in.".into())
                    }
                    Restore::Saved(Ok(sources)) => {
                        login.set_status("".into());
                        ui.get_connected().set_row_data(index, true);
                        let _ = tx.send(Command::Connected(sources, false));
                    }
                    Restore::Saved(Err(error)) => login.set_status(error.into()),
                }
            });
        });
    });
}

#[test]
fn missing_locked_and_invalid_saved_devices_remain_distinct() {
    assert!(matches!(restore(Err(Error::NoEntry)), Restore::Empty));
    assert!(matches!(
        restore(Err(Error::NoDefaultStore)),
        Restore::Unavailable
    ));
    assert!(matches!(restore(Ok(vec![0; 16])), Restore::Saved(Err(_))));
}

pub fn remember(ui: &PlayerWindow, credential: &[u8]) {
    let login = ui.global::<PlexLogin>();
    if login.get_enabled() && login.get_remember() {
        store(ui, Some(Zeroizing::new(credential.to_vec())));
    }
}

fn store(ui: &PlayerWindow, credential: Option<Zeroizing<Vec<u8>>>) {
    let login = ui.global::<PlexLogin>();
    login.set_busy(true);
    login.set_status("".into());
    let weak = ui.as_weak();
    thread::spawn(move || {
        let saving = credential.is_some();
        let result = entry().and_then(|e| match credential {
            Some(data) => e.set_secret(&data),
            None => match e.delete_credential() {
                Err(Error::NoEntry) => Ok(()),
                result => result,
            },
        });
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let login = ui.global::<PlexLogin>();
            login.set_busy(false);
            if result.is_ok() {
                login.set_saved(saving);
            } else {
                let message = if saving {
                    "Could not save your Plex sign-in. Connected for this session only."
                } else {
                    "Could not remove the saved Plex sign-in."
                };
                login.set_status(message.into());
                ui.set_message(message.into());
            }
        });
    });
}
