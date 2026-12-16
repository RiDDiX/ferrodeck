//! Loopback test core for registration, transport and reconnection.
use ferrodeck_providers::{Roon, Transport};
use roon_moo::{MooBody, MooMessage, MooVerb, parse, serialize};
use serde_json::{Value, json};
use std::{
    net::{TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket};

type Peer = WebSocket<TcpStream>;

fn exchange(peer: &mut Peer, method: &str, status: &str, body: Value) -> Value {
    let frame = peer.read().unwrap();
    let request = parse(&frame.into_data()).unwrap();
    assert_eq!(request.verb, MooVerb::Request);
    assert_eq!(request.name, method);
    let response = MooMessage {
        verb: if status == "Registered" {
            MooVerb::Continue
        } else {
            MooVerb::Complete
        },
        name: status.into(),
        request_id: request.request_id,
        headers: Default::default(),
        body: (!body.is_null()).then_some(MooBody::Json(body)),
    };
    peer.send(Message::binary(serialize(&response))).unwrap();
    request.json_body().cloned().unwrap_or_default()
}

fn register(listener: &TcpListener, allowed: bool, reconnect: bool) -> Peer {
    let (stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let mut peer = tungstenite::accept(stream).unwrap();
    let mut info = json!({"core_id":"qa","display_name":"Test Core","display_version":"2.0"});
    exchange(
        &mut peer,
        "com.roonlabs.registry:1/info",
        "Success",
        info.clone(),
    );
    let service = json!(["com.roonlabs.transport:2"]);
    info["provided_services"] = service.clone();
    info["token"] = json!("fixture");
    info["http_port"] = json!(9100);
    let registration = if allowed {
        exchange(
            &mut peer,
            "com.roonlabs.registry:1/register",
            "Registered",
            info,
        )
    } else {
        exchange(
            &mut peer,
            "com.roonlabs.registry:1/register",
            "NotRegistered",
            Value::Null,
        )
    };
    assert_eq!(registration["extension_id"], "app.ferrodeck.desktop");
    assert_eq!(registration["required_services"], service);
    assert_eq!(
        registration.get("token").and_then(Value::as_str),
        reconnect.then_some("fixture")
    );
    peer
}

fn zones(peer: &mut Peer, playing: bool, track: u32) {
    exchange(
        peer,
        "com.roonlabs.transport:2/get_zones",
        "Success",
        json!({"zones":[
            {
                "zone_id": "a", "display_name": "Werkstatt",
                "state": if playing { "playing" } else { "paused" },
                "is_play_allowed": !playing, "is_pause_allowed": playing,
                "is_previous_allowed": true, "is_next_allowed": true,
                "now_playing": {
                    "one_line": { "line1": "Title by North" },
                    "two_line": { "line1": format!("Title {track}"), "line2": "North" }
                }
            },
            {"zone_id":"b","display_name":"Kitchen","state":"playing","now_playing":{"one_line":{"line1":"Solo"}}},
            {"zone_id":"c","display_name":"Office","state":"stopped"}
        ]}),
    );
}

fn control(peer: &mut Peer, action: &str, status: &str) {
    let cmd = exchange(
        peer,
        "com.roonlabs.transport:2/control",
        status,
        Value::Null,
    );
    assert_eq!(cmd["zone_or_output_id"], "a");
    assert_eq!(cmd["control"], action);
}

fn serve(run: impl FnOnce(TcpListener) + Send + 'static) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    (
        listener.local_addr().unwrap().to_string(),
        thread::spawn(move || run(listener)),
    )
}

#[test]
fn refused_registration() {
    let (address, worker) = serve(|listener| {
        register(&listener, false, false);
    });
    assert!(Roon::connect(&address).is_err());
    worker.join().unwrap();
}

#[test]
fn transport_checks_state_without_repeating_rejected_or_delayed_commands() {
    let (address, worker) = serve(|listener| {
        let mut peer = register(&listener, true, false);
        zones(&mut peer, false, 1);
        zones(&mut peer, false, 1); // Invalid zone
        zones(&mut peer, false, 1); // Pause unavailable
        zones(&mut peer, false, 1);
        control(&mut peer, "play", "NotAllowed");
        zones(&mut peer, false, 1);
        zones(&mut peer, false, 1);
        zones(&mut peer, false, 1);
        control(&mut peer, "play", "Success");
        zones(&mut peer, false, 1); // The first snapshot is stale.
        zones(&mut peer, true, 1);
        for (action, before, after) in [("next", 1, 2), ("previous", 2, 1), ("pause", 1, 1)] {
            zones(&mut peer, true, before);
            control(&mut peer, action, "Success");
            zones(&mut peer, action != "pause", after);
        }
    });
    let roon = Roon::connect(&address).unwrap();
    let list = roon.zones().unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].name, "Werkstatt");
    assert_eq!(list[0].title, "Title 1");
    assert_eq!(list[0].artist, "North");
    assert_eq!(list[1].title, "Solo");
    assert!(list[1].artist.is_empty() && list[2].title.is_empty());
    assert!(!list[0].playing && list[1].playing);
    assert!(roon.control("absent", Transport::Play).is_err());
    assert!(roon.control("a", Transport::Pause).is_err());
    assert!(
        roon.control("a", Transport::Play)
            .unwrap_err()
            .contains("No change confirmed")
    );
    for action in [
        Transport::Play,
        Transport::Next,
        Transport::Previous,
        Transport::Pause,
    ] {
        roon.control("a", action).unwrap();
    }
    worker.join().unwrap();
}

#[test]
fn reconnect_uses_registration_and_replaces_the_core_handle() {
    let (address, worker) = serve(|listener| {
        let mut first = register(&listener, true, false);
        zones(&mut first, false, 1);
        first.close(None).unwrap();
        drop(first);
        let mut second = register(&listener, true, true);
        zones(&mut second, true, 2);
    });
    let roon = Roon::connect(&address).unwrap();
    assert!(!roon.zones().unwrap()[0].playing);
    let start = Instant::now();
    loop {
        thread::sleep(Duration::from_millis(100));
        if let Ok(zones) = roon.zones() {
            assert!(zones[0].playing);
            assert_eq!(zones[0].title, "Title 2");
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "Did not reconnect"
        );
    }
    worker.join().unwrap();
}
