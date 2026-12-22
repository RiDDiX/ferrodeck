//! Looks up the tags of a recording at musicbrainz.org.
use super::*;

/// One recording on one release.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Release {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub year: String,
    pub number: Option<u32>,
    pub disc: Option<u32>,
}

pub fn find_releases(title: &str, artist: &str, album: &str) -> Result<Vec<Release>, String> {
    search(
        &Server::new("https://musicbrainz.org")?,
        title,
        artist,
        album,
    )
}

fn search(server: &Server, title: &str, artist: &str, album: &str) -> Result<Vec<Release>, String> {
    let fields = [("recording", title), ("artist", artist), ("release", album)];
    let query: Vec<_> = fields
        .iter()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(name, text)| {
            let text = text.trim().replace('\\', "\\\\").replace('"', "\\\"");
            format!("{name}:\"{text}\"")
        })
        .collect();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let query = query.join(" AND ");
    let ask = || {
        let request = (server.client.get(server.url("ws/2/recording")))
            .header(reqwest::header::USER_AGENT, "FerroDeck")
            .query(&[("query", &*query), ("fmt", "json"), ("limit", "10")]);
        perform(request)
    };
    let mut response = ask()?;
    for _ in 0..3 {
        if response.status() != 503 {
            break;
        }
        // The site turns requests away while it is busy, and asks to come back after a second.
        std::thread::sleep(std::time::Duration::from_millis(1200));
        response = ask()?;
    }
    if response.status() == 503 {
        return Err("MusicBrainz is busy. Try again in a moment.".into());
    }
    let data = serde_json::from_slice::<Value>(&limited(checked(response)?, MAX_BODY)?)
        .map_err(|_| INVALID)?;
    let recordings = data["recordings"].as_array().ok_or(INVALID)?;
    Ok(recordings.iter().flat_map(releases).take(40).collect())
}

fn credit(value: &Value) -> String {
    let names = value["artist-credit"].as_array().into_iter().flatten();
    names
        .flat_map(|a| [&a["name"], &a["joinphrase"]])
        .filter_map(Value::as_str)
        .collect()
}

fn releases(recording: &Value) -> impl Iterator<Item = Release> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let number = |value: &Value| u32::try_from(value.as_u64()?).ok();
    let title = text(&recording["title"]);
    let artist = credit(recording);
    let found = recording["releases"].as_array().into_iter().flatten();
    found.map(move |release| {
        let medium = &release["media"][0];
        let track = &medium["track"][0]["number"];
        let own = credit(release);
        Release {
            title: title.clone(),
            artist: artist.clone(),
            album: text(&release["title"]),
            album_artist: if own.is_empty() { artist.clone() } else { own },
            year: text(&release["date"]).chars().take(4).collect(),
            number: track.as_str().and_then(|n| n.parse().ok()),
            // Most albums have one disc. The number says nothing there.
            disc: number(&medium["position"])
                .filter(|&n| n > 1 || number(&release["count"]).is_some_and(|c| c > 1)),
        }
    })
}

#[test]
fn a_recording_gives_one_row_per_release() {
    let body = r#"{"recordings":[{"title":"Song","artist-credit":[{"name":"A","joinphrase":" & "},
        {"name":"B"}],"releases":[{"title":"First","date":"1999-05-01","media":[{"position":1,
        "track":[{"number":"7"}]}]},{"title":"Best","artist-credit":[{"name":"Various Artists"}],
        "media":[{"position":2,"track":[{"number":"A3"}]}]}]},{"title":"Lost"}]}"#;
    let (base, worker) = tests::mock(vec![("application/json", body)]);
    let found = search(&Server::new(&base).unwrap(), "Say \"Hi\"", "A", " ").unwrap();
    assert_eq!(found.len(), 2);
    let first = &found[0];
    assert_eq!((&*first.artist, &*first.album_artist), ("A & B", "A & B"));
    assert_eq!(
        (&*first.year, first.number, first.disc),
        ("1999", Some(7), None)
    );
    let best = &found[1];
    assert_eq!(best.album_artist, "Various Artists");
    assert_eq!((best.number, best.disc), (None, Some(2)));
    let request = &worker.join().unwrap()[0];
    assert!(!request.contains("release%3A") && request.contains("%5C%22Hi%5C%22"));
}
