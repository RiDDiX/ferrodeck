//! Tells the server what is playing. The apps sleep in the background, so a thread watches.
use super::{Engine, clock_ms};
use ferrodeck_providers::{Play, Session};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Mutex, Weak};
use std::time::{Duration, Instant};

pub enum Note {
    /// Playback started, paused or went on.
    Look,
    /// The last position.
    End(f64),
}

struct Counter {
    /// In milliseconds since 1970, while a play lasts.
    started: Option<u64>,
    heard: Duration,
    counted: bool,
    playing: bool,
    checked: Instant,
    told: Instant,
}

impl Counter {
    fn new(now: Instant) -> Self {
        Self {
            started: None,
            heard: Duration::ZERO,
            counted: false,
            playing: false,
            checked: now,
            told: now,
        }
    }

    /// Half of a track or four minutes make a play, as for Last.fm.
    fn check(
        &mut self,
        now: Instant,
        time: u64,
        playing: bool,
        over: bool,
        length: f64,
    ) -> Vec<Play> {
        let Some(started) = self.started else {
            if playing {
                *self = Self {
                    started: Some(time),
                    playing,
                    ..Self::new(now)
                };
                return vec![Play::Started];
            }
            return Vec::new();
        };
        if self.playing {
            self.heard += now - self.checked;
        }
        self.checked = now;
        let mut news = Vec::new();
        let heard = self.heard.as_secs_f64();
        if !self.counted && (heard >= 240. || (length > 0. && heard >= length / 2.)) {
            self.counted = true;
            news.push(Play::Heard(started));
        }
        if over {
            self.started = None;
            self.playing = false;
            news.push(Play::Stopped);
        } else if playing != self.playing || (playing && now - self.told >= Duration::from_secs(30))
        {
            self.playing = playing;
            self.told = now;
            news.push(if playing { Play::Playing } else { Play::Paused });
        }
        news
    }
}

pub fn listen(engine: Weak<Mutex<Engine>>, session: Session, id: String) -> Sender<Note> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut counter = Counter::new(Instant::now());
        let (mut seconds, mut length) = (0., 0.);
        loop {
            let wait = Duration::from_secs(if counter.playing { 1 } else { 3600 });
            let mut over = true;
            let mut playing = false;
            let last = match rx.recv_timeout(wait) {
                Ok(Note::End(end)) => {
                    seconds = end;
                    true
                }
                Err(RecvTimeoutError::Disconnected) => true,
                Ok(Note::Look) | Err(RecvTimeoutError::Timeout) => {
                    let Some(engine) = engine.upgrade() else {
                        return;
                    };
                    let Ok(state) = engine.lock() else { return };
                    // Another track may have opened in the meantime.
                    let end = rx.try_iter().find_map(|note| match note {
                        Note::End(end) => Some(end),
                        Note::Look => None,
                    });
                    if end.is_none() {
                        let player = &state.player;
                        length = player.duration().unwrap_or(length);
                        playing = player.playing();
                        over = player.finished();
                    }
                    seconds = end.unwrap_or_else(|| state.end());
                    end.is_some()
                }
            };
            for play in counter.check(Instant::now(), clock_ms(), playing, over, length) {
                let _ = session.report(&id, play, seconds, length);
            }
            if last {
                return;
            }
        }
    });
    tx
}

#[test]
fn half_of_a_track_makes_one_play() {
    let start = Instant::now();
    let mut counter = Counter::new(start);
    let mut at = |seconds, playing, over| {
        let now = start + Duration::from_secs(seconds);
        counter.check(now, 7, playing, over, 100.)
    };
    assert_eq!(at(0, false, false), []);
    assert_eq!(at(1, true, false), [Play::Started]);
    assert_eq!(at(20, false, false), [Play::Paused]);
    // A pause does not count.
    assert_eq!(at(90, true, false), [Play::Playing]);
    assert_eq!(at(119, true, false), []);
    assert_eq!(at(121, true, false), [Play::Heard(7), Play::Playing]);
    assert_eq!(at(130, false, true), [Play::Stopped]);
    assert_eq!(at(140, false, true), []);
    // Once more from the start.
    assert_eq!(at(150, true, false), [Play::Started]);
    assert_eq!(at(160, false, true), [Play::Stopped]);
}
