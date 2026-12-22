//! Playback order for direct sources. The underlying list stays unchanged.
pub mod i18n;
mod palette;
pub use palette::{cover_palette, luminance};

#[derive(Default)]
pub struct Queue {
    order: Vec<usize>,
    cursor: Option<usize>,
    shuffled: bool,
    repeat: bool,
}

impl Queue {
    pub fn replace(&mut self, length: usize) {
        self.order = (0..length).collect();
        self.cursor = None;
        if self.shuffled {
            fastrand::shuffle(&mut self.order);
        }
    }

    pub fn extend(&mut self, length: usize) {
        let start = self.order.len();
        self.order.extend(start..length);
        if self.shuffled {
            fastrand::shuffle(&mut self.order[start..]);
        }
    }

    pub fn mode(&mut self, shuffle: bool, repeat: bool) {
        self.repeat = repeat;
        if shuffle == self.shuffled {
            return;
        }
        let current = self.current();
        self.shuffled = shuffle;
        self.replace(self.order.len());
        if let Some(index) = current {
            self.select(index);
        }
    }

    pub fn select(&mut self, index: usize) {
        if let Some(pos) = self.order.iter().position(|&n| n == index) {
            if self.shuffled {
                self.order.swap(0, pos);
                self.cursor = Some(0);
            } else {
                self.cursor = Some(pos);
            }
        }
    }

    pub fn current(&self) -> Option<usize> {
        self.cursor.map(|pos| self.order[pos])
    }

    /// Manual selection can wrap. Automatic playback wraps only on repeat.
    pub fn advance(&mut self, backwards: bool, manual: bool) -> Option<usize> {
        let n = self.order.len();
        if n == 0 {
            return None;
        }
        let pos = match self.cursor {
            None => 0,
            Some(i) if backwards => (i + n - 1) % n,
            Some(i) if i + 1 == n && !manual && !self.repeat => return None,
            Some(i) => (i + 1) % n,
        };
        self.cursor = Some(pos);
        self.current()
    }
}

pub fn clock(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_end_and_shuffle_keep_current() {
        let mut q = Queue::default();
        assert_eq!(q.advance(false, false), None);
        q.replace(5);
        q.select(4);
        assert_eq!(q.advance(false, false), None);
        q.mode(true, false);
        assert_eq!(q.current(), Some(4));
        let mut seen = vec![4];
        while let Some(i) = q.advance(false, false) {
            seen.push(i);
        }
        seen.sort();
        assert_eq!(seen, [0, 1, 2, 3, 4]);
        q.mode(false, true);
        q.select(4);
        assert_eq!(q.advance(false, false), Some(0));
        assert_eq!(q.advance(true, true), Some(4));
    }
    #[test]
    fn adding_pages_preserves_the_current_track() {
        let mut queue = Queue::default();
        queue.replace(200);
        queue.select(199);
        queue.extend(235);
        assert_eq!(queue.current(), Some(199));
        assert_eq!(queue.advance(false, false), Some(200));
        queue.mode(true, false);
        queue.extend(240);
        assert_eq!(queue.current(), Some(200));
    }

    #[test]
    fn time_over_one_hour() {
        assert_eq!(clock(59), "0:59");
        assert_eq!(clock(3661), "1:01:01");
    }
}
