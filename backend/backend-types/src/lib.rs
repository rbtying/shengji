use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use shengji_core::{game_state, interactive, winner_board::RoomWinnerBoard};

pub mod wasm_rpc;

#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub enum GameMessage {
    State {
        state: game_state::GameState,
    },
    Message {
        from: String,
        message: String,
    },
    Broadcast {
        data: interactive::BroadcastMessage,
        message: String,
    },
    Beep {
        target: String,
    },
    ReadyCheck {
        from: String,
    },
    Error(String),
    Header {
        messages: Vec<String>,
    },
    Kicked {
        target: String,
    },
    WinnerBoard {
        board: RoomWinnerBoard,
    },
}

/// zstd dictionary, compressed with zstd.
pub const ZSTD_ZSTD_DICT: &[u8] = include_bytes!("../dict.zstd");
