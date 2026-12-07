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
    /// Clear one period's winner-board pool in this room. Only that
    /// period's standings are reset; the champions wall is never cleared.
    ClearWinnerBoard {
        period: shengji_core::winner_board::PeriodKind,
    },
    /// Merge one player's board entry into another's (after a name change).
    /// `keep_name` survives; `merge_name` is folded into it and removed.
    MergeWinnerBoard {
        keep_name: String,
        merge_name: String,
    },
    /// Undo the most recent winner-board merge in this room
    /// (last-in-first-out). Only the latest merge can be undone.
    UndoWinnerBoardMerge,
    /// Settle the current session's winner-board points (manual
    /// "Settle tonight"). Awards 2/1/0 by each player's latest-known
    /// level; a no-op when nothing new has been played since the last
    /// settle.
    SettleWinnerBoard,
}

#[derive(Clone, Serialize)]
pub struct CardsBlob {
    pub cards: Vec<CardInfo>,
}
