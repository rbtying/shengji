//! Winner board (room leaderboard) types and tier scoring.
//!
//! The board is a per-room historical record: who won how many games, win
//! rates, and accumulated tier points. It is deliberately kept separate from
//! the live `GameState`: the board outlives individual games, empty rooms,
//! and server restarts, while game state is in-memory only.
//!
//! This module is pure logic: no I/O, no backend dependencies. The backend
//! owns persistence (see `backend/src/winner_board.rs`); the frontend only
//! renders what the server sends.

use std::collections::{HashMap, VecDeque};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use shengji_mechanics::types::{Card, PlayerID};

use crate::settings::GameMode;

/// Maximum number of recent games kept per room board.
pub const MAX_RECENT_GAMES: usize = 20;

/// Maximum number of merge records kept per room board. Merges are rare
/// (manual, human-initiated); the cap only bounds file growth.
pub const MAX_MERGE_RECORDS: usize = 20;

fn default_version() -> u32 {
    1
}

/// Maximum number of champions kept on the wall. One month (12) + one
/// quarter (4) + one year (1) champion per year = 17 per year, so 200
/// covers more than a decade of play.
pub const MAX_CHAMPIONS: usize = 200;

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

/// One period's standings: the players who played in that period and how
/// many games the period has seen. The board holds three of these (month,
/// quarter, year); each finished game credits all three.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PeriodPool {
    pub period: Period,
    pub players: HashMap<String, PlayerBoardStats>,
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
    pub wins: u32,
    pub games: u32,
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
}

impl Default for RoomWinnerBoard {
    fn default() -> Self {
        RoomWinnerBoard {
            version: 1,
            room_name: String::new(),
            month: PeriodPool::default(),
            quarter: PeriodPool::default(),
            year: PeriodPool::default(),
            recent_games: VecDeque::new(),
            champions: Vec::new(),
            merges: Vec::new(),
            updated_at: 0,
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
    /// Games played and settled.
    pub games: u32,
    /// Games won (by team).
    pub wins: u32,
    /// Accumulated tier points. Only ever increases.
    pub points: i32,
    /// The `game_index` of the last game this player played in.
    pub last_played_game: u64,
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
    /// Unix timestamp (seconds) when the merge happened.
    pub merged_at: u64,
    /// The month the merge happened in. Undo skips any pool that has
    /// rolled over since (its contribution was crowned or discarded with
    /// the reset), and only undoes pools still in that period.
    pub merged_in: Period,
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
    /// Tier points earned this game: Finding Friends 2/1/0, Tractor 1/0
    /// (1 each on a tie).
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
/// - Finding Friends: tiers come purely from the distribution of trick
///   points (see [`finding_friends_tiers`]); who won the game does not
///   matter for tier points.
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
        GameMode::FindingFriends { .. } => finding_friends_tiers(
            &scores
                .iter()
                .map(|(id, s, _)| (*id, *s))
                .collect::<Vec<_>>(),
        ),
    }
}

/// Tier points from a Finding Friends game's trick-point distribution.
///
/// The distinct scores, sorted high to low, are split into tiers:
/// - 1 distinct score (everyone tied): everybody scores 1.
/// - 2 distinct scores: the high tier scores 2, the low tier 0.
/// - 3+ distinct scores: cut at the two largest gaps between adjacent
///   distinct scores; tiers score 2 / 1 / 0 from the top. Players with the
///   same score are never split across tiers.
///
/// When two gaps are equal, the later gap (lower-score side) is cut first,
/// so the worked example `[100, 90, 40, 30]` tiers as `[100, 90] / [40] /
/// [30]` rather than splitting the close pair at the top.
fn finding_friends_tiers(scores: &[(PlayerID, isize)]) -> HashMap<PlayerID, i8> {
    let mut out = HashMap::new();
    let mut distinct: Vec<isize> = scores.iter().map(|(_, s)| *s).collect();
    distinct.sort_unstable_by(|a, b| b.cmp(a));
    distinct.dedup();

    match distinct.len() {
        0 => return out,
        1 => {
            for (id, _) in scores {
                out.insert(*id, 1);
            }
            return out;
        }
        2 => {
            for (id, s) in scores {
                out.insert(*id, if *s == distinct[0] { 2 } else { 0 });
            }
            return out;
        }
        _ => {}
    }

    // Gaps between adjacent distinct scores; gap i sits between
    // distinct[i] and distinct[i + 1]. Take the two largest; on a tie prefer
    // the later gap (lower-score side).
    let mut gaps: Vec<(usize, isize)> = (0..distinct.len() - 1)
        .map(|i| (i, distinct[i] - distinct[i + 1]))
        .collect();
    gaps.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.cmp(&a.0)));
    let mut cuts: Vec<usize> = gaps.iter().take(2).map(|(i, _)| *i).collect();
    cuts.sort_unstable();

    for (id, s) in scores {
        let idx = distinct.iter().position(|d| d == s).unwrap();
        let tier = cuts.iter().filter(|c| **c < idx).count();
        out.insert(*id, [2, 1, 0][tier]);
    }
    out
}

/// The champion of a pool: the player ranked first by total points, then
/// wins, then name (alphabetically first wins a full tie), so every
/// period has exactly one champion. Returns `None` when the pool is
/// empty (a period nobody played in has no champion).
pub fn pick_champion(players: &HashMap<String, PlayerBoardStats>) -> Option<PlayerBoardStats> {
    players
        .values()
        .max_by(|a, b| {
            (a.points, a.wins)
                .cmp(&(b.points, b.wins))
                .then(b.name.cmp(&a.name))
        })
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ff_tiers(points: &[isize]) -> HashMap<PlayerID, i8> {
        finding_friends_tiers(
            &points
                .iter()
                .enumerate()
                .map(|(i, s)| (PlayerID(i), *s))
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn finding_friends_plan_example() {
        // Plan section 4.2.2: [100, 90, 40, 30] -> [100, 90] / [40] / [30].
        let tiers = ff_tiers(&[100, 90, 40, 30]);
        assert_eq!(tiers[&PlayerID(0)], 2);
        assert_eq!(tiers[&PlayerID(1)], 2);
        assert_eq!(tiers[&PlayerID(2)], 1);
        assert_eq!(tiers[&PlayerID(3)], 0);
    }

    #[test]
    fn finding_friends_all_tied() {
        let tiers = ff_tiers(&[50, 50, 50, 50]);
        assert!(tiers.values().all(|t| *t == 1));
    }

    #[test]
    fn finding_friends_two_tiers() {
        // Only two distinct scores: high tier 2, low tier 0.
        let tiers = ff_tiers(&[80, 80, 20, 20]);
        assert_eq!(tiers[&PlayerID(0)], 2);
        assert_eq!(tiers[&PlayerID(1)], 2);
        assert_eq!(tiers[&PlayerID(2)], 0);
        assert_eq!(tiers[&PlayerID(3)], 0);
    }

    #[test]
    fn finding_friends_same_score_never_split() {
        // 100, 100 and 0, 0 must stay in the same tier as their equals.
        let tiers = ff_tiers(&[100, 100, 50, 0]);
        assert_eq!(tiers[&PlayerID(0)], tiers[&PlayerID(1)]);
        assert_eq!(tiers[&PlayerID(0)], 2);
        assert_eq!(tiers[&PlayerID(2)], 1);
        assert_eq!(tiers[&PlayerID(3)], 0);
    }

    #[test]
    fn finding_friends_three_distinct_equal_gaps() {
        let tiers = ff_tiers(&[90, 60, 30, 30]);
        assert_eq!(tiers[&PlayerID(0)], 2);
        assert_eq!(tiers[&PlayerID(1)], 1);
        assert_eq!(tiers[&PlayerID(2)], 0);
        assert_eq!(tiers[&PlayerID(3)], 0);
    }

    #[test]
    fn finding_friends_no_scores() {
        assert!(ff_tiers(&[]).is_empty());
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
    fn finding_friends_ignores_won_flag() {
        // Tiers come from points only; a player can win the game on the team
        // while scoring 0 trick points.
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
        assert_eq!(tiers[&PlayerID(0)], 0);
        assert_eq!(tiers[&PlayerID(1)], 2);
        assert_eq!(tiers[&PlayerID(2)], 1);
        assert_eq!(tiers[&PlayerID(3)], 1);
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

    fn stats(name: &str, games: u32, wins: u32, points: i32) -> PlayerBoardStats {
        PlayerBoardStats {
            name: name.to_string(),
            games,
            wins,
            points,
            last_played_game: games as u64,
        }
    }

    #[test]
    fn pick_champion_ranks_points_then_wins_then_name() {
        let mut players = HashMap::new();
        players.insert("Bob".to_string(), stats("Bob", 10, 5, 8));
        players.insert("Alice".to_string(), stats("Alice", 10, 6, 12));
        players.insert("Carol".to_string(), stats("Carol", 10, 7, 8));
        // Most points wins.
        assert_eq!(pick_champion(&players).unwrap().name, "Alice");
        // Tie on points: more wins wins.
        players.get_mut("Alice").unwrap().points = 8;
        assert_eq!(pick_champion(&players).unwrap().name, "Carol");
        // Full tie: alphabetically first name wins, exactly one champion.
        players.get_mut("Carol").unwrap().wins = 5;
        players.get_mut("Alice").unwrap().wins = 5;
        assert_eq!(pick_champion(&players).unwrap().name, "Alice");
    }

    #[test]
    fn pick_champion_empty_pool_has_none() {
        assert!(pick_champion(&HashMap::new()).is_none());
    }

    #[test]
    fn board_round_trips_through_json() {
        let mut board = RoomWinnerBoard::new("abcdefghijklmnop".to_string(), 1_796_472_000);
        board.year.games = 2;
        board.year.players.insert(
            "Alice".to_string(),
            PlayerBoardStats {
                name: "Alice".to_string(),
                games: 2,
                wins: 1,
                points: 3,
                last_played_game: 2,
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
            wins: 3,
            games: 4,
            crowned_at: 1_796_083_200,
        });
        let json = serde_json::to_string(&board).unwrap();
        let back: RoomWinnerBoard = serde_json::from_str(&json).unwrap();
        assert_eq!(board, back);
        assert_eq!(back.version, 1);
        assert_eq!(back.month.period, Period::month(2026, 12));
    }

    #[test]
    fn board_missing_fields_default() {
        // Old/partial files still parse: missing fields fall back to defaults.
        let back: RoomWinnerBoard =
            serde_json::from_str(r#"{"room_name":"abcdefghijklmnop","players":{}}"#).unwrap();
        assert_eq!(back.version, 1);
        assert!(back.month.players.is_empty());
        assert!(back.champions.is_empty());
        assert!(back.recent_games.is_empty());
    }
}
