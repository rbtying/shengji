use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use shengji_core::interactive::Action;
use shengji_mechanics::types::{CardInfo, PlayerID};
use shengji_types::GameMessage;
use storage::State;

#[derive(Serialize, Deserialize, Clone)]
pub struct VersionedGame {
    pub(crate) room_name: Vec<u8>,
    pub(crate) game: shengji_core::game_state::GameState,
    pub(crate) associated_websockets: HashMap<PlayerID, Vec<usize>>,
    pub(crate) monotonic_id: u64,
}

impl State for VersionedGame {
    type Message = GameMessage;

    fn version(&self) -> u64 {
        self.monotonic_id
    }

    fn key(&self) -> &[u8] {
        &self.room_name
    }

    fn new_from_key(key: Vec<u8>) -> Self {
        VersionedGame {
            room_name: key,
            game: shengji_core::game_state::GameState::Initialize(
                shengji_core::game_state::initialize_phase::InitializePhase::new(),
            ),
            associated_websockets: HashMap::new(),
            monotonic_id: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JoinRoom {
    pub(crate) room_name: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) disable_compression: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum UserMessage {
    Message(String),
    Action(Action),
    Kick(PlayerID),
    Beep,
    ReadyCheck,
    Ready,
    /// Set this room's voice-chat link (a Google Meet link, pasted by a
    /// player). Anyone may set it; it is pinned for the whole room.
    SetVoiceLink {
        link: String,
    },
    /// Clear this room's voice-chat link (ends the voice session).
    ClearVoiceLink,
    /// Mark the sender as in or out of the room's voice chat.
    SetInVoice {
        in_voice: bool,
    },
}

#[derive(Clone, Serialize)]
pub struct CardsBlob {
    pub cards: Vec<CardInfo>,
}
