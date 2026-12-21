//! Saved server sign-ins, one credential store entry per account. Plex has its own in plex.rs.
use crate::{
    AccountLogin, Command, PlayerWindow, SERVICES, plex,
    state::{Account, Store},
};
use ferrodeck_providers::{Credential, Session, browser::Source, restore};
use keyring_core::Error;
use slint::{ComponentHandle, Model};
use std::{
    sync::{Arc, Mutex, mpsc::Sender},
    thread,
};
use zeroize::Zeroizing;

// A late token renewal must not bring back a sign-in the user just removed.
static CHANGES: Mutex<()> = Mutex::new(());

type Offline = Arc<Mutex<Vec<Account>>>;

fn write(store: &Store, account: &Account, data: &[u8]) -> Result<(), ()> {
    let _changes = CHANGES.lock().unwrap();
    plex::entry(&account.scope)
        .and_then(|e| e.set_secret(data))
        .map_err(drop)?;
    store.edit(|s| {
        if !s.accounts.contains(account) {
            s.accounts.push(account.clone());
        }
    });
    store.flush().map_err(drop)
}

/// Blocks on the credential store. The entry stays listed if it cannot be removed.
pub fn forget(store: &Store, scope: &str) -> Result<(), ()> {
    let _changes = CHANGES.lock().unwrap();
    if !store.settings().accounts.iter().any(|a| a.scope == scope) {
        return Ok(());
    }
    match plex::entry(scope).and_then(|e| e.delete_credential()) {
        Ok(()) | Err(Error::NoEntry) => {}
        Err(_) => return Err(()),
    }
    store.edit(|s| s.accounts.retain(|a| a.scope != scope));
    store.flush().map_err(drop)
}

fn follow_renewals(store: &Arc<Store>, account: &Account, session: &Session) {
    let (store, account) = (Arc::downgrade(store), account.clone());
    session.on_renewed(move |data: Credential| {
        let (store, account) = (store.clone(), account.clone());
        thread::spawn(move || {
            let Some(store) = store.upgrade() else { return };
            let _changes = CHANGES.lock().unwrap();
            if store.settings().accounts.contains(&account) {
                let _ = plex::entry(&account.scope).and_then(|e| e.set_secret(&data));
            }
        });
    });
}

fn show_offline(ui: &PlayerWindow, offline: &Offline) {
    let offline = offline.lock().unwrap();
    let services = ui.get_services();
    for (i, mut row) in services.iter().enumerate() {
        let missing = offline.iter().any(|a| a.service == row.name.as_str());
        if row.offline != missing {
            row.offline = missing;
            services.set_row_data(i, row);
        }
    }
}

fn take(offline: &Offline, service: Option<&str>) -> Vec<Account> {
    offline
        .lock()
        .unwrap()
        .extract_if(.., |a| service.is_none_or(|s| a.service == s))
        .collect()
}

/// Ok(None) means the entry no longer exists.
fn reconnect(store: &Arc<Store>, account: &Account) -> Result<Option<Source>, String> {
    let service = SERVICES.iter().find(|s| s.name == account.service);
    let data = match plex::entry(&account.scope).and_then(|e| e.get_secret()) {
        Ok(data) => Zeroizing::new(data),
        Err(Error::NoEntry) => {
            let _ = forget(store, &account.scope);
            return Ok(None);
        }
        Err(_) => return Err("Could not read the saved sign-in.".into()),
    };
    let session = restore(&data)?;
    follow_renewals(store, account, &session);
    Source::reconnect(
        service.ok_or("This source is not available yet.")?.name,
        session,
    )
    .map(Some)
}

pub fn bind(ui: &PlayerWindow, store: Arc<Store>, tx: Arc<Sender<Command>>) {
    if !store.writable() || crate::portable() {
        return;
    }
    let offline: Offline = Arc::new(Mutex::new(store.settings().accounts));
    let login = ui.global::<AccountLogin>();
    login.set_enabled(true);
    let weak = ui.as_weak();
    login.on_restore({
        let (weak, store, offline) = (weak.clone(), store.clone(), offline.clone());
        move |index| {
            let service = SERVICES.get(index as usize).map(|s| s.name);
            for account in take(&offline, service) {
                let (weak, store) = (weak.clone(), store.clone());
                let (tx, offline) = (tx.clone(), offline.clone());
                thread::spawn(move || {
                    let result = reconnect(&store, &account);
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        match result {
                            Ok(None) => {}
                            Ok(Some(source)) => {
                                if let Some(i) = SERVICES.iter().position(|s| s.name == source.name)
                                {
                                    ui.get_connected().set_row_data(i, true);
                                }
                                let _ = tx.send(Command::Connected(vec![source], false));
                            }
                            Err(error) => {
                                offline.lock().unwrap().push(account);
                                if service.is_some() {
                                    ui.set_login_message(error.into());
                                }
                            }
                        }
                        show_offline(&ui, &offline);
                    });
                });
            }
            if let Some(ui) = weak.upgrade() {
                show_offline(&ui, &offline);
            }
        }
    });
    login.on_forget({
        let (weak, store, offline) = (weak.clone(), store.clone(), offline.clone());
        move |index| {
            let Some(service) = SERVICES.get(index as usize) else {
                return;
            };
            for account in take(&offline, Some(service.name)) {
                let (weak, store, offline) = (weak.clone(), store.clone(), offline.clone());
                thread::spawn(move || {
                    if forget(&store, &account.scope).is_err() {
                        offline.lock().unwrap().push(account);
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            ui.set_login_message("Could not remove the saved sign-in.".into());
                            show_offline(&ui, &offline);
                        });
                    }
                });
            }
            if let Some(ui) = weak.upgrade() {
                show_offline(&ui, &offline);
            }
        }
    });
    login.on_signed_in(move |scope| {
        offline
            .lock()
            .unwrap()
            .retain(|a| a.scope != scope.as_str());
        if let Some(ui) = weak.upgrade() {
            show_offline(&ui, &offline);
        }
    });
}

/// Called after a manual sign-in.
pub fn remember(ui: &PlayerWindow, store: &Arc<Store>, sources: &[Source]) {
    let login = ui.global::<AccountLogin>();
    if !login.get_enabled() {
        return;
    }
    for source in sources {
        let Some(data) = source.session.credential() else {
            continue;
        };
        let account = Account {
            service: source.name.into(),
            scope: source.scope.clone(),
        };
        login.invoke_signed_in(account.scope.as_str().into());
        follow_renewals(store, &account, &source.session);
        let (weak, store, keep) = (ui.as_weak(), store.clone(), login.get_remember());
        thread::spawn(move || {
            let (result, message) = if keep {
                (
                    write(&store, &account, &data),
                    "Could not save your sign-in. Connected for this session only.",
                )
            } else {
                (
                    forget(&store, &account.scope),
                    "Could not remove the saved sign-in.",
                )
            };
            if result.is_err() {
                let _ = weak.upgrade_in_event_loop(|ui| ui.set_message(message.into()));
            }
        });
    }
}
