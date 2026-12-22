//! Lyrics as plain text or with times, as in LRC files.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lyrics {
    pub synced: bool,
    /// Start in seconds and text, in order. Plain text has no start.
    pub lines: Vec<(f64, String)>,
}

const MOST: usize = 5000;

impl Lyrics {
    pub fn parse(text: &str) -> Self {
        let text = text.trim_start_matches('\u{feff}');
        let mut offset = 0.;
        let mut timed = Vec::new();
        for line in text.lines().take(MOST) {
            let mut rest = line.trim();
            let mut starts = Vec::new();
            while let Some((tag, tail)) = rest.strip_prefix('[').and_then(|s| s.split_once(']')) {
                if let Some(at) = seconds(tag) {
                    starts.push(at);
                } else if let Some(ms) = tag.strip_prefix("offset:") {
                    // A positive offset shows the lines earlier.
                    offset = ms.trim().parse::<f64>().unwrap_or(0.) / 1000.;
                } else {
                    break;
                }
                rest = tail.trim_start();
            }
            if !starts.is_empty() && timed.len() < MOST {
                let words = without_word_times(rest);
                timed.extend(starts.into_iter().map(|at| (at, words.clone())));
            }
        }
        if timed.is_empty() {
            return Self::plain(text);
        }
        for (at, _) in &mut timed {
            *at = f64::max(*at - offset, 0.);
        }
        Self::synced(timed)
    }

    pub fn synced(mut lines: Vec<(f64, String)>) -> Self {
        lines.truncate(MOST);
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        Self {
            synced: true,
            lines,
        }
    }

    pub fn plain(text: &str) -> Self {
        let lines = text.trim().lines().take(MOST);
        Self {
            synced: false,
            lines: lines.map(|line| (0., line.trim().to_owned())).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.iter().all(|(_, text)| text.is_empty())
    }

    pub fn line(&self, seconds: f64) -> Option<usize> {
        if !self.synced {
            return None;
        }
        (self.lines.partition_point(|(at, _)| *at <= seconds)).checked_sub(1)
    }
}

/// `mm:ss`, `mm:ss.xx`, `mm:ss:xx` or `hh:mm:ss.xx`.
fn seconds(tag: &str) -> Option<f64> {
    let (minutes, rest) = tag.trim().split_once(':')?;
    let number = |s: &str| -> Option<f64> {
        let digits = !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit() || c == b'.');
        digits.then(|| s.parse().ok())?
    };
    let minutes = number(minutes)?;
    match rest.split_once(':') {
        Some((seconds, part)) if part.contains('.') => {
            Some(minutes * 3600. + number(seconds)? * 60. + number(part)?)
        }
        Some((seconds, part)) => {
            Some(minutes * 60. + number(seconds)? + number(&format!("0.{part}"))?)
        }
        None => Some(minutes * 60. + number(rest)?),
    }
}

/// Some files also time every word, as in `<00:12.30>word`.
fn without_word_times(line: &str) -> String {
    let mut text = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find('<') {
        let (before, tail) = rest.split_at(start);
        text.push_str(before);
        match tail[1..].split_once('>') {
            Some((tag, after)) if seconds(tag).is_some() => rest = after,
            _ => {
                text.push('<');
                rest = &tail[1..];
            }
        }
    }
    text.push_str(rest);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn lrc_times_repeats_offsets_and_word_tags() {
    let lyrics = Lyrics::parse(
        "\u{feff}[ar:Someone]\n[offset:+500]\n[00:12.50][01:02:50]Chorus\r\n[00:05.5]<00:05.50>Two <00:06.00>words\n[00:20]\nnot timed\n[01:00:01.5]Late <3",
    );
    let line = |at: f64, text: &str| (at, text.to_owned());
    assert!(lyrics.synced);
    assert_eq!(
        lyrics.lines,
        [
            line(5., "Two words"),
            line(12., "Chorus"),
            line(19.5, ""),
            line(62., "Chorus"),
            line(3601., "Late <3"),
        ]
    );
    assert_eq!(lyrics.line(4.9), None);
    assert_eq!(lyrics.line(5.), Some(0));
    assert_eq!(lyrics.line(61.9), Some(2));
    assert_eq!(lyrics.line(9999.), Some(4));
}

#[test]
fn text_without_times_stays_as_written() {
    let lyrics = Lyrics::parse("\n[Chorus]\nLa la\n\nLa [x2]\n");
    assert!(!lyrics.synced);
    let text: Vec<_> = lyrics.lines.iter().map(|(_, l)| l.as_str()).collect();
    assert_eq!(text, ["[Chorus]", "La la", "", "La [x2]"]);
    assert_eq!(lyrics.line(10.), None);
    assert!(Lyrics::parse(" \n\n").is_empty());
}
