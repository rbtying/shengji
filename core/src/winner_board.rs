//! Winner board (room leaderboard) types and tier scoring.
//!
//! The board is a per-room historical record scored by NIGHT (session),
//! not by game: each settled night awards tier points by final level,
//! and a player's win rate is first-place nights over nights played. It is deliberately kept separate from
//! the live `GameState`: the board outlives individual games, empty rooms,
//! and server restarts, while game state is in-memory only.
//!
//! This module is pure logic: no I/O, no backend dependencies. The backend
//! owns persistence (see `backend/src/winner_board.rs`); the frontend only
//! renders what the server sends.

use std::collections::{HashMap, VecDeque};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use shengji_mechanics::types::{Card, Number, PlayerID, Rank};

use crate::settings::GameMode;

/// Maximum number of recent games kept per room board.
pub const MAX_RECENT_GAMES: usize = 20;

/// Maximum number of merge records kept per room board. Merges are rare
/// (manual, human-initiated); the cap only bounds file growth.
pub const MAX_MERGE_RECORDS: usize = 20;

fn default_version() -> u32 {
    3
}

/// Maximum number of champions kept on the wall. One month (12) + one
/// quarter (4) + one year (1) champion per year = 17 per year, so 200
/// covers more than a decade of play.
pub const MAX_CHAMPIONS: usize = 200;

/// Maximum nightly session records kept per room board. At a few nights
/// a week this covers several years; the 12-month matrix only needs the
/// current year, and champions persist beyond the cap.
pub const MAX_SESSIONS: usize = 500;

/// The kind of a calendar period: a month, a quarter, or a year.
/// Ordered smallest to largest so a "bigger" trophy can be picked with a
/// plain comparison.
#[derive(
    Debug,
    Clone,
    Copy,
    Serialize,
    Deserialize,
    JsonSchema,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
)]
pub enum PeriodKind {
    #[default]
    Month,
    Quarter,
    Year,
}

/// A calendar period: a month (`index` 1–12), a quarter (`index` 1–4), or
/// a year (`index` 0).
#[derive(
    Debug,
    Clone,
    Copy,
    Serialize,
    Deserialize,
    JsonSchema,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
)]
#[serde(default)]
pub struct Period {
    pub kind: PeriodKind,
    pub year: i32,
    pub index: u32,
}

impl Period {
    pub fn month(year: i32, month: u32) -> Self {
        Period {
            kind: PeriodKind::Month,
            year,
            index: month,
        }
    }

    pub fn quarter(year: i32, quarter: u32) -> Self {
        Period {
            kind: PeriodKind::Quarter,
            year,
            index: quarter,
        }
    }

    pub fn year(year: i32) -> Self {
        Period {
            kind: PeriodKind::Year,
            year,
            index: 0,
        }
    }

    /// English label: "Dec 2026", "Q4 2026", "2026".
    pub fn label(&self) -> String {
        match self.kind {
            PeriodKind::Month => {
                const MONTHS: [&str; 12] = [
                    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov",
                    "Dec",
                ];
                let name = MONTHS
                    .get(self.index.saturating_sub(1) as usize)
                    .copied()
                    .unwrap_or("?");
                format!("{name} {}", self.year)
            }
            PeriodKind::Quarter => format!("Q{} {}", self.index, self.year),
            PeriodKind::Year => format!("{}", self.year),
        }
    }

    /// The month, quarter, and year periods containing a Unix timestamp
    /// (seconds). Period boundaries use UTC, which is the server's local
    /// time in the Docker deployment (see the plan, section 10).
    pub fn containing(unix_secs: u64) -> (Period, Period, Period) {
        let (year, month, _) = civil_from_unix_secs(unix_secs);
        let quarter = (month - 1) / 3 + 1;
        (
            Period::month(year, month),
            Period::quarter(year, quarter),
            Period::year(year),
        )
    }

    /// Whether a game played in month `game_period` falls inside this
    /// period (used to filter the shared recent-games list).
    pub fn contains_game(&self, game_period: Period) -> bool {
        match self.kind {
            PeriodKind::Month => *self == game_period,
            PeriodKind::Quarter => {
                game_period.kind == PeriodKind::Month
                    && game_period.year == self.year
                    && (game_period.index - 1) / 3 + 1 == self.index
            }
            PeriodKind::Year => {
                game_period.kind == PeriodKind::Month && game_period.year == self.year
            }
        }
    }
}

/// (year, month, day) in UTC for a Unix timestamp, via the civil-from-days
/// algorithm (Howard Hinnant). No date library is available in this crate.
fn civil_from_unix_secs(unix_secs: u64) -> (i32, u32, u32) {
    civil_from_days((unix_secs / 86_400) as i64)
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y } as i32, m, d)
}

/// One period's standings, derived by summing the nightly session
/// records that fall in the period. The board holds three of these
/// (month, quarter, year); they are recomputed from `sessions`, which
/// is the single source of truth, so month/quarter/year always agree.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PeriodPool {
    pub period: Period,
    pub players: HashMap<String, PlayerBoardStats>,
    /// Settled nights (sessions) in this period. Named `games` for
    /// file-format compatibility with version 1 boards.
    pub games: u64,
}

impl PeriodPool {
    pub fn new(period: Period) -> Self {
        PeriodPool {
            period,
            players: HashMap::new(),
            games: 0,
        }
    }

    /// Whether anyone has played in this period yet.
    pub fn is_empty(&self) -> bool {
        self.games == 0
    }
}

/// One crowned champion, kept forever on the champions wall. Period
/// points reset (monthly, quarterly, yearly), but champions are the
/// permanent record: the yearly reset clears the pools, never the wall.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Champion {
    pub period: Period,
    pub name: String,
    pub points: i32,
    /// First-place nights in the period (version 1 files called this
    /// `wins`, counting per-game wins).
    #[serde(alias = "wins")]
    pub firsts: u32,
    /// Nights participated in the period (version 1: `games`).
    #[serde(alias = "games")]
    pub nights: u32,
    pub crowned_at: u64,
}

/// The winner board for one room, keyed by room name.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(default)]
pub struct RoomWinnerBoard {
    /// File format version. Start at 1; bump when the shape changes.
    #[serde(default = "default_version")]
    pub version: u32,
    /// 16-character room name; the same key used to join the room.
    pub room_name: String,
    /// This month's standings. Reset when a new month starts (the
    /// outgoing month's champion is crowned first).
    pub month: PeriodPool,
    /// This quarter's standings. Reset when a new quarter starts.
    pub quarter: PeriodPool,
    /// This year's standings. Reset when a new year starts, together
    /// with the month and quarter pools: the yearly reset clears all
    /// three pools, and nothing carries into the next year.
    pub year: PeriodPool,
    /// Details of the most recent games, oldest first, capped at
    /// [`MAX_RECENT_GAMES`]. Shared across periods; each entry is tagged
    /// with the month it was played in, so the frontend can filter by
    /// period.
    pub recent_games: VecDeque<GameBoardEntry>,
    /// Champions wall, oldest first, capped at [`MAX_CHAMPIONS`]. The
    /// only permanent record: period points reset, champions do not.
    pub champions: Vec<Champion>,
    /// Merge history, oldest first, capped at [`MAX_MERGE_RECORDS`]. The
    /// last entry is the most recent merge and the only one that can be
    /// undone (last-in-first-out); older entries are records only.
    pub merges: Vec<MergeRecord>,
    /// Unix timestamp (seconds) of the last update.
    pub updated_at: u64,
    /// Nightly session records, oldest first: the single source of
    /// truth from which the month/quarter/year pools are derived.
    /// Capped at [`MAX_SESSIONS`]; champions are the permanent record
    /// once old sessions scroll off.
    pub sessions: Vec<SessionRecord>,
    /// Mode of the current unsettled session ("Tractor" /
    /// "FindingFriends"), from its most recent finished game.
    pub pending_mode: String,
    /// Players who finished at least one game in the current unsettled
    /// session.
    pub pending_players: Vec<String>,
    /// Winners of the most recent Tractor game in the current unsettled
    /// session (Tractor sessions settle 1/0 on the final game's teams).
    pub pending_winners: Vec<String>,
    /// Latest-known level (rank number from [`rank_level`]: 2..14, 15
    /// for NoTrump) per player, from the most recent finished game they
    /// played in this room. Session settlement tiers on these levels: a
    /// player who left early keeps the level of their last game, and a
    /// player who never finished a game has no entry and is excluded
    /// from settlement. Persists with the board file across restarts.
    pub latest_levels: HashMap<String, i8>,
    /// Unix timestamp (seconds) of the last finished game recorded in
    /// this room (0 when no game has been recorded yet).
    pub last_game_at: u64,
    /// Unix timestamp (seconds) of the last session settlement
    /// (0 = never settled).
    pub last_settle_at: u64,
    /// Long-term per-player history, accumulated per finished game
    ///. Reference only, like NBA
    /// career stats: it never affects points or champions, and it is
    /// never reset by month/quarter/year rollover or by clearing a
    /// period. Keyed by player name, like everything else on the board.
    pub player_history: HashMap<String, PlayerHistoryStats>,
}

impl Default for RoomWinnerBoard {
    fn default() -> Self {
        RoomWinnerBoard {
            version: 3,
            room_name: String::new(),
            month: PeriodPool::default(),
            quarter: PeriodPool::default(),
            year: PeriodPool::default(),
            recent_games: VecDeque::new(),
            champions: Vec::new(),
            merges: Vec::new(),
            sessions: Vec::new(),
            pending_mode: String::new(),
            pending_players: Vec::new(),
            pending_winners: Vec::new(),
            updated_at: 0,
            latest_levels: HashMap::new(),
            last_game_at: 0,
            last_settle_at: 0,
            player_history: HashMap::new(),
        }
    }
}

impl RoomWinnerBoard {
    /// A board for the periods containing `now` (Unix seconds, UTC).
    pub fn new(room_name: String, now: u64) -> Self {
        let (month, quarter, year) = Period::containing(now);
        RoomWinnerBoard {
            room_name,
            month: PeriodPool::new(month),
            quarter: PeriodPool::new(quarter),
            year: PeriodPool::new(year),
            ..RoomWinnerBoard::default()
        }
    }
}

/// Cumulative stats for one player on a room board.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PlayerBoardStats {
    pub name: String,
    /// Legacy per-game counts (version 1). No longer accumulated;
    /// kept so old files and merge snapshots still parse.
    pub games: u32,
    pub wins: u32,
    /// Nights (settled sessions) participated in this period.
    pub nights: u32,
    /// Nights finished in first place (highest final level, ties
    /// included; Tractor: on the final game's winning team).
    pub firsts: u32,
    /// Accumulated session tier points.
    pub points: i32,
    /// The `game_index` of the last game this player played in.
    pub last_played_game: u64,
}

/// Long-term cumulative stats for one player, accumulated per finished
/// game (a night is a session of many games) since
/// 2026-12-12, when server-side tracking started. There is no data
/// from before that date. Reference only: never affects session
/// points or champions, and never resets at period boundaries.
/// Attacking numbers derive as total minus defending.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PlayerHistoryStats {
    pub name: String,
    pub games: u64,
    pub wins: u64,
    pub games_defending: u64,
    pub wins_defending: u64,
    pub games_landlord: u64,
    pub wins_landlord: u64,
    /// Total levels advanced across all recorded games.
    pub ranks_up: u64,
}

impl PlayerHistoryStats {
    /// Fold one finished game into the totals. Mirrors the browser's
    /// local Game Win Statistics counting exactly.
    pub fn record_game(
        &mut self,
        won: bool,
        is_defending: bool,
        is_landlord: bool,
        ranks_up: usize,
    ) {
        self.games += 1;
        if won {
            self.wins += 1;
        }
        if is_defending {
            self.games_defending += 1;
            if won {
                self.wins_defending += 1;
            }
            if is_landlord {
                self.games_landlord += 1;
                if won {
                    self.wins_landlord += 1;
                }
            }
        }
        self.ranks_up += ranks_up as u64;
    }

    /// Add another entry's totals into this one (merge).
    pub fn add(&mut self, other: &PlayerHistoryStats) {
        self.games += other.games;
        self.wins += other.wins;
        self.games_defending += other.games_defending;
        self.wins_defending += other.wins_defending;
        self.games_landlord += other.games_landlord;
        self.wins_landlord += other.wins_landlord;
        self.ranks_up += other.ranks_up;
    }

    /// Subtract a previously merged entry's totals (undo merge),
    /// saturating at zero so inconsistent data cannot underflow.
    pub fn subtract(&mut self, other: &PlayerHistoryStats) {
        self.games = self.games.saturating_sub(other.games);
        self.wins = self.wins.saturating_sub(other.wins);
        self.games_defending = self.games_defending.saturating_sub(other.games_defending);
        self.wins_defending = self.wins_defending.saturating_sub(other.wins_defending);
        self.games_landlord = self.games_landlord.saturating_sub(other.games_landlord);
        self.wins_landlord = self.wins_landlord.saturating_sub(other.wins_landlord);
        self.ranks_up = self.ranks_up.saturating_sub(other.ranks_up);
    }

    pub fn is_empty(&self) -> bool {
        self.games == 0
    }
}

/// One player's stats in each of the three current pools, as they were
/// just before a merge. Stored per merge so undo can restore every pool.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default)]
pub struct MergePoolSnapshot {
    pub month: PlayerBoardStats,
    pub quarter: PlayerBoardStats,
    pub year: PlayerBoardStats,
}

/// One manual merge of two board entries (after a name change), kept so
/// the most recent merge can be undone.
///
/// Undo is subtractive, not a full restore: in each pool, the kept entry
/// has the merged contribution subtracted (so games played after the
/// merge are kept), the merged-away entry is re-inserted from
/// `merge_before`, and the recent games listed in `affected_games` are
/// restored from their pre-merge snapshots. Undo is only ever offered
/// for the last record in `RoomWinnerBoard::merges` (last-in-first-out).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default)]
pub struct MergeRecord {
    /// Name that survived the merge.
    pub keep_name: String,
    /// Name that was folded into `keep_name` and removed.
    pub merge_name: String,
    /// `keep_name`'s per-pool stats just before the merge.
    pub keep_before: MergePoolSnapshot,
    /// `merge_name`'s per-pool stats just before the merge. A pool the
    /// merged-away player never played in holds a default (zero-game)
    /// entry.
    pub merge_before: MergePoolSnapshot,
    /// Pre-merge snapshots of the recent games whose details were renamed
    /// by this merge (full entries, so undo can restore them exactly).
    /// Games played after the merge are not listed here and are untouched
    /// by undo.
    pub affected_games: Vec<GameBoardEntry>,
    /// Pre-merge snapshots of the session records this merge renamed,
    /// so undo can restore them exactly.
    pub affected_sessions: Vec<SessionRecord>,
    /// Indices of champion entries renamed by this merge.
    pub affected_champions: Vec<usize>,
    /// `keep_name`'s long-term history just before the merge.
    pub keep_history_before: PlayerHistoryStats,
    /// `merge_name`'s long-term history just before the merge (the
    /// contribution undo subtracts back out). Default (empty) for
    /// merges recorded before history tracking existed.
    pub merge_history_before: PlayerHistoryStats,
    /// Unix timestamp (seconds) when the merge happened.
    pub merged_at: u64,
    /// The month the merge happened in. Undo skips any pool that has
    /// rolled over since (its contribution was crowned or discarded with
    /// the reset), and only undoes pools still in that period.
    pub merged_in: Period,
}

/// One settled night (session): the unit of scoring. Aggregates for
/// month/quarter/year are derived by summing these.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default)]
pub struct SessionRecord {
    /// The month the session was played in (quarter/year derive).
    pub period: Period,
    /// "Tractor" or "FindingFriends".
    pub mode: String,
    /// Unix timestamp (seconds) when the session was settled.
    pub settled_at: u64,
    pub entries: Vec<SessionPlayer>,
}

/// One player's result within a settled night.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default)]
pub struct SessionPlayer {
    pub name: String,
    /// Tier points earned that night (Finding Friends anchor 2/1/0;
    /// Tractor 1/0).
    pub points: i8,
    /// Finished first that night (highest final level, ties included;
    /// Tractor: winning team of the final game).
    pub first: bool,
    /// Final level number (see [`rank_level`]), when known.
    pub level: Option<i8>,
}

/// One settled game, as shown in the board's recent-games detail.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default)]
pub struct GameBoardEntry {
    /// The room's n-th recorded game in the current year, starting at 1.
    /// The counter resets with the yearly reset.
    pub game_index: u64,
    /// The month this game was played in (used to filter recent games by
    /// period; quarter and year membership derive from it).
    pub period: Period,
    /// "Tractor" or "FindingFriends".
    pub mode: String,
    /// Whether the landlord team won.
    pub landlord_won: bool,
    /// Whether the game was ended early (`EndGameEarly`).
    pub ended_early: bool,
    /// Per-player results for this game.
    pub per_player: Vec<PlayerGameBoard>,
    /// Unix timestamp (seconds) when the game finished.
    pub finished_at: u64,
}

/// One player's result within a single settled game.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PlayerGameBoard {
    pub name: String,
    /// Trick points this player collected this game (5 = 5, 10/K = 10).
    pub points_collected: isize,
    /// Tier points earned this game: Tractor 1/0 (1 each on a tie).
    /// Finding Friends awards 0 per game — its points come from the
    /// session settlement (see [`session_tier_points`]).
    pub tier_points: i8,
    /// Whether this player's team won.
    pub won: bool,
    pub is_landlord: bool,
}

/// Sum the trick points each player collected this game.
///
/// `points` maps each player to the cards in the tricks they won. Kitty
/// points are already included: `finish_trick` folds the kitty (times its
/// multiplier) into the last trick winner's points when the hands run out.
pub fn points_collected(points: &HashMap<PlayerID, Vec<Card>>) -> HashMap<PlayerID, isize> {
    points
        .iter()
        .map(|(id, cards)| {
            (
                *id,
                cards.iter().flat_map(|c| c.points()).sum::<usize>() as isize,
            )
        })
        .collect()
}

/// Compute the tier points each player earned for one finished game.
///
/// `scores` is `(player, trick points collected, team won)` per player.
/// `landlord_delta` / `non_landlord_delta` are the level bumps from
/// `compute_level_deltas`; both zero means the game ended in the "deadzone"
/// (neither side leveled up), which counts as a tie in Tractor mode.
///
/// - Finding Friends: 0 for everyone, every game. Its points are awarded
///   once per session (one evening/day of play) by the final levels, via
///   [`session_tier_points`]; per-game trick points do not count.
/// - Tractor: the winning team scores 1 each, the losing team 0; on a tie
///   everybody scores 1.
pub fn compute_tier_points(
    game_mode: &GameMode,
    scores: &[(PlayerID, isize, bool)],
    landlord_delta: usize,
    non_landlord_delta: usize,
) -> HashMap<PlayerID, i8> {
    match game_mode {
        GameMode::Tractor => {
            let tie = landlord_delta == 0 && non_landlord_delta == 0;
            scores
                .iter()
                .map(|(id, _, won)| (*id, if tie || *won { 1 } else { 0 }))
                .collect()
        }
        GameMode::FindingFriends { .. } => scores.iter().map(|(id, _, _)| (*id, 0)).collect(),
    }
}

/// A rank as a level number: 2..14, with J = 11, Q = 12, K = 13, A = 14.
/// `Number::as_u32` cannot be used here: it maps Ace to 1 (the card-face
/// value), but as a level Ace is the highest number rank.
///
/// `NoTrump` is above Ace (it is Ace's successor), so it maps to 15. A
/// player's level only reaches NoTrump when the room's max rank is
/// NoTrump (the default); from Ace the next step is NoTrump, and past
/// NoTrump the level wraps back to 2 with the metalevel + 1. Settlement
/// needs no special case for Ace: the anchor method just takes the
/// highest level present, and several players at Ace all score 2.
/// (The NoTrump wrap is a known limitation: see `new_rank` in
/// `PlayerGameFinishedResult` — a wrapped 2 reads as a plain 2.)
pub fn rank_level(rank: Rank) -> isize {
    match rank {
        Rank::Number(Number::Two) => 2,
        Rank::Number(Number::Three) => 3,
        Rank::Number(Number::Four) => 4,
        Rank::Number(Number::Five) => 5,
        Rank::Number(Number::Six) => 6,
        Rank::Number(Number::Seven) => 7,
        Rank::Number(Number::Eight) => 8,
        Rank::Number(Number::Nine) => 9,
        Rank::Number(Number::Ten) => 10,
        Rank::Number(Number::Jack) => 11,
        Rank::Number(Number::Queen) => 12,
        Rank::Number(Number::King) => 13,
        Rank::Number(Number::Ace) => 14,
        Rank::NoTrump => 15,
    }
}

/// Tier points for one finished session (one evening/day of play) from
/// each player's final level.
///
/// Three anchors: the highest level scores 2, the lowest scores 0, the
/// median level scores 1. Anyone else takes the tier of the nearest
/// anchor; when two anchors are equally near, the higher tier wins. The
/// median is the middle value for an odd player count, and the average of
/// the two middle values (possibly x.5) for an even count. Distances are
/// compared doubled, so a fractional median stays exact.
///
/// - All levels tied: everybody scores 1.
/// - A player exactly at the max scores 2, exactly at the min scores 0,
///   exactly at the median scores 1 — even when two anchors coincide
///   (e.g. the median equals the max), the extreme anchor wins.
/// - The middle tier may be empty: a two-tier outcome (only 2s and 0s)
///   is fine, e.g. half the players at one level and half at another.
///
/// Worked example (accepted by the group): levels `[5, 5, 6, 8, 8, 8, 8,
/// 9]` tier as 9 -> 2, the 8s -> 1, 6 and the 5s -> 0 — the median is
/// exactly 8, so the 8s take the middle tier.
pub fn session_tier_points(levels: &[(String, isize)]) -> HashMap<String, i8> {
    let mut out = HashMap::new();
    if levels.is_empty() {
        return out;
    }
    let mut values: Vec<isize> = levels.iter().map(|(_, l)| *l).collect();
    values.sort_unstable();
    let lo = values[0];
    let hi = *values.last().unwrap();
    if lo == hi {
        for (name, _) in levels {
            out.insert(name.clone(), 1);
        }
        return out;
    }
    // Twice the median: the middle value doubled (odd count), or the sum
    // of the two middle values (even count, median may be x.5).
    let n = values.len();
    let two_mid = if n % 2 == 1 {
        2 * values[n / 2]
    } else {
        values[n / 2 - 1] + values[n / 2]
    };
    for (name, level) in levels {
        let tier = if *level == hi {
            2
        } else if *level == lo {
            0
        } else if 2 * *level == two_mid {
            1
        } else {
            // Distances to the anchors, doubled so the (possibly
            // fractional) median stays exact. Ties go to the higher tier.
            let d_hi = 2 * (hi - *level);
            let d_mid = (2 * *level - two_mid).abs();
            let d_lo = 2 * (*level - lo);
            let nearest = d_hi.min(d_mid).min(d_lo);
            if nearest == d_hi {
                2
            } else if nearest == d_mid {
                1
            } else {
                0
            }
        };
        out.insert(name.clone(), tier);
    }
    out
}

/// The champion(s) of a pool: every player tied at the highest total
/// points (co-champions), sorted by name. Empty when the pool is empty
/// (a period nobody played in has no champion).
pub fn pick_champions(players: &HashMap<String, PlayerBoardStats>) -> Vec<PlayerBoardStats> {
    let Some(max_points) = players.values().map(|p| p.points).max() else {
        return Vec::new();
    };
    let mut winners: Vec<PlayerBoardStats> = players
        .values()
        .filter(|p| p.points == max_points)
        .cloned()
        .collect();
    winners.sort_by(|a, b| a.name.cmp(&b.name));
    winners
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(levels: &[(&str, isize)]) -> HashMap<String, i8> {
        session_tier_points(
            &levels
                .iter()
                .map(|(n, l)| (n.to_string(), *l))
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn session_user_accepted_example() {
        // Levels [5, 5, 6, 8, 8, 8, 8, 9]: the median is exactly 8, so
        // 9 scores 2, the 8s score 1, 6 and the 5s score 0.
        let tiers = settle(&[
            ("A", 5),
            ("B", 5),
            ("C", 6),
            ("D", 8),
            ("E", 8),
            ("F", 8),
            ("G", 8),
            ("H", 9),
        ]);
        assert_eq!(tiers["H"], 2);
        for n in ["D", "E", "F", "G"] {
            assert_eq!(tiers[n], 1);
        }
        assert_eq!(tiers["C"], 0);
        assert_eq!(tiers["A"], 0);
        assert_eq!(tiers["B"], 0);
    }

    #[test]
    fn session_half_and_half_is_two_tiers() {
        // Half the players at one level, half at another: only 2s and
        // 0s, no middle tier — and that is fine.
        let tiers = settle(&[("A", 8), ("B", 8), ("C", 8), ("D", 5), ("E", 5), ("F", 5)]);
        assert_eq!(tiers["A"], 2);
        assert_eq!(tiers["B"], 2);
        assert_eq!(tiers["C"], 2);
        assert_eq!(tiers["D"], 0);
        assert_eq!(tiers["E"], 0);
        assert_eq!(tiers["F"], 0);
    }

    #[test]
    fn session_all_tied_scores_one_each() {
        let tiers = settle(&[("A", 7), ("B", 7), ("C", 7), ("D", 7)]);
        assert!(tiers.values().all(|t| *t == 1));
    }

    #[test]
    fn session_even_count_fractional_median() {
        // Levels [5, 7, 9, 11]: the median is 8, the average of the two
        // middle values.
        let tiers = settle(&[("A", 5), ("B", 7), ("C", 9), ("D", 11)]);
        assert_eq!(tiers["D"], 2);
        assert_eq!(tiers["C"], 1);
        assert_eq!(tiers["B"], 1);
        assert_eq!(tiers["A"], 0);
    }

    #[test]
    fn session_fractional_median_x5() {
        // Levels [5, 6, 8, 9]: the median is 7.5. 8 is equally near
        // the max (9) and the median, so it rounds up to 2; 6 is
        // equally near the median and the min (5), so it rounds up to 1.
        let tiers = settle(&[("A", 5), ("B", 6), ("C", 8), ("D", 9)]);
        assert_eq!(tiers["D"], 2);
        assert_eq!(tiers["C"], 2);
        assert_eq!(tiers["B"], 1);
        assert_eq!(tiers["A"], 0);
    }

    #[test]
    fn session_equidistant_goes_higher() {
        // Levels [4, 6, 10, 12]: the median is 8. 10 is equally near
        // the max (12) and the median; 6 is equally near the median and
        // the min (4). Both round up.
        let tiers = settle(&[("A", 4), ("B", 6), ("C", 10), ("D", 12)]);
        assert_eq!(tiers["D"], 2);
        assert_eq!(tiers["C"], 2);
        assert_eq!(tiers["B"], 1);
        assert_eq!(tiers["A"], 0);
    }

    #[test]
    fn session_median_coincides_with_extremes() {
        // Median equals the max: players at the max still score 2, and
        // a player equally near all three anchors rounds up to 2.
        let tiers = settle(&[("A", 10), ("B", 10), ("C", 10), ("D", 5), ("E", 0)]);
        assert_eq!(tiers["A"], 2);
        assert_eq!(tiers["D"], 2);
        assert_eq!(tiers["E"], 0);
        // Median equals the min: players at the min score 0, never 1.
        let tiers = settle(&[("A", 13), ("B", 13), ("C", 8), ("D", 8), ("E", 8)]);
        assert_eq!(tiers["A"], 2);
        assert_eq!(tiers["C"], 0);
    }

    #[test]
    fn session_no_levels() {
        assert!(session_tier_points(&[]).is_empty());
    }

    #[test]
    fn session_single_player_scores_one() {
        let tiers = settle(&[("A", 7)]);
        assert_eq!(tiers["A"], 1);
    }

    #[test]
    fn rank_level_numbers() {
        assert_eq!(rank_level(Rank::Number(Number::Two)), 2);
        assert_eq!(rank_level(Rank::Number(Number::Five)), 5);
        assert_eq!(rank_level(Rank::Number(Number::Jack)), 11);
        assert_eq!(rank_level(Rank::Number(Number::Queen)), 12);
        assert_eq!(rank_level(Rank::Number(Number::King)), 13);
        assert_eq!(rank_level(Rank::Number(Number::Ace)), 14);
        assert_eq!(rank_level(Rank::NoTrump), 15);
    }

    #[test]
    fn tractor_win_loss() {
        let tiers = compute_tier_points(
            &GameMode::Tractor,
            &[
                (PlayerID(0), 100, true),
                (PlayerID(1), 0, true),
                (PlayerID(2), 50, false),
                (PlayerID(3), 20, false),
            ],
            1,
            0,
        );
        assert_eq!(tiers[&PlayerID(0)], 1);
        assert_eq!(tiers[&PlayerID(1)], 1);
        assert_eq!(tiers[&PlayerID(2)], 0);
        assert_eq!(tiers[&PlayerID(3)], 0);
    }

    #[test]
    fn tractor_tie_deadzone() {
        // Neither side leveled up: everybody scores 1.
        let tiers = compute_tier_points(
            &GameMode::Tractor,
            &[
                (PlayerID(0), 100, true),
                (PlayerID(1), 0, false),
                (PlayerID(2), 50, false),
                (PlayerID(3), 20, true),
            ],
            0,
            0,
        );
        assert!(tiers.values().all(|t| *t == 1));
    }

    #[test]
    fn finding_friends_scores_zero_per_game() {
        // Finding Friends points come from the session settlement, not
        // from per-game trick points: every game scores 0, whatever the
        // trick points or the winner.
        let tiers = compute_tier_points(
            &GameMode::FindingFriends {
                num_friends: 1,
                friends: vec![],
            },
            &[
                (PlayerID(0), 0, true),
                (PlayerID(1), 100, false),
                (PlayerID(2), 50, false),
                (PlayerID(3), 50, true),
            ],
            0,
            0,
        );
        assert!(tiers.values().all(|t| *t == 0));
    }

    #[test]
    fn period_containing_known_dates() {
        // 2026-12-05 12:00 UTC: December, Q4, 2026.
        let (month, quarter, year) = Period::containing(1_796_472_000);
        assert_eq!(month, Period::month(2026, 12));
        assert_eq!(quarter, Period::quarter(2026, 4));
        assert_eq!(year, Period::year(2026));
        // 2027-01-01 00:30 UTC: January, Q1, 2027.
        let (month, quarter, year) = Period::containing(1_798_763_400);
        assert_eq!(month, Period::month(2027, 1));
        assert_eq!(quarter, Period::quarter(2027, 1));
        assert_eq!(year, Period::year(2027));
        // Quarter boundary: 2026-09-30 is Q3, 2026-10-01 is Q4.
        assert_eq!(
            Period::containing(1_790_769_600).1,
            Period::quarter(2026, 3)
        );
        assert_eq!(
            Period::containing(1_790_812_800).1,
            Period::quarter(2026, 4)
        );
        // Leap day 2024-02-29 and the epoch.
        assert_eq!(Period::containing(1_709_208_000).0, Period::month(2024, 2));
        assert_eq!(Period::containing(0).0, Period::month(1970, 1));
    }

    #[test]
    fn period_labels() {
        assert_eq!(Period::month(2026, 12).label(), "Dec 2026");
        assert_eq!(Period::quarter(2026, 4).label(), "Q4 2026");
        assert_eq!(Period::year(2026).label(), "2026");
    }

    #[test]
    fn period_contains_game() {
        let dec = Period::month(2026, 12);
        let q4 = Period::quarter(2026, 4);
        let y2026 = Period::year(2026);
        assert!(dec.contains_game(dec));
        assert!(!dec.contains_game(Period::month(2026, 11)));
        assert!(q4.contains_game(Period::month(2026, 10)));
        assert!(q4.contains_game(dec));
        assert!(!q4.contains_game(Period::month(2027, 1)));
        assert!(y2026.contains_game(dec));
        assert!(!y2026.contains_game(Period::month(2027, 1)));
    }

    fn stats(name: &str, nights: u32, firsts: u32, points: i32) -> PlayerBoardStats {
        PlayerBoardStats {
            name: name.to_string(),
            nights,
            firsts,
            points,
            ..PlayerBoardStats::default()
        }
    }

    #[test]
    fn pick_champions_highest_points_co_champions_on_tie() {
        let mut players = HashMap::new();
        players.insert("Bob".to_string(), stats("Bob", 10, 5, 8));
        players.insert("Alice".to_string(), stats("Alice", 10, 6, 12));
        players.insert("Carol".to_string(), stats("Carol", 10, 7, 8));
        // Most points wins outright.
        let winners = pick_champions(&players);
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].name, "Alice");
        // Tie on points: co-champions, regardless of first-place nights.
        players.get_mut("Alice").unwrap().points = 8;
        let names: Vec<String> = pick_champions(&players)
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, vec!["Alice", "Bob", "Carol"]);
    }

    #[test]
    fn pick_champions_empty_pool_has_none() {
        assert!(pick_champions(&HashMap::new()).is_empty());
    }

    #[test]
    fn session_tonight_2026_12_11_example() {
        // weidong Q, Emily J, Hongling J, Michelle 10, LiYe 10, Wang 9.
        let tiers = settle(&[
            ("weidong", 12),
            ("Emily", 11),
            ("Hongling", 11),
            ("Michelle", 10),
            ("LiYe", 10),
            ("Wang", 9),
        ]);
        assert_eq!(tiers["weidong"], 2);
        assert_eq!(tiers["Emily"], 1);
        assert_eq!(tiers["Hongling"], 1);
        assert_eq!(tiers["Michelle"], 1);
        assert_eq!(tiers["LiYe"], 1);
        assert_eq!(tiers["Wang"], 0);
    }

    #[test]
    fn session_jjjj_vs_8888_two_tiers() {
        let tiers = settle(&[
            ("A", 11),
            ("B", 11),
            ("C", 11),
            ("D", 11),
            ("E", 8),
            ("F", 8),
            ("G", 8),
            ("H", 8),
        ]);
        for n in ["A", "B", "C", "D"] {
            assert_eq!(tiers[n], 2);
        }
        for n in ["E", "F", "G", "H"] {
            assert_eq!(tiers[n], 0);
        }
    }

    #[test]
    fn board_round_trips_through_json() {
        let mut board = RoomWinnerBoard::new("abcdefghijklmnop".to_string(), 1_796_472_000);
        board.year.games = 2;
        board.year.players.insert(
            "Alice".to_string(),
            PlayerBoardStats {
                name: "Alice".to_string(),
                nights: 2,
                firsts: 1,
                points: 3,
                last_played_game: 2,
                ..PlayerBoardStats::default()
            },
        );
        board.recent_games.push_back(GameBoardEntry {
            game_index: 2,
            period: Period::month(2026, 12),
            mode: "Tractor".to_string(),
            landlord_won: true,
            ended_early: false,
            per_player: vec![PlayerGameBoard {
                name: "Alice".to_string(),
                points_collected: 100,
                tier_points: 1,
                won: true,
                is_landlord: true,
            }],
            finished_at: 1_700_000_000,
        });
        board.champions.push(Champion {
            period: Period::month(2026, 11),
            name: "Bob".to_string(),
            points: 5,
            firsts: 3,
            nights: 4,
            crowned_at: 1_796_083_200,
        });
        board.player_history.insert(
            "Alice".to_string(),
            PlayerHistoryStats {
                name: "Alice".to_string(),
                games: 40,
                wins: 22,
                games_defending: 18,
                wins_defending: 11,
                games_landlord: 6,
                wins_landlord: 4,
                ranks_up: 15,
            },
        );
        let json = serde_json::to_string(&board).unwrap();
        let back: RoomWinnerBoard = serde_json::from_str(&json).unwrap();
        assert_eq!(board, back);
        assert_eq!(back.version, 3);
        assert_eq!(back.month.period, Period::month(2026, 12));
    }

    #[test]
    fn board_missing_fields_default() {
        // Old/partial files still parse: missing fields fall back to defaults.
        let back: RoomWinnerBoard =
            serde_json::from_str(r#"{"room_name":"abcdefghijklmnop","players":{}}"#).unwrap();
        assert_eq!(back.version, 3);
        assert!(back.month.players.is_empty());
        assert!(back.champions.is_empty());
        assert!(back.recent_games.is_empty());
        assert!(back.player_history.is_empty());
    }

    #[test]
    fn history_record_add_subtract() {
        let mut alice = PlayerHistoryStats {
            name: "Alice".to_string(),
            ..PlayerHistoryStats::default()
        };
        // Landlord win with a level up; attacking loss; defending
        // (non-landlord) win.
        alice.record_game(true, true, true, 1);
        alice.record_game(false, false, false, 0);
        alice.record_game(true, true, false, 2);
        assert_eq!(alice.games, 3);
        assert_eq!(alice.wins, 2);
        assert_eq!(alice.games_defending, 2);
        assert_eq!(alice.wins_defending, 2);
        assert_eq!(alice.games_landlord, 1);
        assert_eq!(alice.wins_landlord, 1);
        assert_eq!(alice.ranks_up, 3);
        // Merge adds; undo subtracts exactly back.
        let other = alice.clone();
        alice.add(&other);
        assert_eq!(alice.games, 6);
        assert_eq!(alice.ranks_up, 6);
        alice.subtract(&other);
        assert_eq!(alice, other);
        // Subtracting more than present saturates instead of panicking.
        alice.subtract(&PlayerHistoryStats {
            games: 100,
            ..PlayerHistoryStats::default()
        });
        assert_eq!(alice.games, 0);
    }
}
