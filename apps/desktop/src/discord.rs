//! Shows the current track in the Discord app of this computer.
use crate::system::Now;
use std::{
    io::{self, Read, Write},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

/// The track and its position while it plays.
pub type Status = Option<(Now, f64)>;

const FRAME: u32 = 1;
const CLOSE: u32 = 2;

trait Pipe: Read + Write + Send {}
impl<T: Read + Write + Send> Pipe for T {}

#[cfg(unix)]
fn connect() -> Option<Box<dyn Pipe>> {
    use std::{os::unix::net::UnixStream, path::PathBuf, time::Duration};
    let folders = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"].map(std::env::var_os);
    let folder = PathBuf::from(
        folders
            .into_iter()
            .flatten()
            .next()
            .unwrap_or("/tmp".into()),
    );
    // Flatpak and Snap keep the socket in a folder of the app.
    let places = ["", "app/com.discordapp.Discord", "snap.discord"];
    let mut paths = places
        .iter()
        .flat_map(|place| (0..10).map(move |n| format!("{place}/discord-ipc-{n}")));
    let socket = paths
        .find_map(|path| UnixStream::connect(folder.join(path.trim_start_matches('/'))).ok())?;
    socket.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    socket
        .set_write_timeout(Some(Duration::from_secs(5)))
        .ok()?;
    Some(Box::new(socket))
}

#[cfg(windows)]
fn connect() -> Option<Box<dyn Pipe>> {
    let open = |n| {
        let path = format!(r"\\.\pipe\discord-ipc-{n}");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path);
        file.ok()
    };
    Some(Box::new((0..10).find_map(open)?))
}

fn send(pipe: &mut dyn Pipe, kind: u32, data: &serde_json::Value) -> io::Result<()> {
    let text = data.to_string();
    let mut frame = kind.to_le_bytes().to_vec();
    frame.extend((text.len() as u32).to_le_bytes());
    frame.extend(text.as_bytes());
    pipe.write_all(&frame)?;
    // Every message has an answer. Unread ones would fill the pipe.
    let mut head = [0; 8];
    pipe.read_exact(&mut head)?;
    let [kind, size] = [0, 4].map(|at| u32::from_le_bytes(std::array::from_fn(|i| head[at + i])));
    if kind == CLOSE || size > 1 << 20 {
        return Err(io::ErrorKind::ConnectionRefused.into());
    }
    pipe.read_exact(&mut vec![0; size as usize])
}

/// Discord takes 2 to 128 characters.
fn text(value: &str) -> String {
    let mut text: String = value.chars().take(120).collect();
    while text.chars().count() < 2 {
        text.push('\u{2800}');
    }
    text
}

fn activity(status: &Status, now: f64) -> serde_json::Value {
    let Some((track, position)) = status else {
        return serde_json::Value::Null;
    };
    let start = now - position;
    let mut activity = serde_json::json!({
        "type": 2,
        "details": text(&track.title),
        "timestamps": { "start": (start * 1e3) as u64 },
    });
    if !track.artist.is_empty() {
        activity["state"] = text(&track.artist).into();
    }
    if !track.album.is_empty() {
        activity["assets"] = serde_json::json!({ "large_text": text(&track.album) });
    }
    if let Some(seconds) = track.seconds.filter(|s| *s > 0.) {
        activity["timestamps"]["end"] = (((start + seconds) * 1e3) as u64).into();
    }
    activity
}

fn work(id: &str, updates: &Receiver<Status>) {
    let mut pipe: Option<Box<dyn Pipe>> = None;
    let mut count = 0;
    while let Ok(mut status) = updates.recv() {
        // Skipping through a list must not run into the rate limit.
        thread::sleep(std::time::Duration::from_millis(500));
        while let Ok(newer) = updates.try_recv() {
            status = newer;
        }
        if pipe.is_none() {
            pipe = connect().filter(|_| status.is_some());
            let hello = serde_json::json!({ "v": 1, "client_id": id });
            pipe = pipe.and_then(|mut p| send(&mut *p, 0, &hello).is_ok().then_some(p));
        }
        let Some(open) = &mut pipe else { continue };
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0., |d| d.as_secs_f64());
        count += 1;
        let message = serde_json::json!({
            "cmd": "SET_ACTIVITY",
            "args": { "pid": std::process::id(), "activity": activity(&status, now) },
            "nonce": count.to_string(),
        });
        if send(&mut **open, FRAME, &message).is_err() {
            pipe = None;
        }
    }
}

pub fn valid(id: &str) -> bool {
    (15..=22).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

/// Nothing without the ID of an application. Dropping the sender clears the status.
pub fn start(id: &str) -> Option<Sender<Status>> {
    let id = valid(id).then(|| id.to_owned())?;
    let (tx, updates) = mpsc::channel();
    thread::spawn(move || work(&id, &updates));
    Some(tx)
}

#[test]
fn the_status_names_the_track_and_its_end() {
    let track = Now {
        title: "X".into(),
        artist: "Band".into(),
        seconds: Some(200.),
        ..Now::default()
    };
    let shown = activity(&Some((track, 50.)), 1000.);
    assert_eq!(shown["details"], "X\u{2800}");
    assert_eq!(shown["state"], "Band");
    assert_eq!(shown["timestamps"]["start"], 950_000);
    assert_eq!(shown["timestamps"]["end"], 1_150_000);
    assert!(shown.get("assets").is_none());
    assert!(activity(&None, 0.).is_null());
    assert!(start("").is_none() && start("12345678901234567x").is_none());
}
