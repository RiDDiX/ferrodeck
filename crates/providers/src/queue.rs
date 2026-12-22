//! The play queue that Subsonic servers keep for all devices of an account.
use super::*;
use crate::catalog::{item_id, optional_items, subsonic_track};

#[derive(Clone, Debug, Default)]
pub struct SharedQueue {
    pub tracks: Vec<Track>,
    pub index: usize,
    pub seconds: f64,
    /// When it was saved, in a form that sorts by time.
    pub changed: String,
}

impl Session {
    pub fn shares_queue(&self) -> bool {
        matches!(&*self.login, Login::Subsonic { .. })
    }

    /// Replaces the queue of the account. `index` is the current track.
    pub fn save_queue(&self, ids: &[String], index: usize, seconds: f64) -> Result<(), String> {
        const MOST: usize = 1000;
        if !self.shares_queue() || index >= ids.len() {
            return Ok(());
        }
        // Keep the part around the current track.
        let from = index
            .saturating_sub(MOST / 2)
            .min(ids.len().saturating_sub(MOST));
        let part = &ids[from..ids.len().min(from + MOST)];
        let position = ((seconds.max(0.) * 1e3) as u64).to_string();
        let mut args: Vec<_> = part.iter().map(|id| ("id", id.as_str())).collect();
        args.extend([("current", ids[index].as_str()), ("position", &position)]);
        self.subsonic_json("savePlayQueue", &args).map(drop)
    }

    pub fn load_queue(&self) -> Result<Option<SharedQueue>, String> {
        if !self.shares_queue() {
            return Ok(None);
        }
        let data = self.subsonic_limited("getPlayQueue", &[], 8 << 20)?;
        let queue = &data["playQueue"];
        let songs = optional_items(&queue["entry"])?;
        let tracks = songs
            .iter()
            .map(subsonic_track)
            .collect::<Result<Vec<_>, _>>()?;
        if tracks.is_empty() {
            return Ok(None);
        }
        let current = item_id(&queue["current"]).ok();
        Ok(Some(SharedQueue {
            index: tracks
                .iter()
                .position(|t| Some(&t.id) == current.as_ref())
                .unwrap_or(0),
            tracks,
            seconds: queue["position"].as_u64().unwrap_or(0) as f64 / 1e3,
            changed: queue["changed"].as_str().unwrap_or_default().into(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::mock;

    #[test]
    fn another_device_finds_the_track_and_the_position() {
        const JSON: &str = "application/json";
        const OK: &str = r#"{"subsonic-response":{"status":"ok"}}"#;
        let (base, worker) = mock(vec![
            (JSON, OK),
            (JSON, OK),
            (JSON, OK),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","playQueue":{"current":"2","position":61500,
                "changed":"2026-01-02T03:04:05Z","entry":[{"id":"1","title":"A"},{"id":"2","title":"B"}]}}}"#,
            ),
            (JSON, OK),
        ]);
        let session = crate::navidrome(&base, "sample").unwrap();
        session
            .save_queue(&["1".into(), "2".into()], 1, 61.5)
            .unwrap();
        let many: Vec<_> = (0..3000).map(|i| i.to_string()).collect();
        session.save_queue(&many, 2999, 0.).unwrap();
        let queue = session.load_queue().unwrap().unwrap();
        assert_eq!(
            (queue.index, queue.seconds, queue.tracks.len()),
            (1, 61.5, 2)
        );
        assert!(session.load_queue().unwrap().is_none());
        let requests = worker.join().unwrap();
        assert!(requests[1].contains("id=1&id=2&current=2&position=61500"));
        assert!(requests[2].contains("id=2000&") && !requests[2].contains("id=1999&"));
    }
}
