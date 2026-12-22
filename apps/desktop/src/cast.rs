//! Sends the finished sound to a speaker in the network.
use ferrodeck_audio::{Program, Speaker};
use ferrodeck_providers::cast::{self, Format};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

/// Seconds of sound that a speaker gets ahead of time.
const AHEAD: f64 = 2.;
/// A speaker that takes nothing for this long is gone.
const PATIENCE: Duration = Duration::from_secs(12);

enum Order {
    Play(String),
    Stop,
}

struct Live {
    /// Only the speaker knows this path.
    path: String,
    program: Program,
    /// Everything from the start, as long as that is short. Some speakers ask twice.
    start: Option<Vec<u8>>,
    /// The newest connection. Older ones end.
    listener: usize,
    heard: Instant,
}

struct Shared {
    live: Mutex<Option<Live>>,
    format: Mutex<Format>,
    closed: AtomicBool,
}

/// The connection to one speaker.
pub struct Output {
    address: SocketAddr,
    shared: Arc<Shared>,
    orders: Sender<Order>,
}

impl Output {
    pub fn new(speaker: cast::Speaker) -> io::Result<Self> {
        let own = speaker.own_address()?;
        let listener = TcpListener::bind((own, 0))?;
        let address = listener.local_addr()?;
        let shared = Arc::new(Shared {
            live: Mutex::default(),
            format: Mutex::new(Format::Wav),
            closed: AtomicBool::new(false),
        });
        let (orders, receiver) = mpsc::channel();
        let state = shared.clone();
        thread::spawn(move || control(&speaker, address, &receiver, &state));
        let state = shared.clone();
        thread::spawn(move || {
            for (number, stream) in listener.incoming().enumerate() {
                if state.closed.load(Relaxed) {
                    break;
                }
                let state = state.clone();
                if let Ok(stream) = stream {
                    thread::spawn(move || serve(stream, number, &state));
                }
            }
        });
        Ok(Self {
            address,
            shared,
            orders,
        })
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.shared.closed.store(true, Relaxed);
        // Wakes the listener, which then ends.
        let _ = TcpStream::connect_timeout(&self.address, Duration::from_millis(200));
    }
}

impl Speaker for Output {
    fn play(&self, program: Program) {
        let path = format!("/{:032x}", fastrand::Rng::new().u128(..));
        *self.shared.live.lock().unwrap() = Some(Live {
            path: path.clone(),
            program,
            start: Some(Vec::new()),
            listener: 0,
            heard: Instant::now(),
        });
        let _ = self.orders.send(Order::Play(path));
    }

    fn stop(&self) {
        *self.shared.live.lock().unwrap() = None;
        let _ = self.orders.send(Order::Stop);
    }
}

/// Speakers can take seconds to answer, so they never hold up the player.
fn control(
    speaker: &cast::Speaker,
    address: SocketAddr,
    orders: &Receiver<Order>,
    shared: &Shared,
) {
    *shared.format.lock().unwrap() = speaker.format();
    let mut waiting = None;
    loop {
        let order = match waiting.take() {
            Some(order) => order,
            None => match orders.recv_timeout(Duration::from_secs(1)) {
                Ok(order) => order,
                Err(RecvTimeoutError::Timeout) => {
                    watch(shared);
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            },
        };
        // The next track often follows right after a stop. Only the last order counts.
        let next = orders.recv_timeout(Duration::from_millis(150));
        if let Ok(next) = next {
            waiting = Some(next);
            continue;
        }
        match order {
            Order::Stop => {
                let _ = speaker.stop();
            }
            Order::Play(path) => {
                let format = *shared.format.lock().unwrap();
                let url = format!("http://{address}{path}");
                let result = speaker.play(&url, format);
                let mut live = shared.live.lock().unwrap();
                if let Some(live) = live.as_mut().filter(|l| l.path == path) {
                    live.heard = Instant::now();
                    if result.is_err() {
                        live.program.fail();
                    }
                }
            }
        }
    }
}

/// Notice a speaker that was switched off, or that cannot reach this computer.
fn watch(shared: &Shared) {
    let live = shared.live.lock().unwrap();
    if let Some(live) = live.as_ref().filter(|l| l.heard.elapsed() > PATIENCE) {
        live.program.fail();
    }
}

fn wav_header() -> Vec<u8> {
    // The length is unknown, so it is as large as it can be.
    const ENDLESS: u32 = u32::MAX - 36;
    let rate = Program::RATE;
    let mut header = b"RIFF".to_vec();
    header.extend(u32::MAX.to_le_bytes());
    header.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    header.extend(rate.to_le_bytes());
    header.extend((rate * 4).to_le_bytes());
    header.extend(b"\x04\0\x10\0data");
    header.extend(ENDLESS.to_le_bytes());
    header
}

/// The method and path of a request.
fn request(stream: &TcpStream) -> io::Result<(String, String)> {
    let mut lines = BufReader::new(stream.take(16 * 1024));
    let mut first = String::new();
    lines.read_line(&mut first)?;
    let mut line = String::new();
    while lines.read_line(&mut line)? > 2 {
        line.clear();
    }
    let mut words = first.split_whitespace().map(str::to_owned);
    let method = words.next().unwrap_or_default();
    Ok((method, words.next().unwrap_or_default()))
}

fn serve(mut stream: TcpStream, number: usize, shared: &Shared) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let (method, path) = request(&stream)?;
    let format = *shared.format.lock().unwrap();
    let known = |live: &Option<Live>| live.as_ref().is_some_and(|l| l.path == path);
    if !matches!(&*method, "GET" | "HEAD") || !known(&shared.live.lock().unwrap()) {
        return stream.write_all(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
    }
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nAccept-Ranges: none\r\nCache-Control: no-store\r\n\
        transferMode.dlna.org: Streaming\r\nConnection: close\r\n\r\n",
        format.mime()
    );
    stream.write_all(head.as_bytes())?;
    if method == "HEAD" {
        return Ok(());
    }
    if format == Format::Wav {
        stream.write_all(&wav_header())?;
    }
    let mut frames = vec![[0i16; 2]; Program::RATE as usize / 20];
    let mut first = true;
    loop {
        let mut data = Vec::with_capacity(frames.len() * 4);
        {
            let mut live = shared.live.lock().unwrap();
            let Some(live) = live.as_mut().filter(|l| l.path == path) else {
                return Ok(());
            };
            if first {
                live.listener = number;
                data.extend(live.start.iter().flatten());
                first = false;
            } else if live.listener != number {
                return Ok(());
            }
            live.heard = Instant::now();
            // Reading also moves the clock, even if nothing is due.
            let due = if live.program.ahead() < AHEAD {
                frames.len()
            } else {
                0
            };
            let Some(ready) = live.program.read(&mut frames[..due]) else {
                return Ok(());
            };
            let from = data.len();
            for sample in frames[..ready].iter().flatten() {
                data.extend(match format {
                    Format::Wav => sample.to_le_bytes(),
                    Format::L16 => sample.to_be_bytes(),
                });
            }
            let limit = (AHEAD * 2. * f64::from(Program::RATE)) as usize * 4;
            if let Some(start) = &mut live.start {
                start.extend(&data[from..]);
            }
            live.start.take_if(|start| start.len() > limit);
        }
        if data.is_empty() {
            thread::sleep(Duration::from_millis(20));
        } else {
            stream.write_all(&data)?;
        }
    }
}

#[test]
fn only_the_secret_path_gets_the_sound_and_a_second_try_gets_the_start() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a.wav");
    let mut data = wav_header();
    data.extend([0x00, 0x10].repeat(2 * Program::RATE as usize));
    std::fs::write(&file, data).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let shared = Arc::new(Shared {
        live: Mutex::default(),
        format: Mutex::new(Format::Wav),
        closed: AtomicBool::new(false),
    });
    let (orders, receiver) = mpsc::channel();
    let output = Arc::new(Output {
        address,
        shared: shared.clone(),
        orders,
    });
    thread::spawn(move || {
        for (number, stream) in listener.incoming().flatten().enumerate() {
            let shared = shared.clone();
            thread::spawn(move || serve(stream, number, &shared));
        }
    });
    let mut player = ferrodeck_audio::Player::default();
    player.set_speaker(Some(output));
    player.open(&file, 0., 1.).unwrap();
    let path = std::iter::from_fn(|| receiver.recv().ok()).find_map(|order| match order {
        Order::Play(path) => Some(path),
        Order::Stop => None,
    });
    let path = path.unwrap();
    let get = |path: &str, most: u64| {
        let mut stream = TcpStream::connect(address).unwrap();
        write!(stream, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut reply = Vec::new();
        stream.take(most).read_to_end(&mut reply).unwrap();
        reply
    };
    assert!(get("/", 4096).starts_with(b"HTTP/1.1 404 "));
    assert!(get("/00000000000000000000000000000000", 4096).starts_with(b"HTTP/1.1 404 "));
    let first = get(&path, 20_000);
    assert!(first.starts_with(b"HTTP/1.1 200 OK\r\nContent-Type: audio/wav"));
    let start = first.windows(4).position(|w| w == b"RIFF").unwrap();
    assert_eq!(
        first[start..][44..],
        [0x00, 0x10].repeat(10_000)[..20_000 - start - 44]
    );
    assert_eq!(get(&path, 20_000), first);
    player.stop();
    assert!(get(&path, 4096).starts_with(b"HTTP/1.1 404 "));
}
