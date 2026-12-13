//! Optional per-room voice chat link (manual Google Meet, issue #521).
//!
//! The game page does not host audio itself: a player creates a Google
//! Meet meeting in their browser and pastes its link here, where it is
//! pinned for the whole room. The link and the list of players currently
//! in voice are room state, deliberately separate from the live game
//! state (which is in-memory only and vanishes when a room empties).
//!
//! The store is in-memory only and is NOT persisted: a Meet link is a
//! per-session thing, and if the server restarts someone just pastes a
//! new one. A room's entry is dropped once it has no link and nobody in
//! voice, so the map only holds rooms with live voice state.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// A Google Meet link must start with this prefix.
const MEET_PREFIX: &str = "https://meet.google.com/";

/// The longest link we accept (a Meet link is ~30 chars; this is a
/// generous bound against abuse).
const MAX_LINK_LEN: usize = 256;

/// Per-room voice state.
#[derive(Clone, Debug, Default)]
pub struct VoiceState {
    /// The room's voice-chat link, if one has been set.
    pub link: Option<String>,
    /// Names of players currently in voice chat.
    pub in_voice: HashSet<String>,
}

/// In-memory store of per-room voice state, keyed by room name.
#[derive(Clone, Debug, Default)]
pub struct VoiceStore {
    rooms: Arc<Mutex<HashMap<String, VoiceState>>>,
}

/// The voice state to broadcast, as plain owned values.
pub type VoiceSnapshot = (Option<String>, Vec<String>);

impl VoiceStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Current voice state for a room: the link and the sorted list of
    /// players in voice.
    pub fn get_state(&self, room: &str) -> VoiceSnapshot {
        let rooms = self.rooms.lock().unwrap();
        match rooms.get(room) {
            Some(state) => (state.link.clone(), sorted_in_voice(state)),
            None => (None, vec![]),
        }
    }

    /// Set a room's voice-chat link. The link must be a Google Meet link.
    /// Returns the new state to broadcast.
    pub fn set_link(&self, room: &str, link: String) -> Result<VoiceSnapshot, String> {
        let link = link.trim().to_owned();
        if link.len() > MAX_LINK_LEN || !link.starts_with(MEET_PREFIX) {
            return Err(
                "Voice link must be a Google Meet link (https://meet.google.com/...)".to_owned(),
            );
        }
        let mut rooms = self.rooms.lock().unwrap();
        let state = rooms.entry(room.to_owned()).or_default();
        state.link = Some(link);
        Ok((state.link.clone(), sorted_in_voice(state)))
    }

    /// Clear a room's voice-chat link. This ends the voice session, so
    /// the in-voice list is cleared too. Returns the new state to
    /// broadcast.
    pub fn clear_link(&self, room: &str) -> VoiceSnapshot {
        let mut rooms = self.rooms.lock().unwrap();
        if let Some(state) = rooms.get_mut(room) {
            state.link = None;
            state.in_voice.clear();
        }
        prune(&mut rooms, room);
        match rooms.get(room) {
            Some(state) => (state.link.clone(), sorted_in_voice(state)),
            None => (None, vec![]),
        }
    }

    /// Mark a player as in or out of a room's voice chat. Only applies
    /// while the room has a link; without one there is nothing to join.
    /// Returns the new state to broadcast, or `None` when nothing
    /// changed.
    pub fn set_in_voice(&self, room: &str, name: &str, in_voice: bool) -> Option<VoiceSnapshot> {
        let mut rooms = self.rooms.lock().unwrap();
        let state = rooms.get_mut(room)?;
        state.link.as_ref()?;
        let changed = if in_voice {
            state.in_voice.insert(name.to_owned())
        } else {
            state.in_voice.remove(name)
        };
        if !changed {
            return None;
        }
        let snapshot = (state.link.clone(), sorted_in_voice(state));
        prune(&mut rooms, room);
        Some(snapshot)
    }
}

fn sorted_in_voice(state: &VoiceState) -> Vec<String> {
    let mut names: Vec<String> = state.in_voice.iter().cloned().collect();
    names.sort();
    names
}

/// Drop a room's entry once it has no link and nobody in voice.
fn prune(rooms: &mut HashMap<String, VoiceState>, room: &str) {
    let empty = match rooms.get(room) {
        Some(state) => state.link.is_none() && state.in_voice.is_empty(),
        None => false,
    };
    if empty {
        rooms.remove(room);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_and_get_link() {
        let store = VoiceStore::new();
        assert_eq!(store.get_state("room"), (None, vec![]));
        let state = store.set_link("room", "https://meet.google.com/abc-defg-hij".into());
        assert!(state.is_ok());
        assert_eq!(
            store.get_state("room"),
            (
                Some("https://meet.google.com/abc-defg-hij".to_owned()),
                vec![]
            )
        );
    }

    #[test]
    fn rejects_non_meet_links() {
        let store = VoiceStore::new();
        assert!(store
            .set_link("room", "https://zoom.us/j/123".into())
            .is_err());
        assert!(store.set_link("room", "not a link".into()).is_err());
        assert!(store.set_link("room", "".into()).is_err());
        assert_eq!(store.get_state("room"), (None, vec![]));
    }

    #[test]
    fn trims_whitespace_around_link() {
        let store = VoiceStore::new();
        let state = store
            .set_link("room", "  https://meet.google.com/abc-defg-hij  ".into())
            .unwrap();
        assert_eq!(
            state.0,
            Some("https://meet.google.com/abc-defg-hij".to_owned())
        );
    }

    #[test]
    fn in_voice_requires_a_link() {
        let store = VoiceStore::new();
        assert_eq!(store.set_in_voice("room", "Alice", true), None);
        store
            .set_link("room", "https://meet.google.com/abc-defg-hij".into())
            .unwrap();
        let state = store.set_in_voice("room", "Alice", true).unwrap();
        assert_eq!(state.1, vec!["Alice".to_owned()]);
        // Joining twice is a no-op.
        assert_eq!(store.set_in_voice("room", "Alice", true), None);
        // Names come back sorted.
        store.set_in_voice("room", "Bob", true).unwrap();
        let state = store.set_in_voice("room", "Zed", true).unwrap();
        assert_eq!(state.1, vec!["Alice", "Bob", "Zed"]);
        // Leaving clears the flag.
        let state = store.set_in_voice("room", "Bob", false).unwrap();
        assert_eq!(state.1, vec!["Alice", "Zed"]);
    }

    #[test]
    fn clear_link_ends_the_session() {
        let store = VoiceStore::new();
        store
            .set_link("room", "https://meet.google.com/abc-defg-hij".into())
            .unwrap();
        store.set_in_voice("room", "Alice", true).unwrap();
        let state = store.clear_link("room");
        assert_eq!(state, (None, vec![]));
        assert_eq!(store.get_state("room"), (None, vec![]));
    }

    #[test]
    fn rooms_are_independent() {
        let store = VoiceStore::new();
        store
            .set_link("room-a", "https://meet.google.com/abc-defg-hij".into())
            .unwrap();
        assert_eq!(store.get_state("room-b"), (None, vec![]));
    }
}
