use ferrodeck_providers::{self as providers, SERVICES};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use slint::{ComponentHandle, LogicalSize, ModelExt, ModelRc, Timer};
use std::{
    cell::RefCell,
    fmt::Write,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::Sender,
    },
    thread,
    time::Duration,
};

mod accounts;
mod collections;
mod folder;
mod i18n;
mod library;
mod plex;
use i18n::tr;
mod media;
mod playback;
mod remote;
mod state;
mod tags;
mod themes;
use playback::Command;

slint::include_modules!();

const PRESETS: [(&str, f32, [f32; 10]); 3] = [
    ("Flat", 0., [0.; 10]),
    (
        "Contour",
        -3.,
        [3., 6., 3.5, 0., -3., -4.5, -1., 3., 5., 2.],
    ),
    (
        "Presence",
        -4.,
        [-6., -3., 0., 2., 4.5, 2., -2., 6., 0., -5.],
    ),
];

fn profile(name: &str, preamp: f32, bands: [f32; 10], rate: f64) -> Profile {
    let mut path = String::new();
    for x in 0..96 {
        let hz = 20.0 * 1000_f64.powf(x as f64 / 95.0);
        let db = ferrodeck_audio::response_db(&bands, hz.min(rate / 2.), rate);
        let command = if x == 0 { 'M' } else { 'L' };
        write!(path, "{command}{x} {:.3}", 12.0 - db.clamp(-12., 12.)).unwrap();
    }
    Profile {
        name: name.into(),
        preamp,
        bands: bands.into(),
        curve: path.into(),
    }
}

fn bind_eq(ui: &PlayerWindow, tx: Arc<Sender<Command>>, store: Arc<state::Store>) {
    let saved = store.settings();
    let name = PRESETS
        .iter()
        .map(|p| p.0)
        .find(|name| *name == saved.preset)
        .unwrap_or("Manual");
    let values = Rc::new(RefCell::new((name, saved.preamp, saved.bands)));
    let weak = ui.as_weak();
    let update = {
        let values = values.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let (name, preamp, bands) = *values.borrow();
            ui.set_profile(profile(name, preamp, bands, ui.get_rate().into()));
            store.edit(|s| {
                s.preset = name.into();
                s.preamp = preamp;
                s.bands = bands;
                s.bypass = ui.get_bypass();
            });
            let _ = tx.send(if ui.get_bypass() {
                Command::Eq([0.; 10], 0.)
            } else {
                Command::Eq(bands, preamp)
            });
        }
    };
    update();
    ui.on_preset({
        let values = values.clone();
        let update = update.clone();
        move |i| {
            if let Some(p) = PRESETS.get(i as usize) {
                *values.borrow_mut() = *p;
                update();
            }
        }
    });
    ui.on_set_bypass({
        let update = update.clone();
        move |_| update()
    });
    ui.on_refresh_eq({
        let update = update.clone();
        move || update()
    });
    ui.on_adjust(move |i, value| {
        let mut eq = values.borrow_mut();
        eq.0 = "Manual";
        if i == -1 {
            eq.1 = value;
        } else if let Some(band) = eq.2.get_mut(i as usize) {
            *band = value;
        }
        drop(eq);
        update();
    });
}

fn pick_files(ui: &PlayerWindow, tx: &Sender<Command>) {
    if let Some(paths) = rfd::FileDialog::new()
        .set_title(tr(ui, "Open music"))
        .add_filter(tr(ui, "Audio"), folder::AUDIO)
        .pick_files()
        .filter(|v| !v.is_empty())
    {
        let _ = tx.send(Command::Files(paths));
    }
}

fn bind_sources(ui: &PlayerWindow, tx: Arc<Sender<Command>>, store: Arc<state::Store>) {
    let services: Vec<_> = SERVICES
        .iter()
        .map(|s| Source {
            name: s.name.into(),
            method: if cfg!(feature="spotify") && s.name=="Spotify" { "Connect" } else {s.method}.into(),
            detail: if cfg!(feature="spotify") && s.name=="Spotify" {
                "Sign in with your approved client ID and select FerroDeck in Spotify. Redirect URI http://127.0.0.1:43821/spotify."
            } else {s.detail}.into(),
            external: s.url.is_some(),
            ..Default::default()
        })
        .collect();
    ui.set_connected(slint::ModelRc::new(slint::VecModel::from(vec![
        false;
        services
            .len()
    ])));
    ui.set_services(ModelRc::new(slint::VecModel::from(services)));
    plex::bind(ui, tx.clone());
    accounts::bind(ui, store.clone(), tx.clone());
    use slint::Model;
    let generation = Arc::new(AtomicUsize::new(0));
    let weak = ui.as_weak();
    ui.on_external({
        let weak = weak.clone();
        move |index| {
            if let Some(url) = SERVICES.get(index as usize).and_then(|s| {
                if s.name == "Plex" {
                    Some("https://plex.tv/link")
                } else {
                    s.url
                }
            }) {
                let weak = weak.clone();
                thread::spawn(move || {
                    if webbrowser::open(url).is_err() {
                        let _ = weak.upgrade_in_event_loop(|ui| {
                            ui.set_message("Could not open the browser.".into())
                        });
                    }
                });
            }
        }
    });
    ui.on_disconnect({
        let tx = tx.clone();
        let weak = weak.clone();
        let generation = generation.clone();
        move |i, scope| {
            let Some(service) = SERVICES.get(i as usize) else {
                return;
            };
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_pending() != service.name
                && ui.get_connected().row_data(i as usize) == Some(true)
            {
                if service.name == "Plex" {
                    ui.global::<PlexLogin>().invoke_forget();
                }
                if scope.is_empty() {
                    ui.get_connected().set_row_data(i as usize, false);
                }
                let _ = tx.send(Command::Disconnect(service.name, scope.to_string()));
                return;
            }
            if ui.get_pending() != service.name {
                return;
            }
            generation.fetch_add(1, Ordering::Relaxed);
            ui.set_code("".into());
            ui.set_pending("".into());
            ui.set_login_message("".into());
        }
    });
    ui.on_login(move |i, server, user, secret| {
        let Some(service) = SERVICES.get(i as usize) else {
            return;
        };
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if !ui.get_pending().is_empty()
            || (service.name == "Plex" && ui.get_connected().row_data(i as usize) == Some(true))
        {
            return;
        }
        let name = service.name;
        if name == "Plex" {
            let login = ui.global::<PlexLogin>();
            if login.get_busy() || login.get_saved() {
                return;
            }
            login.set_status("".into());
        }
        ui.set_pending(name.into());
        ui.set_login_message("Connecting…".into());
        let (weak, tx, generation) = (weak.clone(), tx.clone(), generation.clone());
        let store = store.clone();
        let id = generation.fetch_add(1, Ordering::Relaxed) + 1;
        thread::spawn(move || {
            let wait_for_code =
                |code: &str, poll: &dyn Fn() -> Result<Option<Vec<providers::Session>>, String>| {
                    let code = code.to_owned();
                    let version = generation.clone();
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        if version.load(Ordering::Relaxed) == id {
                            ui.set_code(code.into());
                            let label = if name == "Plex" {
                                "Confirm the PIN at plex.tv/link."
                            } else {
                                "Confirm the code in Jellyfin under Quick Connect."
                            };
                            ui.set_login_message(label.into());
                        }
                    });
                    loop {
                        thread::sleep(Duration::from_secs(3));
                        if generation.load(Ordering::Relaxed) != id {
                            return Err("Cancelled".into());
                        }
                        if let Some(sessions) = poll()? {
                            return Ok(sessions);
                        }
                    }
                };
            let mut plex = None;
            let mut authorize = || -> Result<Vec<providers::Session>, String> {
                let session = match name {
                    "Navidrome" => providers::navidrome(&server, &secret),
                    "Airsonic" => providers::airsonic(&server, &user, &secret),
                    "OpenSubsonic" => providers::opensubsonic(&server, &user, &secret),
                    "WebDAV" => providers::webdav(&server, &user, &secret),
                    "Emby" => providers::emby(&server, &user, &secret),
                    "Audiobookshelf" => providers::audiobookshelf(&server, &user, &secret),
                    "Jellyfin" => {
                        let challenge = providers::begin(&server)?;
                        return wait_for_code(&challenge.code, &|| {
                            Ok(challenge.poll()?.map(|s| vec![s]))
                        });
                    }
                    "Plex" => {
                        let challenge = plex.insert(providers::begin_plex()?);
                        return wait_for_code(&challenge.code, &|| challenge.poll());
                    }
                    _ => Err("This source is not available yet.".into()),
                }?;
                Ok(vec![session])
            };
            let result = authorize()
                .and_then(|sessions| providers::browser::Source::connect_servers(name, sessions));
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if generation.load(Ordering::Relaxed) != id {
                    if let Ok(sources) = result {
                        thread::spawn(move || {
                            for source in sources {
                                let _ = source.session.logout();
                            }
                        });
                    }
                    return;
                }
                ui.set_code("".into());
                ui.set_pending("".into());
                match result {
                    Ok(sources) => {
                        if let Some(challenge) = plex {
                            plex::remember(&ui, challenge.credential());
                        }
                        accounts::remember(&ui, &store, &sources);
                        ui.get_connected().set_row_data(i as usize, true);
                        ui.set_login_message("".into());
                        ui.set_page(1);
                        let _ = tx.send(Command::Connected(sources, true));
                    }
                    Err(error) => ui.set_login_message(error.into()),
                }
            });
        });
    });
}

fn filter(titles: ModelRc<ResultRow>, term: slint::SharedString) -> ModelRc<ResultRow> {
    let query = term.trim().to_lowercase();
    if query.is_empty() {
        return titles;
    }
    ModelRc::new(titles.filter(move |row| {
        [&row.title, &row.detail]
            .iter()
            .any(|s| s.to_lowercase().contains(&query))
    }))
}

#[test]
fn search_keeps_queue_indices() {
    use slint::Model;
    let rows = Rc::new(slint::VecModel::default());
    let all = filter(rows.clone().into(), "".into());
    let result = filter(rows.clone().into(), " ÜBER ".into());
    rows.extend(
        ["Alpha", "Übermorgen", "Gamma"]
            .into_iter()
            .enumerate()
            .map(|(i, title)| ResultRow {
                original: i as i32,
                title: title.into(),
                ..Default::default()
            }),
    );
    assert_eq!(all.row_count(), 3);
    assert_eq!(result.row_count(), 1);
    assert_eq!(result.row_data(0).unwrap().original, 1);
    rows.set_row_data(
        0,
        ResultRow {
            original: 0,
            detail: "Überall".into(),
            ..Default::default()
        },
    );
    assert_eq!(result.row_count(), 2);
    assert_eq!(result.row_data(0).unwrap().original, 0);
}

fn portable_data(exe: &std::path::Path) -> Option<PathBuf> {
    let name = exe.file_name()?.to_str()?;
    name.to_ascii_lowercase()
        .ends_with("-portable.exe")
        .then(|| exe.with_file_name("FerroDeck-Data"))
}

/// A portable copy leaves nothing in the system credential store.
fn portable() -> bool {
    cfg!(windows) && std::env::current_exe().is_ok_and(|p| portable_data(&p).is_some())
}

#[test]
fn portable_and_installed_data_are_separate() {
    let folder = PathBuf::from("Player");
    assert_eq!(
        portable_data(&folder.join("ferrodeck-v0.1.2-windows-arm64-Portable.EXE")),
        Some(folder.join("FerroDeck-Data"))
    );
    assert_eq!(portable_data(&folder.join("ferrodeck.exe")), None);
}

pub fn create_ui() -> Result<PlayerWindow, slint::PlatformError> {
    let home = std::env::home_dir()
        .ok_or_else(|| slint::PlatformError::from("Home directory unavailable."))?;
    let (data, cache_dir) = if cfg!(windows) {
        let data = std::env::current_exe()
            .ok()
            .and_then(|exe| portable_data(&exe))
            .unwrap_or_else(|| {
                std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join("AppData/Local"))
                    .join("FerroDeck")
            });
        let cache = data.join("Cache");
        (data, cache)
    } else if cfg!(target_os = "macos") {
        (
            home.join("Library/Application Support/FerroDeck"),
            home.join("Library/Caches/app.ferrodeck.desktop"),
        )
    } else {
        let xdg = |name, fallback: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(fallback))
                .join("ferrodeck")
        };
        (
            xdg("XDG_DATA_HOME", ".local/share"),
            xdg("XDG_CACHE_HOME", ".cache"),
        )
    };
    create_ui_in(data, cache_dir)
}

pub fn create_ui_in(
    data: PathBuf,
    cache_dir: PathBuf,
) -> Result<PlayerWindow, slint::PlatformError> {
    let ui = PlayerWindow::new()?;
    ui.on_filter(filter);
    ui.on_captions(|rows| {
        ModelRc::new(rows.map(|row| {
            if row.detail.is_empty() {
                row.title
            } else {
                format!("{}  ·  {}", row.title, row.detail).into()
            }
        }))
    });
    i18n::bind(&ui, data.join("language"));
    let cache = ferrodeck_cache::Cache::open(cache_dir).unwrap_or_else(|_| {
        ui.set_message("Cache unavailable or already in use.".into());
        Default::default()
    });
    let catalog = Arc::new(playback::Catalog::default());
    let store = Arc::new(state::Store::open(data.clone()));
    let saved = store.settings();
    ui.set_volume(saved.volume);
    ui.set_shuffled(saved.shuffled);
    ui.set_repeat(saved.repeat);
    ui.set_bypass(saved.bypass);
    ui.set_motion(saved.motion);
    ui.set_show_spectrum(saved.spectrum);
    themes::bind(&ui, data.join("themes"), &saved.theme);
    ui.global::<Theme>().set_artwork(saved.artwork);
    let tx = playback::start(&ui, cache.clone(), catalog.clone(), store.clone());
    let _ = tx.send(Command::Mode(saved.shuffled, saved.repeat));
    collections::bind(&ui, data.join("playlists.json"), cache, catalog, tx.clone());
    ui.window().on_winit_window_event({
        let tx = tx.clone();
        let weak = ui.as_weak();
        let mut covered = false;
        move |window, event| {
            if let WindowEvent::Occluded(value) = event {
                covered = *value;
            }
            if matches!(
                event,
                WindowEvent::Occluded(_) | WindowEvent::Resized(_) | WindowEvent::Focused(_)
            ) {
                let minimized =
                    window.with_winit_window(|w| w.is_minimized()).flatten() == Some(true);
                let visible = !covered && !minimized;
                if let Some(ui) = weak.upgrade()
                    && visible != ui.get_visible_window()
                {
                    ui.set_visible_window(visible);
                    let _ = tx.send(Command::Visible(visible));
                }
            }
            EventResult::Propagate
        }
    });
    bind_sources(&ui, tx.clone(), store.clone());
    library::bind(&ui, tx.clone());
    remote::bind(&ui);
    bind_eq(&ui, tx.clone(), store.clone());
    ui.global::<TextDirection>()
        .on_rtl(|s| unicode_bidi::get_base_direction(s.as_str()) == unicode_bidi::Direction::Rtl);
    let weak = ui.as_weak();
    ui.on_resize(move |width, height| {
        // Apply the new window limits before passing the physical size to Winit.
        let weak = weak.clone();
        Timer::single_shot(Duration::from_millis(1), move || {
            if let Some(ui) = weak.upgrade() {
                let window = ui.window();
                window.set_size(LogicalSize::new(width, height).to_physical(window.scale_factor()));
            }
        });
    });
    ui.on_open({
        let tx = tx.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                pick_files(&ui, &tx);
            }
        }
    });
    ui.on_open_folder({
        let tx = tx.clone();
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(path) = rfd::FileDialog::new()
                .set_title(tr(&ui, "Open folder"))
                .pick_folder()
            {
                let _ = tx.send(Command::Folder(path));
            }
        }
    });
    ui.on_cancel_folder({
        let tx = tx.clone();
        move || {
            let _ = tx.send(Command::CancelFolder);
        }
    });
    ui.on_toggle({
        let tx = tx.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_titles().row_count() == 0
                    && ui.get_track().title.is_empty()
                    && ui.get_library_index() < 0
                {
                    pick_files(&ui, &tx);
                } else {
                    let _ = tx.send(Command::Toggle);
                }
            }
        }
    });
    use slint::Model;
    macro_rules! bind {
        ($callback:ident, $command:ident, $($arg:ident),+) => {
            ui.$callback({let tx=tx.clone(); move |$($arg),+| { let _=tx.send(Command::$command($($arg),+)); }});
        }
    }
    bind!(on_skip, Skip, delta);
    bind!(on_seek, Seek, fraction);
    bind!(on_select, Select, index);
    bind!(on_deck_changed, Deck, deck);
    bind!(on_spectrum_changed, Spectrum, enabled);
    bind!(on_chapter, Chapter, index);
    ui.on_set_volume({
        let (tx, store) = (tx.clone(), store.clone());
        move |level| {
            store.edit(|s| s.volume = level);
            let _ = tx.send(Command::Volume(level));
        }
    });
    ui.on_mode({
        let (tx, store) = (tx.clone(), store.clone());
        move |shuffled, repeat| {
            store.edit(|s| (s.shuffled, s.repeat) = (shuffled, repeat));
            let _ = tx.send(Command::Mode(shuffled, repeat));
        }
    });
    ui.on_save_look({
        let tx = tx.clone();
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let theme = ui.global::<Theme>();
            store.edit(|s| {
                s.theme = theme.get_scheme().name.into();
                s.artwork = theme.get_artwork();
                s.motion = ui.get_motion();
                s.spectrum = ui.get_show_spectrum();
            });
            let _ = tx.send(Command::Settings);
        }
    });
    ui.on_show_queue({
        let tx = tx.clone();
        move || {
            let _ = tx.send(Command::Queue);
        }
    });
    ui.on_restore_queue({
        let tx = tx.clone();
        move || {
            let _ = tx.send(Command::Restore);
        }
    });
    ui.on_browse({
        let tx = tx.clone();
        move |i, scope| {
            if let Some(service) = SERVICES.get(i as usize) {
                let _ = tx.send(Command::Browse(service.name, scope.to_string()));
            }
        }
    });
    ui.on_files(move |paths| {
        let paths = paths.iter().map(|s| PathBuf::from(s.as_str())).collect();
        let _ = tx.send(Command::Files(paths));
    });
    Ok(ui)
}

#[test]
fn neutral_curve_spans_the_plot_at_zero_db() {
    let profile = profile("Flat", 0., [0.; 10], 48000.);
    assert!(profile.curve.starts_with("M0 12.000"));
    assert!(profile.curve.ends_with("L95 12.000"));
    assert_eq!(profile.curve.matches(" 12.000").count(), 96);
}
