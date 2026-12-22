//! Playback order for direct sources. The underlying list stays unchanged.
pub mod i18n;
mod lyrics;
mod palette;
pub use lyrics::Lyrics;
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

    /// Make room for new entries at this position of the list. They play next or last.
    pub fn insert(&mut self, at: usize, count: usize, next: bool) {
        for index in self.order.iter_mut().filter(|index| **index >= at) {
            *index += count;
        }
        let pos = match self.cursor {
            Some(cursor) if next => cursor + 1,
            None if next => 0,
            _ => self.order.len(),
        };
        self.order.splice(pos..pos, at..at + count);
    }

    /// Returns true for the current entry. Its successor comes next then.
    pub fn remove(&mut self, index: usize) -> bool {
        let Some(pos) = self.order.iter().position(|&n| n == index) else {
            return false;
        };
        self.order.remove(pos);
        for other in self.order.iter_mut().filter(|other| **other > index) {
            *other -= 1;
        }
        let current = self.cursor == Some(pos);
        if self.cursor.is_some_and(|cursor| pos <= cursor) {
            self.cursor = self.cursor.and_then(|cursor| cursor.checked_sub(1));
        }
        current
    }

    /// Follow an entry that moved within the list. A shuffled order stays as it is.
    pub fn relocate(&mut self, from: usize, to: usize) {
        for index in &mut self.order {
            *index = match *index {
                n if n == from => to,
                n if from < n && n <= to => n - 1,
                n if to <= n && n < from => n + 1,
                n => n,
            };
        }
        if !self.shuffled {
            self.cursor = self.current();
            self.order.sort_unstable();
        }
    }

    fn target(&self, backwards: bool, manual: bool) -> Option<usize> {
        let n = self.order.len();
        if n == 0 {
            return None;
        }
        Some(match self.cursor {
            None => 0,
            Some(i) if backwards => (i + n - 1) % n,
            Some(i) if i + 1 == n && !manual && !self.repeat => return None,
            Some(i) => (i + 1) % n,
        })
    }

    /// The entry that follows on its own when the current one ends.
    pub fn next(&self) -> Option<usize> {
        self.target(false, false).map(|pos| self.order[pos])
    }

    /// Manual selection can wrap. Automatic playback wraps only on repeat.
    pub fn advance(&mut self, backwards: bool, manual: bool) -> Option<usize> {
        self.cursor = Some(self.target(backwards, manual)?);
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
    fn edits_keep_the_current_track_and_the_play_order() {
        let mut names: Vec<char> = "abcde".chars().collect();
        let mut queue = Queue::default();
        queue.replace(5);
        queue.select(1);
        names.insert(2, 'x');
        queue.insert(2, 1, true);
        names.push('y');
        queue.insert(6, 1, false);
        assert_eq!(names[queue.current().unwrap()], 'b');
        assert_eq!(names[queue.next().unwrap()], 'x');
        names.rotate_left(1); // a moves to the end
        queue.relocate(0, 6);
        assert_eq!(names[queue.current().unwrap()], 'b');
        names.remove(0);
        assert!(queue.remove(0));
        assert_eq!(names[queue.next().unwrap()], 'x');
        let mut played = vec![];
        while let Some(i) = queue.advance(false, false) {
            played.push(names[i]);
        }
        assert_eq!(played.iter().collect::<String>(), "xcdeya");
        assert!(!queue.remove(0));
        assert_eq!(names.remove(0), 'x');
        assert_eq!(names[queue.current().unwrap()], 'a');
    }

    #[test]
    fn edits_in_a_shuffled_queue_reach_every_track_once() {
        for _ in 0..50 {
            let mut names: Vec<u32> = (0..20).collect();
            let mut queue = Queue::default();
            queue.mode(true, false);
            queue.replace(20);
            queue.select(7);
            names.insert(8, 100);
            queue.insert(8, 1, true);
            assert_eq!(names[queue.next().unwrap()], 100);
            let moved = names.remove(3);
            names.insert(15, moved);
            queue.relocate(3, 15);
            names.remove(4);
            assert!(!queue.remove(4));
            assert_eq!(names[queue.current().unwrap()], 7);
            let mut seen = vec![7];
            while let Some(i) = queue.advance(false, false) {
                seen.push(names[i]);
            }
            seen.sort();
            names.sort();
            assert_eq!(seen, names);
        }
    }

    #[test]
    fn time_over_one_hour() {
        assert_eq!(clock(59), "0:59");
        assert_eq!(clock(3661), "1:01:01");
    }
}
