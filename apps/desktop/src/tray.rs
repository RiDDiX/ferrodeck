//! An icon in the system tray that keeps the music going without a window.
use crate::{
    PlaybackOptions, PlayerWindow, Tray, i18n::tr, media, playback::Command, state::Store,
};
use slint::ComponentHandle;
use std::{
    cell::RefCell,
    sync::{Arc, mpsc::Sender},
};

thread_local! {
    static ICON: RefCell<Option<Tray>> = const { RefCell::new(None) };
    static QUITTING: RefCell<bool> = const { RefCell::new(false) };
}

fn has_host() -> bool {
    #[cfg(target_os = "linux")]
    return crate::system::has_tray();
    #[cfg(not(target_os = "linux"))]
    true
}

/// Tell the player whether anyone sees the window.
pub fn show(ui: &PlayerWindow, visible: bool) {
    if ui.get_visible_window() != visible {
        ui.set_visible_window(visible);
        ui.global::<PlaybackOptions>().invoke_seen(visible);
    }
}

/// Whether the player goes on after the window closes.
pub fn stays(ui: &PlayerWindow) -> bool {
    let quitting = QUITTING.with_borrow(|q| *q);
    let stays = !quitting && ICON.with_borrow(Option::is_some) && has_host();
    if stays {
        show(ui, false);
    } else {
        // A visible icon would keep the program running.
        ICON.take();
    }
    stays
}

fn create(ui: &PlayerWindow, tx: &Arc<Sender<Command>>) -> Option<Tray> {
    let tray = Tray::new().ok()?;
    let art = media::decode_art(include_bytes!("../tray.png"), 64)?;
    tray.set_art(media::artwork(art));
    tray.set_show_label(tr(ui, "Show FerroDeck").into());
    tray.set_play_label(format!("{} / {}", tr(ui, "Play"), tr(ui, "Pause")).into());
    tray.set_next_label(tr(ui, "Next track").into());
    tray.set_previous_label(tr(ui, "Previous track").into());
    tray.set_quit_label(tr(ui, "Quit").into());
    let weak = ui.as_weak();
    tray.on_show_window(move || {
        if let Some(ui) = weak.upgrade() {
            crate::raise(&ui);
        }
    });
    let sender = tx.clone();
    tray.on_toggle(move || {
        let _ = sender.send(Command::Toggle);
    });
    let sender = tx.clone();
    tray.on_skip(move |delta| {
        let _ = sender.send(Command::Skip(delta));
    });
    let weak = ui.as_weak();
    tray.on_quit(move || {
        let Some(ui) = weak.upgrade() else { return };
        QUITTING.set(true);
        // The icon cannot be dropped inside its own menu.
        slint::Timer::single_shot(Default::default(), move || {
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::CloseRequested);
            let _ = slint::quit_event_loop();
        });
    });
    tray.show().ok()?;
    Some(tray)
}

pub fn bind(ui: &PlayerWindow, tx: Arc<Sender<Command>>, store: Arc<Store>) {
    let panel = ui.global::<PlaybackOptions>();
    let on = store.settings().tray;
    panel.set_tray(on);
    let sender = tx.clone();
    panel.on_seen(move |visible| {
        let _ = sender.send(Command::Visible(visible));
    });
    let set = {
        let weak = ui.as_weak();
        move |on: bool| {
            let icon = (weak.upgrade().filter(|_| on)).and_then(|ui| create(&ui, &tx));
            ICON.set(icon);
        }
    };
    set(on);
    panel.on_set_tray(move |on| {
        store.edit(|s| s.tray = on);
        set(on);
    });
}
