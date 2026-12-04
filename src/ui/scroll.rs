//! Scrolling through the laid-out sidebar. One entry can occupy several lines.

use std::collections::HashMap;
use std::ops::Range;

/// A coordinator or one of its subagents, and its lines in the current layout.
/// The renderer borrows IDs from the snapshot. The viewport remembers its own
/// copy only when the layout changes.
#[derive(Clone)]
pub(super) struct EntryRows<K> {
    pub coordinator: K,
    pub subagent: Option<K>,
    pub lines: Range<usize>,
}

impl<K: AsRef<str>> EntryRows<K> {
    fn id(&self) -> (&str, Option<&str>) {
        (
            self.coordinator.as_ref(),
            self.subagent.as_ref().map(AsRef::as_ref),
        )
    }
}

impl EntryRows<&str> {
    fn to_owned(&self) -> EntryRows<String> {
        EntryRows {
            coordinator: self.coordinator.to_owned(),
            subagent: self.subagent.map(str::to_owned),
            lines: self.lines.clone(),
        }
    }
}

#[derive(Default, Clone)]
enum Follow {
    #[default]
    Selection,
    Reading,
    Bottom,
}

#[derive(Clone, Default)]
pub(super) struct ListViewport {
    entries: Vec<EntryRows<String>>,
    height: usize,
    offset: usize,
    follow: Follow,
}

impl ListViewport {
    fn bottom(&self) -> usize {
        self.entries
            .last()
            .map_or(0, |entry| entry.lines.end.saturating_sub(self.height))
    }

    pub fn hide(&mut self) {
        self.height = 0;
    }

    pub fn scroll_by(&mut self, lines: isize) {
        if self.height == 0 || lines == 0 {
            return;
        }
        let bottom = self.bottom();
        self.offset = self.offset.saturating_add_signed(lines).min(bottom);
        self.follow = if lines > 0 && self.offset == bottom {
            Follow::Bottom
        } else {
            Follow::Reading
        };
    }

    pub fn page_down(&mut self) {
        self.scroll_by(self.height as isize);
    }

    pub fn page_up(&mut self) {
        self.scroll_by(-(self.height as isize));
    }

    pub fn home(&mut self) {
        self.follow = Follow::Reading;
        self.offset = 0;
    }

    pub fn end(&mut self) {
        self.follow = Follow::Bottom;
        self.offset = self.bottom();
    }

    pub fn follow_selection(&mut self, key: &str) {
        self.follow = Follow::Selection;
        self.reveal(key);
    }

    fn reveal(&mut self, key: &str) {
        if self.height == 0 {
            return;
        }
        let mut group = self
            .entries
            .iter()
            .skip_while(|entry| entry.coordinator != key)
            .take_while(|entry| entry.coordinator == key);
        if let Some(first) = group.next() {
            let end = group.last().unwrap_or(first).lines.end;
            // Keep the entire group visible when it fits, otherwise show its title.
            let lowest = end.saturating_sub(self.height).min(first.lines.start);
            self.offset = self.offset.clamp(lowest, first.lines.start);
        }
    }

    /// Reconcile the previous reading position with new rows before drawing them.
    pub fn layout(
        &mut self,
        entries: &[EntryRows<&str>],
        height: usize,
        selected: Option<&str>,
    ) -> usize {
        if !self.has_layout(entries) {
            if matches!(self.follow, Follow::Reading) {
                self.offset = self.reading_offset(entries);
            }
            self.entries = entries.iter().map(EntryRows::to_owned).collect();
        }
        self.height = height;
        match self.follow {
            Follow::Bottom => self.offset = self.bottom(),
            Follow::Selection => {
                if let Some(key) = selected {
                    self.reveal(key);
                }
            }
            Follow::Reading => {}
        }
        self.offset = self.offset.min(self.bottom());
        self.offset
    }

    fn has_layout(&self, entries: &[EntryRows<&str>]) -> bool {
        self.entries.len() == entries.len()
            && self
                .entries
                .iter()
                .zip(entries)
                .all(|(old, new)| old.id() == new.id() && old.lines == new.lines)
    }

    fn reading_offset(&self, entries: &[EntryRows<&str>]) -> usize {
        let index = self
            .entries
            .partition_point(|entry| entry.lines.end <= self.offset);
        let Some(anchor) = self.entries.get(index) else {
            return self.offset;
        };
        if let Some(entry) = entries.iter().find(|entry| entry.id() == anchor.id()) {
            let within = self.offset - anchor.lines.start;
            return (entry.lines.start + within).min(entry.lines.end - 1);
        }

        self.neighbor_offset(index, entries).unwrap_or(self.offset)
    }

    /// On a tie, continue at the start of the following agent.
    fn neighbor_offset(&self, anchor: usize, entries: &[EntryRows<&str>]) -> Option<usize> {
        let surviving: HashMap<_, _> = entries
            .iter()
            .map(|entry| (entry.id(), &entry.lines))
            .collect();
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| Some((index, surviving.get(&entry.id())?)))
            .min_by_key(|(index, _)| (index.abs_diff(anchor), *index < anchor))
            .map(|(index, lines)| {
                if index < anchor {
                    lines.end - 1
                } else {
                    lines.start
                }
            })
    }
}
