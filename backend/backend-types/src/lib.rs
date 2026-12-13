use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use shengji_core::{game_state, interactive};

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
    /// Optional voice chat for the room (manual Google Meet, issue #521):
    /// the room's voice-chat link, if one is set, and the names of the
    /// players currently in voice chat. Broadcast on join and whenever
    /// the link or the in-voice list changes.
    Voice {
        link: Option<String>,
        in_voice: Vec<String>,
    },
}

/// zstd dictionary, compressed with zstd.
pub const ZSTD_ZSTD_DICT: &[u8] = include_bytes!("../dict.zstd");
