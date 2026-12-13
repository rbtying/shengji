//! Room winner boards: persistent per-room leaderboards.
//!
//! A board is the room's historical record (who won how many games, win
//! rates, accumulated tier points). Boards live in a single JSON file
//! (default `./winner_boards.json`, overridable with `WINNER_BOARD_PATH`),
//! keyed by room name, and are loaded at startup. They are deliberately
//! separate from the live game state, which is in-memory only and vanishes
//! when a room empties.
//!
//! The store is synchronous on purpose: results are recorded from inside
//! the storage operation closure (see `shengji_handler`), which cannot do
//! async I/O. Disk writes are small (one JSON file for all rooms) and use a
//! temp file + fsync + atomic rename so a crash mid-write cannot corrupt
//! the board file.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use slog::{error, info, Logger};

use shengji_core::game_state::play_phase::PlayerGameFinishedResult;
use shengji_core::settings::GameModeSettings;
use shengji_core::winner_board::pick_champions;
use shengji_core::winner_board::{
    rank_level, session_tier_points, Champion, GameBoardEntry, MergePoolSnapshot, MergeRecord,
    Period, PeriodKind, PeriodPool, PlayerBoardStats, PlayerGameBoard, PlayerHistoryStats,
    RoomWinnerBoard, SessionPlayer, SessionRecord, MAX_CHAMPIONS, MAX_MERGE_RECORDS,
    MAX_RECENT_GAMES, MAX_SESSIONS,
};

/// Idle gap after which the next finished game auto-settles the previous
/// session first (lazy auto-settle): 6 hours.
const AUTO_SETTLE_GAP_SECS: u64 = 6 * 3600;

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn default_board_path() -> PathBuf {
    std::env::var("WINNER_BOARD_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("./winner_boards.json"))
}

/// Crown one pool's champion(s) onto the wall: every player tied at
/// the highest points is a co-champion. An empty pool (a period nobody
/// played in) has no champion.
fn crown_pool(board: &mut RoomWinnerBoard, kind: PeriodKind, now: u64) {
    let (period, winners) = {
        let pool = match kind {
            PeriodKind::Month => &board.month,
            PeriodKind::Quarter => &board.quarter,
            PeriodKind::Year => &board.year,
        };
        if pool.is_empty() {
            return;
        }
        (pool.period, pick_champions(&pool.players))
    };
    for winner in winners {
        board.champions.push(Champion {
            period,
            name: winner.name.clone(),
            points: winner.points,
            firsts: winner.firsts,
            nights: winner.nights,
            crowned_at: now,
        });
    }
    while board.champions.len() > MAX_CHAMPIONS {
        board.champions.remove(0);
    }
}

/// Recompute the month/quarter/year pools from the nightly session
/// records (the single source of truth). Pool periods are preserved;
/// only the aggregates are rebuilt, so the three pools always agree
/// with the sessions that fall inside them.
fn recompute_pools(board: &mut RoomWinnerBoard) {
    for pool in [&mut board.month, &mut board.quarter, &mut board.year] {
        pool.players.clear();
        pool.games = 0;
    }
    // Clone the session list so pools can be mutated while iterating.
    let sessions = board.sessions.clone();
    for session in &sessions {
        for pool in [&mut board.month, &mut board.quarter, &mut board.year] {
            if !pool.period.contains_game(session.period) {
                continue;
            }
            pool.games += 1;
            for entry in &session.entries {
                let stats =
                    pool.players
                        .entry(entry.name.clone())
                        .or_insert_with(|| PlayerBoardStats {
                            name: entry.name.clone(),
                            ..PlayerBoardStats::default()
                        });
                stats.points += entry.points as i32;
                stats.nights += 1;
                if entry.first {
                    stats.firsts += 1;
                }
            }
        }
    }
}

/// Lazy rollover: when a board is touched in a new month, quarter, or
/// year, crown the outgoing periods' champions (smallest period first)
/// and reset their pools. Returns whether anything rolled over.
///
/// The yearly reset clears all three pools; nothing carries into the
/// next year. The champions wall is never reset.
fn rollover_locked(board: &mut RoomWinnerBoard, now: u64) -> bool {
    let (month, quarter, year) = Period::containing(now);
    let mut changed = false;
    if board.month.period != month {
        crown_pool(board, PeriodKind::Month, now);
        board.month = PeriodPool::new(month);
        changed = true;
    }
    if board.quarter.period != quarter {
        crown_pool(board, PeriodKind::Quarter, now);
        board.quarter = PeriodPool::new(quarter);
        changed = true;
    }
    if board.year.period != year {
        crown_pool(board, PeriodKind::Year, now);
        board.year = PeriodPool::new(year);
        changed = true;
    }
    if changed {
        // Pools are derived from session records; a fresh period's pool
        // holds exactly the sessions already settled inside it.
        recompute_pools(board);
    }
    changed
}

/// Settle one session on `board` (caller holds the store lock).
/// Returns whether anything changed (points awarded and/or rollover).
///
/// - The pending session settles into the periods it was PLAYED in
///   (the pools as they stand), then rollover runs: when this settle is
///   the first touch of a new period, the outgoing period's
///   champion(s) are crowned from the just-completed standings. That
///   is the user-confirmed crowning moment: first settle of the new
///   period, not the calendar boundary itself.
/// - No-op (apart from rollover) when there is nothing new to settle
///   (`last_game_at <= last_settle_at`).
/// - Finding Friends: anchor tiers (2/1/0) on the pending players'
///   latest-known levels; first place = highest final level (ties
///   included). Tractor: 1 point + first place for the final game's
///   winning team, 0 for the rest.
/// - The settled night is appended to `sessions` and the pools are
///   recomputed from the session records.
fn settle_locked(board: &mut RoomWinnerBoard, now: u64) -> bool {
    if board.last_game_at <= board.last_settle_at {
        return rollover_locked(board, now);
    }
    // Participants: everyone who finished a game this session. Boards
    // written before pending tracking existed fall back to everyone
    // with a recorded level.
    let participants: Vec<String> = if board.pending_players.is_empty() {
        board.latest_levels.keys().cloned().collect()
    } else {
        board.pending_players.clone()
    };
    if participants.is_empty() {
        return rollover_locked(board, now);
    }
    let mode = if board.pending_mode.is_empty() {
        "FindingFriends".to_string()
    } else {
        board.pending_mode.clone()
    };
    let entries: Vec<SessionPlayer> = if mode == "Tractor" {
        participants
            .iter()
            .map(|name| {
                let first = board.pending_winners.contains(name);
                SessionPlayer {
                    name: name.clone(),
                    points: if first { 1 } else { 0 },
                    first,
                    level: board.latest_levels.get(name).copied(),
                }
            })
            .collect()
    } else {
        let levels: Vec<(String, isize)> = participants
            .iter()
            .filter_map(|name| {
                board
                    .latest_levels
                    .get(name)
                    .map(|level| (name.clone(), *level as isize))
            })
            .collect();
        if levels.is_empty() {
            return rollover_locked(board, now);
        }
        let tiers = session_tier_points(&levels);
        let hi = levels.iter().map(|(_, l)| *l).max().unwrap();
        levels
            .iter()
            .map(|(name, level)| SessionPlayer {
                name: name.clone(),
                points: tiers.get(name).copied().unwrap_or(0),
                first: *level == hi,
                level: Some(*level as i8),
            })
            .collect()
    };
    let (played_month, _, _) = Period::containing(board.last_game_at);
    board.sessions.push(SessionRecord {
        period: played_month,
        mode,
        settled_at: now,
        entries,
    });
    while board.sessions.len() > MAX_SESSIONS {
        board.sessions.remove(0);
    }
    board.pending_players.clear();
    board.pending_winners.clear();
    board.pending_mode.clear();
    board.last_settle_at = now;
    board.updated_at = now;
    recompute_pools(board);
    rollover_locked(board, now);
    true
}

/// Thread-safe, file-backed store of all room winner boards.
#[derive(Clone)]
pub struct WinnerBoardStore {
    inner: Arc<Mutex<HashMap<String, RoomWinnerBoard>>>,
    path: PathBuf,
    logger: Logger,
}

impl WinnerBoardStore {
    /// Load boards from the default path (`WINNER_BOARD_PATH` or
    /// `./winner_boards.json`). A missing file starts empty; a corrupt file
    /// is logged, renamed aside, and starts empty. Never fails.
    pub fn load(logger: Logger) -> Self {
        Self::load_from(default_board_path(), logger)
    }

    /// Load boards from an explicit path. Same failure behavior as [`load`].
    pub fn load_from(path: PathBuf, logger: Logger) -> Self {
        let boards = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<HashMap<String, RoomWinnerBoard>>(&bytes) {
                Ok(boards) => {
                    info!(logger, "Loaded winner boards from disk";
                        "path" => path.display().to_string(), "rooms" => boards.len());
                    boards
                }
                Err(e) => {
                    error!(logger, "Winner board file is corrupt, starting with empty boards";
                        "error" => format!("{e:?}"), "path" => path.display().to_string());
                    let backup =
                        PathBuf::from(format!("{}.corrupt-{}", path.display(), now_unix_secs()));
                    if let Err(be) = fs::rename(&path, &backup) {
                        error!(logger, "Failed to back up corrupt winner board file";
                            "error" => format!("{be:?}"), "path" => backup.display().to_string());
                    }
                    HashMap::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => {
                error!(logger, "Failed to read winner board file, starting with empty boards";
                    "error" => format!("{e:?}"), "path" => path.display().to_string());
                HashMap::new()
            }
        };
        WinnerBoardStore {
            inner: Arc::new(Mutex::new(boards)),
            path,
            logger,
        }
    }

    /// The board for a room, if it has played at least one recorded game.
    pub fn get_board(&self, room_name: &str) -> Option<RoomWinnerBoard> {
        self.get_board_at(room_name, now_unix_secs())
    }

    /// [`get_board`] with an explicit timestamp, so tests can drive
    /// period boundaries without waiting for the calendar.
    pub fn get_board_at(&self, room_name: &str, now: u64) -> Option<RoomWinnerBoard> {
        // No rollover on read: champions are crowned at the first
        // settle of a new period (user-confirmed), so joining in a new
        // month still shows the outgoing standings until that settle.
        let _ = now;
        let boards = self.inner.lock().unwrap();
        boards.get(room_name).cloned()
    }

    /// Record one finished game and persist. Returns the updated board.
    ///
    /// `result` is the `GameFinished` result map (keyed by player name).
    /// The landlord team's win is derived from any player's
    /// `(won_game, is_defending)` pair: `landlord_won == (won_game ==
    /// is_defending)`. Games do not credit the pools directly — scoring
    /// is by night, awarded at session settle; this only updates the
    /// pending session and the recent-games detail.
    pub fn record_finished_game(
        &self,
        room_name: &str,
        result: &HashMap<String, PlayerGameFinishedResult>,
        game_mode: GameModeSettings,
        ended_early: bool,
    ) -> RoomWinnerBoard {
        self.record_finished_game_at(room_name, result, game_mode, ended_early, now_unix_secs())
    }

    /// [`record_finished_game`] with an explicit timestamp, so tests can
    /// drive period boundaries without waiting for the calendar.
    pub fn record_finished_game_at(
        &self,
        room_name: &str,
        result: &HashMap<String, PlayerGameFinishedResult>,
        game_mode: GameModeSettings,
        ended_early: bool,
        now: u64,
    ) -> RoomWinnerBoard {
        let mut boards = self.inner.lock().unwrap();
        let board = boards
            .entry(room_name.to_owned())
            .or_insert_with(|| RoomWinnerBoard::new(room_name.to_owned(), now));
        // Lazy auto-settle: if the previous game ended over 6 hours ago
        // (or in an earlier month) and there are games since the last
        // settle, settle the previous session first — using the stored
        // pending players/levels from that session — then record this
        // game. Settling also crowns outgoing champions when the new
        // game starts a new period.
        let period_changed = board.last_game_at > 0
            && Period::containing(board.last_game_at).0 != Period::containing(now).0;
        if board.last_game_at > board.last_settle_at
            && (now.saturating_sub(board.last_game_at) > AUTO_SETTLE_GAP_SECS || period_changed)
        {
            settle_locked(board, now);
        }
        // A game in a new period with nothing pending still rolls the
        // pools over (crowning outgoing champions) before landing.
        rollover_locked(board, now);
        let (month_period, _, _) = Period::containing(now);
        // Game counter within the year for the recent-games detail.
        let game_index = match board.recent_games.back() {
            Some(last) if last.period.year == month_period.year => last.game_index + 1,
            _ => 1,
        };

        let landlord_won = result
            .values()
            .next()
            .map(|r| r.won_game == r.is_defending)
            .unwrap_or(false);

        // Per-game results no longer credit the pools: scoring is by
        // night. Track the pending session instead — participants,
        // mode, and (for Tractor) the latest game's winners.
        board.pending_mode = game_mode.variant().to_string();
        for name in result.keys() {
            if !board.pending_players.contains(name) {
                board.pending_players.push(name.clone());
            }
        }
        if board.pending_mode == "Tractor" {
            board.pending_winners = result
                .iter()
                .filter(|(_, r)| r.won_game)
                .map(|(name, _)| name.clone())
                .collect();
        }
        let mut per_player: Vec<PlayerGameBoard> = result
            .iter()
            .map(|(name, r)| PlayerGameBoard {
                name: name.clone(),
                points_collected: r.points_collected,
                tier_points: r.tier_points,
                won: r.won_game,
                is_landlord: r.is_landlord,
            })
            .collect();
        // Deterministic order in the stored detail, regardless of HashMap
        // iteration order.
        per_player.sort_by(|a, b| a.name.cmp(&b.name));

        // Latest-known level per player for session settlement: the level
        // after this game (`new_rank`), not the pre-game level. A player
        // who leaves after this game keeps this level for the settle.
        for (name, r) in result.iter() {
            board
                .latest_levels
                .insert(name.clone(), rank_level(r.new_rank) as i8);
        }
        // Long-term personal history: accumulate this finished game
        // per player. This is the single recording point for a
        // finished game (the GameFinished broadcast hook), so reconnects
        // and restarts cannot double-count: a game is recorded exactly
        // when it finishes, and the totals persist with the board file.
        // Reference only — never reset by rollover or clear.
        for (name, r) in result.iter() {
            board
                .player_history
                .entry(name.clone())
                .or_insert_with(|| PlayerHistoryStats {
                    name: name.clone(),
                    ..PlayerHistoryStats::default()
                })
                .record_game(r.won_game, r.is_defending, r.is_landlord, r.ranks_up);
        }
        board.last_game_at = now;

        board.recent_games.push_back(GameBoardEntry {
            game_index,
            period: month_period,
            mode: game_mode.variant().to_string(),
            landlord_won,
            ended_early,
            per_player,
            finished_at: now,
        });
        while board.recent_games.len() > MAX_RECENT_GAMES {
            board.recent_games.pop_front();
        }
        board.updated_at = now;

        let out = board.clone();
        if let Err(e) = save_to_disk_locked(&boards, &self.path) {
            error!(self.logger, "Failed to save winner boards to disk";
                "error" => format!("{e:?}"), "path" => self.path.display().to_string());
        }
        out
    }

    /// Settle the current session's points in a room (manual "Settle
    /// tonight"). Awards 2/1/0 by each player's latest-known level; a
    /// no-op (the current board, unchanged) when nothing new has been
    /// played since the last settle. The caller broadcasts the returned
    /// board. Returns `None` when the room has no board yet.
    pub fn settle_session(&self, room_name: &str) -> Option<RoomWinnerBoard> {
        self.settle_session_at(room_name, now_unix_secs())
    }

    /// [`settle_session`] with an explicit timestamp, so tests can drive
    /// period boundaries without waiting for the calendar.
    pub fn settle_session_at(&self, room_name: &str, now: u64) -> Option<RoomWinnerBoard> {
        let mut boards = self.inner.lock().unwrap();
        let board = boards.get_mut(room_name)?;
        let changed = settle_locked(board, now);
        let out = board.clone();
        if changed {
            if let Err(e) = save_to_disk_locked(&boards, &self.path) {
                error!(self.logger, "Failed to save winner boards to disk";
                    "error" => format!("{e:?}"), "path" => self.path.display().to_string());
            }
        }
        Some(out)
    }

    /// Merge one player's entry into another's (e.g. after a name change).
    ///
    /// `merge_name`'s games/wins/points are added to `keep_name`'s entry
    /// in all three current pools; `last_played_game` takes the max;
    /// `recent_games` per-player entries named `merge_name` are renamed
    /// to `keep_name` (folded into the kept entry if that game already
    /// lists `keep_name`); the merged-away entry is removed. The merge is
    /// recorded on the board (see [`MergeRecord`]) so the most recent
    /// merge can be undone. Persists immediately and returns the updated
    /// board.
    ///
    /// Errors when the two names are the same, or when either name has no
    /// entry in any pool of this room's board. A merged-away name that is
    /// used again later starts a fresh entry — that is expected.
    pub fn merge_players(
        &self,
        room_name: &str,
        keep_name: &str,
        merge_name: &str,
    ) -> Result<RoomWinnerBoard, String> {
        self.merge_players_at(room_name, keep_name, merge_name, now_unix_secs())
    }

    /// [`merge_players`] with an explicit timestamp, so tests can drive
    /// period boundaries without waiting for the calendar.
    pub fn merge_players_at(
        &self,
        room_name: &str,
        keep_name: &str,
        merge_name: &str,
        now: u64,
    ) -> Result<RoomWinnerBoard, String> {
        if keep_name == merge_name {
            return Err("Cannot merge a player into themselves".to_string());
        }
        let mut boards = self.inner.lock().unwrap();
        let Some(board) = boards.get_mut(room_name) else {
            return Err("This room has no winner board yet".to_string());
        };
        rollover_locked(board, now);
        let known = |board: &RoomWinnerBoard, name: &str| {
            board.month.players.contains_key(name)
                || board.quarter.players.contains_key(name)
                || board.year.players.contains_key(name)
                || board
                    .sessions
                    .iter()
                    .any(|s| s.entries.iter().any(|e| e.name == name))
                || board.champions.iter().any(|c| c.name == name)
                || board.pending_players.iter().any(|n| n == name)
                || board.latest_levels.contains_key(name)
                || board.player_history.contains_key(name)
                || board
                    .recent_games
                    .iter()
                    .any(|g| g.per_player.iter().any(|p| p.name == name))
        };
        if !known(board, keep_name) {
            return Err(format!("No player \"{keep_name}\" on the board"));
        }
        if !known(board, merge_name) {
            return Err(format!("No player \"{merge_name}\" on the board"));
        }

        // Pre-merge pool snapshots for the merge summary / record.
        let snapshot = |pool: &PeriodPool, name: &str| {
            pool.players
                .get(name)
                .cloned()
                .unwrap_or_else(|| PlayerBoardStats {
                    name: name.to_owned(),
                    ..PlayerBoardStats::default()
                })
        };
        let keep_before = MergePoolSnapshot {
            month: snapshot(&board.month, keep_name),
            quarter: snapshot(&board.quarter, keep_name),
            year: snapshot(&board.year, keep_name),
        };
        let merge_before = MergePoolSnapshot {
            month: snapshot(&board.month, merge_name),
            quarter: snapshot(&board.quarter, merge_name),
            year: snapshot(&board.year, merge_name),
        };
        // Long-term history folds the same way: totals add into the
        // kept name, the merged-away entry is removed, and undo
        // subtracts the contribution back out.
        let history_snapshot = |board: &RoomWinnerBoard, name: &str| {
            board
                .player_history
                .get(name)
                .cloned()
                .unwrap_or_else(|| PlayerHistoryStats {
                    name: name.to_owned(),
                    ..PlayerHistoryStats::default()
                })
        };
        let keep_history_before = history_snapshot(board, keep_name);
        let merge_history_before = history_snapshot(board, merge_name);
        if !merge_history_before.is_empty() || board.player_history.contains_key(keep_name) {
            let merged = board.player_history.remove(merge_name);
            let kept = board
                .player_history
                .entry(keep_name.to_owned())
                .or_insert_with(|| PlayerHistoryStats {
                    name: keep_name.to_owned(),
                    ..PlayerHistoryStats::default()
                });
            if let Some(merged) = merged {
                kept.add(&merged);
            }
        }

        // Rename in the session records (the source of truth), folding
        // entries when both names played the same night: points add,
        // first-place if either was first, level takes the max.
        let mut affected_sessions = Vec::new();
        for session in board.sessions.iter_mut() {
            if session.entries.iter().any(|e| e.name == merge_name) {
                affected_sessions.push(session.clone());
                let pos = session
                    .entries
                    .iter()
                    .position(|e| e.name == merge_name)
                    .expect("checked above");
                let merged_entry = session.entries.remove(pos);
                if let Some(kept) = session.entries.iter_mut().find(|e| e.name == keep_name) {
                    kept.points += merged_entry.points;
                    kept.first = kept.first || merged_entry.first;
                    kept.level = match (kept.level, merged_entry.level) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    };
                } else {
                    let mut renamed = merged_entry;
                    renamed.name = keep_name.to_owned();
                    session.entries.push(renamed);
                    session.entries.sort_by(|a, b| a.name.cmp(&b.name));
                }
            }
        }
        // Champions wall follows the kept name.
        let mut affected_champions = Vec::new();
        for (i, champion) in board.champions.iter_mut().enumerate() {
            if champion.name == merge_name {
                affected_champions.push(i);
                champion.name = keep_name.to_owned();
            }
        }
        // Pending session + latest level carry over to the kept name.
        for name in board
            .pending_players
            .iter_mut()
            .chain(board.pending_winners.iter_mut())
        {
            if name == merge_name {
                *name = keep_name.to_owned();
            }
        }
        board.pending_players.sort();
        board.pending_players.dedup();
        board.pending_winners.sort();
        board.pending_winners.dedup();
        if let Some(level) = board.latest_levels.remove(merge_name) {
            board
                .latest_levels
                .entry(keep_name.to_owned())
                .or_insert(level);
        }

        // Snapshot the recent games this merge renames, so undo can restore
        // them exactly (including games where both names played and the two
        // entries were folded into one).
        let mut affected_games = Vec::new();
        for game in board.recent_games.iter_mut() {
            if game.per_player.iter().any(|p| p.name == merge_name) {
                affected_games.push(game.clone());
                let pos = game
                    .per_player
                    .iter()
                    .position(|p| p.name == merge_name)
                    .expect("checked above");
                let merged_entry = game.per_player.remove(pos);
                if let Some(kept_entry) = game.per_player.iter_mut().find(|p| p.name == keep_name) {
                    kept_entry.points_collected += merged_entry.points_collected;
                    kept_entry.tier_points += merged_entry.tier_points;
                    kept_entry.won = kept_entry.won || merged_entry.won;
                    kept_entry.is_landlord = kept_entry.is_landlord || merged_entry.is_landlord;
                } else {
                    let mut renamed = merged_entry;
                    renamed.name = keep_name.to_owned();
                    game.per_player.push(renamed);
                    game.per_player.sort_by(|a, b| a.name.cmp(&b.name));
                }
            }
        }
        recompute_pools(board);
        board.merges.push(MergeRecord {
            keep_name: keep_name.to_owned(),
            merge_name: merge_name.to_owned(),
            keep_before,
            merge_before,
            affected_games,
            affected_sessions,
            affected_champions,
            keep_history_before,
            merge_history_before,
            merged_at: now,
            merged_in: Period::containing(now).0,
        });
        while board.merges.len() > MAX_MERGE_RECORDS {
            board.merges.remove(0);
        }
        board.updated_at = now;

        let out = board.clone();
        if let Err(e) = save_to_disk_locked(&boards, &self.path) {
            error!(self.logger, "Failed to save winner boards to disk";
                "error" => format!("{e:?}"), "path" => self.path.display().to_string());
        }
        Ok(out)
    }

    /// Undo the most recent merge on a room's board (last-in-first-out).
    ///
    /// In each pool, the kept entry has the merged contribution
    /// subtracted, so games the kept player played after the merge are
    /// kept; the merged-away entry is re-inserted from the merge record,
    /// and the recent games the merge renamed are restored from their
    /// pre-merge snapshots. A pool that has rolled over since the merge
    /// (a new period started) is skipped: its contribution was crowned or
    /// discarded with the reset. Persists immediately and returns the
    /// updated board.
    ///
    /// Errors without changing anything when the room has no board, when
    /// there is no merge to undo, when the merged-away name has been used
    /// again since the merge (a fresh entry exists), when the kept entry
    /// is gone, or when the kept entry no longer holds the merged
    /// contribution (inconsistent data).
    pub fn undo_last_merge(&self, room_name: &str) -> Result<RoomWinnerBoard, String> {
        self.undo_last_merge_at(room_name, now_unix_secs())
    }

    /// [`undo_last_merge`] with an explicit timestamp, so tests can drive
    /// period boundaries without waiting for the calendar.
    pub fn undo_last_merge_at(&self, room_name: &str, now: u64) -> Result<RoomWinnerBoard, String> {
        let mut boards = self.inner.lock().unwrap();
        let Some(board) = boards.get_mut(room_name) else {
            return Err("This room has no winner board yet".to_string());
        };
        let Some(record) = board.merges.last().cloned() else {
            return Err("There is no merge to undo".to_string());
        };
        rollover_locked(board, now);
        // Conflict: the merged-away name was used again after the merge
        // (a session settled since, or the pending session), so restoring
        // the old entries would collide with the fresh ones.
        let name_reused = board
            .sessions
            .iter()
            .filter(|s| s.settled_at > record.merged_at)
            .any(|s| s.entries.iter().any(|e| e.name == record.merge_name))
            || board.pending_players.contains(&record.merge_name)
            // The merge removed the merged-away history entry, so its
            // presence means games were recorded under that name since.
            || board.player_history.contains_key(&record.merge_name);
        if name_reused {
            return Err(format!(
                "\"{}\" has played new games since the merge, so it cannot be undone",
                record.merge_name
            ));
        }
        // Restore renamed sessions from pre-merge snapshots (matched by
        // settle timestamp + period; sessions settled after the merge
        // are untouched). Sessions that scrolled off the cap are skipped.
        for snapshot in &record.affected_sessions {
            if let Some(session) = board
                .sessions
                .iter_mut()
                .find(|s| s.settled_at == snapshot.settled_at && s.period == snapshot.period)
            {
                session.entries = snapshot.entries.clone();
            }
        }
        for i in &record.affected_champions {
            if let Some(champion) = board.champions.get_mut(*i) {
                if champion.name == record.keep_name {
                    champion.name = record.merge_name.clone();
                }
            }
        }
        // Restore the renamed recent games from their pre-merge snapshots.
        for snapshot in &record.affected_games {
            if let Some(game) = board
                .recent_games
                .iter_mut()
                .find(|g| g.game_index == snapshot.game_index)
            {
                game.per_player = snapshot.per_player.clone();
            }
        }
        // Long-term history, subtractively: games the kept player
        // recorded after the merge stay; the merged-away entry comes
        // back exactly as it was. History never rolls over, so unlike
        // the pools there is no period to skip.
        if !record.merge_history_before.is_empty() {
            if let Some(kept) = board.player_history.get_mut(&record.keep_name) {
                kept.subtract(&record.merge_history_before);
                if kept.is_empty() && record.keep_history_before.is_empty() {
                    board.player_history.remove(&record.keep_name);
                }
            }
            board.player_history.insert(
                record.merge_name.clone(),
                record.merge_history_before.clone(),
            );
        }
        recompute_pools(board);
        board.merges.pop();
        board.updated_at = now;

        let out = board.clone();
        if let Err(e) = save_to_disk_locked(&boards, &self.path) {
            error!(self.logger, "Failed to save winner boards to disk";
                "error" => format!("{e:?}"), "path" => self.path.display().to_string());
        }
        Ok(out)
    }

    /// Clear one period in a room (any player may do this, after
    /// confirming in the UI): its session records are dropped and the
    /// pools recomputed, so containing periods fold accordingly. The
    /// champions wall is untouched, and so is the long-term player
    /// history: clearing a period never erases career stats (there is
    /// deliberately no clear-everything for history). Merge records
    /// are cleared too: undoing after a clear would be meaningless.
    /// Returns the board.
    pub fn clear_board(&self, room_name: &str, period: PeriodKind) -> RoomWinnerBoard {
        self.clear_board_at(room_name, period, now_unix_secs())
    }

    /// [`clear_board`] with an explicit timestamp, so tests can drive
    /// period boundaries without waiting for the calendar.
    pub fn clear_board_at(&self, room_name: &str, period: PeriodKind, now: u64) -> RoomWinnerBoard {
        let mut boards = self.inner.lock().unwrap();
        let board = boards
            .entry(room_name.to_owned())
            .or_insert_with(|| RoomWinnerBoard::new(room_name.to_owned(), now));
        rollover_locked(board, now);
        let current = match period {
            PeriodKind::Month => board.month.period,
            PeriodKind::Quarter => board.quarter.period,
            PeriodKind::Year => board.year.period,
        };
        // Sessions are the source of truth: dropping the period's
        // sessions and recomputing folds the clear through every pool
        // containing them (clearing a month also reduces its quarter
        // and year). The champions wall is untouched.
        board.sessions.retain(|s| !current.contains_game(s.period));
        recompute_pools(board);
        // Drop the cleared period's games from the shared recent-games
        // detail as well; the other periods' games stay.
        board
            .recent_games
            .retain(|g| !current.contains_game(g.period));
        board.merges.clear();
        board.updated_at = now;
        let out = board.clone();
        if let Err(e) = save_to_disk_locked(&boards, &self.path) {
            error!(self.logger, "Failed to save winner boards to disk";
                "error" => format!("{e:?}"), "path" => self.path.display().to_string());
        }
        out
    }

    /// Best-effort save of all boards. Called periodically and after every
    /// recorded game; failures are logged, never fatal.
    pub fn save_to_disk(&self) {
        let boards = self.inner.lock().unwrap();
        if let Err(e) = save_to_disk_locked(&boards, &self.path) {
            error!(self.logger, "Failed to save winner boards to disk";
                "error" => format!("{e:?}"), "path" => self.path.display().to_string());
        }
    }
}

/// Write the whole board map to disk atomically: temp file in the same
/// directory, fsync, rename over the real file, fsync the directory.
fn save_to_disk_locked(
    boards: &HashMap<String, RoomWinnerBoard>,
    path: &Path,
) -> std::io::Result<()> {
    let json = serde_json::to_vec(boards)?;
    let tmp_path = PathBuf::from(format!("{}.tmp", path.display()));
    let mut f = fs::File::create(&tmp_path)?;
    f.write_all(&json)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp_path, path)?;
    if let Some(parent) = path.parent() {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use shengji_mechanics::types::{Number, Rank};
    use slog::o;

    fn test_logger() -> Logger {
        Logger::root(slog::Discard, o!())
    }

    fn unique_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "shengji-winner-board-test-{}-{}-{}.json",
            std::process::id(),
            tag,
            now_unix_secs()
        ))
    }

    fn sample_result() -> HashMap<String, PlayerGameFinishedResult> {
        use shengji_mechanics::types::Rank;
        let mut result = HashMap::new();
        result.insert(
            "Alice".to_string(),
            PlayerGameFinishedResult {
                won_game: true,
                is_defending: true,
                is_landlord: true,
                ranks_up: 1,
                confetti: false,
                rank: Rank::Number(shengji_mechanics::types::Number::Two),
                new_rank: Rank::Number(shengji_mechanics::types::Number::Three),
                points_collected: 100,
                tier_points: 1,
            },
        );
        result.insert(
            "Bob".to_string(),
            PlayerGameFinishedResult {
                won_game: true,
                is_defending: true,
                is_landlord: false,
                ranks_up: 1,
                confetti: false,
                rank: Rank::Number(shengji_mechanics::types::Number::Two),
                new_rank: Rank::Number(shengji_mechanics::types::Number::Three),
                points_collected: 90,
                tier_points: 1,
            },
        );
        result.insert(
            "Carol".to_string(),
            PlayerGameFinishedResult {
                won_game: false,
                is_defending: false,
                is_landlord: false,
                ranks_up: 0,
                confetti: false,
                rank: Rank::Number(shengji_mechanics::types::Number::Two),
                new_rank: Rank::Number(shengji_mechanics::types::Number::Two),
                points_collected: 40,
                tier_points: 0,
            },
        );
        result.insert(
            "Dave".to_string(),
            PlayerGameFinishedResult {
                won_game: false,
                is_defending: false,
                is_landlord: false,
                ranks_up: 0,
                confetti: false,
                rank: Rank::Number(shengji_mechanics::types::Number::Two),
                new_rank: Rank::Number(shengji_mechanics::types::Number::Two),
                points_collected: 30,
                tier_points: 0,
            },
        );
        result
    }

    /// A result map from (name, won, points_collected, tier_points).
    fn result_for(
        entries: &[(&str, bool, isize, i8)],
    ) -> HashMap<String, PlayerGameFinishedResult> {
        use shengji_mechanics::types::Rank;
        entries
            .iter()
            .map(|(name, won, points, tier)| {
                (
                    name.to_string(),
                    PlayerGameFinishedResult {
                        won_game: *won,
                        is_defending: *won,
                        is_landlord: false,
                        ranks_up: 0,
                        confetti: false,
                        rank: Rank::Number(shengji_mechanics::types::Number::Two),
                        new_rank: Rank::Number(shengji_mechanics::types::Number::Two),
                        points_collected: *points,
                        tier_points: *tier,
                    },
                )
            })
            .collect()
    }

    /// A second game where Alice plays under a new name (Alicia).
    fn alicia_result() -> HashMap<String, PlayerGameFinishedResult> {
        let mut second = sample_result();
        second.remove("Alice");
        second.insert(
            "Alicia".to_string(),
            PlayerGameFinishedResult {
                won_game: true,
                is_defending: true,
                is_landlord: true,
                ranks_up: 1,
                confetti: false,
                rank: shengji_mechanics::types::Rank::Number(shengji_mechanics::types::Number::Two),
                new_rank: shengji_mechanics::types::Rank::Number(
                    shengji_mechanics::types::Number::Three,
                ),
                points_collected: 80,
                tier_points: 2,
            },
        );
        second
    }

    /// A level number as a `Rank` (2..14; J = 11, Q = 12, K = 13, A = 14).
    fn level(n: isize) -> Rank {
        match n {
            2 => Rank::Number(Number::Two),
            3 => Rank::Number(Number::Three),
            4 => Rank::Number(Number::Four),
            5 => Rank::Number(Number::Five),
            6 => Rank::Number(Number::Six),
            7 => Rank::Number(Number::Seven),
            8 => Rank::Number(Number::Eight),
            9 => Rank::Number(Number::Nine),
            10 => Rank::Number(Number::Ten),
            11 => Rank::Number(Number::Jack),
            12 => Rank::Number(Number::Queen),
            13 => Rank::Number(Number::King),
            14 => Rank::Number(Number::Ace),
            _ => panic!("test level out of range: {}", n),
        }
    }

    /// A finished Finding Friends game from (name, won, pre-game rank,
    /// post-game rank). Per-game tier points are 0, as a real Finding
    /// Friends finish produces now (points come from the session
    /// settlement). `ranks_up` is 1 exactly when the player advanced in
    /// this game, so the fixture stays coherent.
    fn ff_result(
        entries: &[(&str, bool, Rank, Rank)],
    ) -> HashMap<String, PlayerGameFinishedResult> {
        entries
            .iter()
            .map(|(name, won, rank, new_rank)| {
                (
                    name.to_string(),
                    PlayerGameFinishedResult {
                        won_game: *won,
                        is_defending: *won,
                        is_landlord: false,
                        ranks_up: (*rank != *new_rank) as usize,
                        confetti: false,
                        rank: *rank,
                        new_rank: *new_rank,
                        points_collected: 0,
                        tier_points: 0,
                    },
                )
            })
            .collect()
    }

    /// Record a tractor night and settle it one second later.
    fn record_settle(
        store: &WinnerBoardStore,
        result: &HashMap<String, PlayerGameFinishedResult>,
        at: u64,
    ) {
        store.record_finished_game_at(
            "abcdefghijklmnop",
            result,
            GameModeSettings::Tractor,
            false,
            at,
        );
        store.settle_session_at("abcdefghijklmnop", at + 1);
    }

    // Fixed timestamps (UTC) so period boundaries are deterministic:
    // Nov 15, 2026 12:00; Dec 5, 2026 12:00; Dec 31, 2026 23:00;
    // Jan 1, 2027 00:30; Feb 1, 2027 00:00; Sep 30, 2026 12:00;
    // Oct 1, 2026 00:00.
    const NOV_2026: u64 = 1_794_744_000;
    const DEC_2026: u64 = 1_796_472_000;
    const DEC_31_2026: u64 = 1_798_758_000;
    const JAN_2027: u64 = 1_798_763_400;
    const FEB_2027: u64 = 1_801_440_000;
    const SEP_2026: u64 = 1_790_769_600;
    const OCT_2026: u64 = 1_790_812_800;

    #[test]
    fn record_and_reload_round_trips() {
        let path = unique_path("roundtrip");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        let board = store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        // Games alone do not credit the pools; settling the night does.
        assert_eq!(board.year.games, 0);
        assert!(board.year.players.is_empty());
        let board = store
            .settle_session_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        assert_eq!(board.year.games, 1);
        assert_eq!(board.month.period, Period::month(2026, 12));
        assert_eq!(board.quarter.period, Period::quarter(2026, 4));
        assert_eq!(board.year.period, Period::year(2026));
        assert_eq!(board.year.players["Alice"].nights, 1);
        assert_eq!(board.year.players["Alice"].firsts, 1);
        assert_eq!(board.year.players["Alice"].points, 1);
        assert_eq!(board.month.players["Alice"].points, 1);
        assert_eq!(board.quarter.players["Alice"].points, 1);
        assert_eq!(board.year.players["Carol"].firsts, 0);
        assert_eq!(board.year.players["Carol"].points, 0);
        assert_eq!(board.sessions.len(), 1);
        assert_eq!(board.recent_games.len(), 1);
        assert_eq!(board.recent_games[0].mode, "Tractor");
        assert_eq!(board.recent_games[0].period, Period::month(2026, 12));
        assert!(board.recent_games[0].landlord_won);
        assert!(!board.recent_games[0].ended_early);

        // A fresh store loaded from the same file sees the same board.
        let reloaded = WinnerBoardStore::load_from(path.clone(), test_logger());
        assert_eq!(
            reloaded.get_board_at("abcdefghijklmnop", DEC_2026),
            Some(board)
        );
        // A different room name has no board.
        assert_eq!(reloaded.get_board_at("0123456789abcdef", DEC_2026), None);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn multiple_games_accumulate_and_cap_recent() {
        let path = unique_path("accumulate");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        for _ in 0..(MAX_RECENT_GAMES + 5) {
            store.record_finished_game_at(
                "abcdefghijklmnop",
                &sample_result(),
                GameModeSettings::FindingFriends {
                    num_friends: Some(1),
                },
                true,
                DEC_2026,
            );
        }
        let board = store.get_board_at("abcdefghijklmnop", DEC_2026).unwrap();
        // Unsettled games do not accumulate board stats.
        assert_eq!(board.year.games, 0);
        assert!(board.year.players.is_empty());
        assert_eq!(board.recent_games.len(), MAX_RECENT_GAMES);
        assert_eq!(board.recent_games[0].game_index, 6);
        assert_eq!(
            board.recent_games[MAX_RECENT_GAMES - 1].game_index,
            (MAX_RECENT_GAMES + 5) as u64
        );
        assert!(board.recent_games.iter().all(|g| g.ended_early));
        assert!(board
            .recent_games
            .iter()
            .all(|g| g.mode == "FindingFriends"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn clear_board_resets_only_the_selected_period() {
        let path = unique_path("clear");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        store.record_finished_game_at(
            "0123456789abcdef",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        store.settle_session_at("abcdefghijklmnop", DEC_2026);
        store.settle_session_at("0123456789abcdef", DEC_2026);
        let cleared = store.clear_board_at("abcdefghijklmnop", PeriodKind::Month, DEC_2026);
        assert_eq!(cleared.month.games, 0);
        assert!(cleared.month.players.is_empty());
        // Clearing the month folds through quarter and year (sessions
        // are the source of truth), and its games leave recent detail.
        assert_eq!(cleared.quarter.games, 0);
        assert_eq!(cleared.year.games, 0);
        assert!(cleared.recent_games.is_empty());
        assert!(cleared.champions.is_empty());
        // The other room is untouched.
        assert_eq!(
            store
                .get_board_at("0123456789abcdef", DEC_2026)
                .map(|b| b.year.games),
            Some(1)
        );
        // Clearing persists across reload.
        let reloaded = WinnerBoardStore::load_from(path.clone(), test_logger());
        assert_eq!(
            reloaded
                .get_board_at("abcdefghijklmnop", DEC_2026)
                .map(|b| b.month.games),
            Some(0)
        );
        assert_eq!(
            reloaded
                .get_board_at("abcdefghijklmnop", DEC_2026)
                .map(|b| b.year.games),
            Some(0)
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn clear_board_keeps_champions_wall() {
        let path = unique_path("clear-champions");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        // A January game crowns the December champions.
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            JAN_2027,
        );
        assert_eq!(
            store
                .get_board_at("abcdefghijklmnop", JAN_2027)
                .unwrap()
                .champions
                .len(),
            // Alice + Bob co-champions for month, quarter, and year.
            6
        );
        // Clearing the year pool does not touch the wall.
        let cleared = store.clear_board_at("abcdefghijklmnop", PeriodKind::Year, JAN_2027);
        assert_eq!(cleared.year.games, 0);
        assert_eq!(cleared.champions.len(), 6);
        assert_eq!(cleared.month.games, 0);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rollover_month_crowns_champions_and_resets_pools() {
        let path = unique_path("rollover-month");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        // December tractor night: final game winners Bob + Dave.
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &result_for(&[
                ("Alice", true, 100, 2),
                ("Bob", true, 90, 1),
                ("Carol", false, 40, 0),
                ("Dave", false, 30, 0),
            ]),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &result_for(&[
                ("Alice", false, 10, 0),
                ("Bob", true, 80, 1),
                ("Carol", false, 40, 0),
                ("Dave", true, 30, 1),
            ]),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        // A January game rolls all three pools over (Dec -> Jan is a new
        // month, quarter, and year) and crowns three champions.
        let board = store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            JAN_2027,
        );
        // Bob and Dave co-champions (1 pt each) for month/quarter/year.
        assert_eq!(board.champions.len(), 6);
        assert_eq!(board.champions[0].period, Period::month(2026, 12));
        assert_eq!(board.champions[0].name, "Bob");
        assert_eq!(board.champions[0].points, 1);
        assert_eq!(board.champions[0].firsts, 1);
        assert_eq!(board.champions[0].nights, 1);
        assert_eq!(board.champions[1].name, "Dave");
        assert_eq!(board.champions[2].period, Period::quarter(2026, 4));
        assert_eq!(board.champions[4].period, Period::year(2026));
        // January game is recorded but not yet settled.
        assert_eq!(board.month.games, 0);
        assert_eq!(board.month.period, Period::month(2027, 1));
        assert_eq!(board.quarter.games, 0);
        assert_eq!(board.quarter.period, Period::quarter(2027, 1));
        assert_eq!(board.year.games, 0);
        assert_eq!(board.year.period, Period::year(2027));
        // The game counter restarted with the year.
        assert_eq!(board.recent_games.back().unwrap().game_index, 1);
        // The crowning persists across reload.
        let reloaded = WinnerBoardStore::load_from(path.clone(), test_logger());
        assert_eq!(
            reloaded
                .get_board_at("abcdefghijklmnop", JAN_2027)
                .unwrap()
                .champions
                .len(),
            6
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rollover_quarter_only_keeps_year_pool() {
        let path = unique_path("rollover-quarter");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            SEP_2026,
        );
        let board = store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            OCT_2026,
        );
        // September (month) and Q3 (quarter) champions were crowned; the
        // year pool kept accumulating across the quarter boundary.
        // Alice + Bob co-champions for September and Q3.
        assert_eq!(board.champions.len(), 4);
        assert_eq!(board.champions[0].period, Period::month(2026, 9));
        assert_eq!(board.champions[2].period, Period::quarter(2026, 3));
        assert_eq!(board.month.games, 0);
        assert_eq!(board.quarter.games, 0);
        // Year pool kept the September session across the boundary.
        assert_eq!(board.year.games, 1);
        assert_eq!(board.year.players["Alice"].nights, 1);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rollover_skipped_month_has_no_champion() {
        let path = unique_path("rollover-skip");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        // Nobody played in January; the next game is in February. Only
        // December, Q4, and 2026 are crowned — no January champion.
        let board = store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            FEB_2027,
        );
        assert_eq!(board.champions.len(), 6);
        assert!(board
            .champions
            .iter()
            .all(|c| c.period != Period::month(2027, 1)));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn crowning_waits_for_first_settle_of_new_period() {
        let path = unique_path("rollover-join");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_31_2026,
        );
        // Joining/reading in January does not crown yet.
        let board = store.get_board_at("abcdefghijklmnop", JAN_2027).unwrap();
        assert_eq!(board.champions.len(), 0);
        // First settle of the new period settles December, then crowns
        // its co-champions (Alice + Bob) for month/quarter/year.
        let board = store
            .settle_session_at("abcdefghijklmnop", JAN_2027)
            .unwrap();
        assert_eq!(board.champions.len(), 6);
        assert_eq!(board.month.period, Period::month(2027, 1));
        assert_eq!(board.month.games, 0);
        assert_eq!(board.year.games, 0);
        let reloaded = WinnerBoardStore::load_from(path.clone(), test_logger());
        assert_eq!(
            reloaded
                .get_board_at("abcdefghijklmnop", JAN_2027)
                .unwrap()
                .champions
                .len(),
            6
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn merge_players_sums_stats_and_renames_history() {
        let path = unique_path("merge");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        // Game 1: Alice + Bob. Game 2: Alicia (Alice's new name) + Bob.
        record_settle(&store, &sample_result(), DEC_2026);
        record_settle(&store, &alicia_result(), DEC_2026 + 3600);

        let board = store
            .merge_players_at("abcdefghijklmnop", "Alicia", "Alice", DEC_2026)
            .unwrap();
        assert_eq!(board.year.games, 2);
        for pool in [&board.month, &board.quarter, &board.year] {
            assert!(!pool.players.contains_key("Alice"));
            let alicia = &pool.players["Alicia"];
            assert_eq!(alicia.nights, 2);
            assert_eq!(alicia.firsts, 2);
            assert_eq!(alicia.points, 2);
            assert_eq!(pool.players["Bob"].nights, 2);
        }
        // Game 1's detail now lists Alicia instead of Alice.
        assert!(board.recent_games[0]
            .per_player
            .iter()
            .any(|p| p.name == "Alicia" && p.points_collected == 100));
        assert!(board
            .recent_games
            .iter()
            .all(|g| g.per_player.iter().all(|p| p.name != "Alice")));

        // The merge persists across reload.
        let reloaded = WinnerBoardStore::load_from(path.clone(), test_logger());
        let reloaded_board = reloaded.get_board_at("abcdefghijklmnop", DEC_2026).unwrap();
        assert_eq!(reloaded_board, board);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn merge_players_rejects_bad_names() {
        let path = unique_path("merge-bad");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        assert!(store
            .merge_players_at("abcdefghijklmnop", "Alice", "Alice", DEC_2026)
            .is_err());
        assert!(store
            .merge_players_at("abcdefghijklmnop", "Alice", "Nobody", DEC_2026)
            .is_err());
        assert!(store
            .merge_players_at("abcdefghijklmnop", "Nobody", "Alice", DEC_2026)
            .is_err());
        assert!(store
            .merge_players_at("0123456789abcdef", "Alice", "Bob", DEC_2026)
            .is_err());
        // Failed merges leave the board unchanged.
        assert_eq!(
            store
                .get_board_at("abcdefghijklmnop", DEC_2026)
                .map(|b| b.year.players.len()),
            Some(0)
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn undo_merge_restores_stats_and_history() {
        let path = unique_path("undo");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        record_settle(&store, &sample_result(), DEC_2026);
        record_settle(&store, &alicia_result(), DEC_2026 + 3600);
        let before_merge = store.get_board_at("abcdefghijklmnop", DEC_2026).unwrap();

        let merged = store
            .merge_players_at("abcdefghijklmnop", "Alicia", "Alice", DEC_2026)
            .unwrap();
        assert_eq!(merged.year.players["Alicia"].nights, 2);
        assert_eq!(merged.merges.len(), 1);

        let undone = store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        assert!(undone.merges.is_empty());
        // Both entries are back exactly as before the merge, in all pools.
        assert_eq!(undone.month.players, before_merge.month.players);
        assert_eq!(undone.quarter.players, before_merge.quarter.players);
        assert_eq!(undone.year.players, before_merge.year.players);
        assert_eq!(undone.recent_games, before_merge.recent_games);
        assert_eq!(undone.year.games, before_merge.year.games);
        // Game 1's detail lists Alice again.
        assert!(undone.recent_games[0]
            .per_player
            .iter()
            .any(|p| p.name == "Alice" && p.points_collected == 100));
        // The undo persists across reload.
        let reloaded = WinnerBoardStore::load_from(path.clone(), test_logger());
        assert_eq!(
            reloaded.get_board_at("abcdefghijklmnop", DEC_2026).unwrap(),
            undone
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn undo_merge_keeps_games_played_after_merge() {
        let path = unique_path("undo-later");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        record_settle(&store, &sample_result(), DEC_2026);
        record_settle(&store, &alicia_result(), DEC_2026 + 3600);
        store
            .merge_players_at("abcdefghijklmnop", "Alicia", "Alice", DEC_2026)
            .unwrap();
        // Game 3: Alicia plays again (and loses) under the kept name.
        let mut third = sample_result();
        third.remove("Alice");
        third.insert(
            "Alicia".to_string(),
            PlayerGameFinishedResult {
                won_game: false,
                is_defending: false,
                is_landlord: false,
                ranks_up: 0,
                confetti: false,
                rank: shengji_mechanics::types::Rank::Number(shengji_mechanics::types::Number::Two),
                new_rank: shengji_mechanics::types::Rank::Number(
                    shengji_mechanics::types::Number::Two,
                ),
                points_collected: 10,
                tier_points: 0,
            },
        );
        record_settle(&store, &third, DEC_2026 + 7200);
        assert_eq!(
            store
                .get_board_at("abcdefghijklmnop", DEC_2026)
                .unwrap()
                .year
                .players["Alicia"]
                .nights,
            3
        );

        let undone = store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        // Alicia keeps the post-merge night: 2 nights, 1 first, 1 pt.
        assert_eq!(undone.year.players["Alicia"].nights, 2);
        assert_eq!(undone.year.players["Alicia"].firsts, 1);
        assert_eq!(undone.year.players["Alicia"].points, 1);
        // Alice is restored to her pre-merge entry.
        assert_eq!(undone.year.players["Alice"].nights, 1);
        assert_eq!(undone.year.players["Alice"].points, 1);
        // Game 3's detail is untouched by the undo.
        assert!(undone.recent_games[2]
            .per_player
            .iter()
            .any(|p| p.name == "Alicia" && p.points_collected == 10));
        assert_eq!(undone.year.games, 3);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn undo_merge_conflicts_when_name_reused() {
        let path = unique_path("undo-conflict");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        record_settle(&store, &sample_result(), DEC_2026);
        record_settle(&store, &alicia_result(), DEC_2026 + 3600);
        store
            .merge_players_at("abcdefghijklmnop", "Alicia", "Alice", DEC_2026)
            .unwrap();
        // Game 3: someone plays under the merged-away name again.
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );

        let err = store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026)
            .unwrap_err();
        assert!(err.contains("Alice"));
        let board = store.get_board_at("abcdefghijklmnop", DEC_2026).unwrap();
        assert_eq!(board.merges.len(), 1);
        assert!(board.pending_players.contains(&"Alice".to_string()));
        assert_eq!(board.year.players["Alicia"].nights, 2);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn undo_merge_nothing_to_undo() {
        let path = unique_path("undo-empty");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        assert!(store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026)
            .is_err());
        // No board at all for this room.
        assert!(store
            .undo_last_merge_at("0123456789abcdef", DEC_2026)
            .is_err());
        // Undoing twice: the second undo has nothing left to undo.
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &alicia_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        store
            .merge_players_at("abcdefghijklmnop", "Alicia", "Alice", DEC_2026)
            .unwrap();
        assert!(store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026)
            .is_ok());
        assert!(store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026)
            .is_err());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn undo_merge_lifo_order() {
        let path = unique_path("undo-lifo");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        record_settle(&store, &sample_result(), DEC_2026);
        record_settle(&store, &alicia_result(), DEC_2026 + 3600);
        store
            .merge_players_at("abcdefghijklmnop", "Alicia", "Alice", DEC_2026)
            .unwrap();
        // Game 3: Alicia changes name again, to Alison.
        let mut third = sample_result();
        third.remove("Alice");
        third.insert(
            "Alison".to_string(),
            PlayerGameFinishedResult {
                won_game: true,
                is_defending: true,
                is_landlord: true,
                ranks_up: 1,
                confetti: false,
                rank: shengji_mechanics::types::Rank::Number(shengji_mechanics::types::Number::Two),
                new_rank: shengji_mechanics::types::Rank::Number(
                    shengji_mechanics::types::Number::Three,
                ),
                points_collected: 70,
                tier_points: 1,
            },
        );
        record_settle(&store, &third, DEC_2026 + 7200);
        store
            .merge_players_at("abcdefghijklmnop", "Alison", "Alicia", DEC_2026)
            .unwrap();
        assert_eq!(
            store
                .get_board_at("abcdefghijklmnop", DEC_2026)
                .unwrap()
                .merges
                .len(),
            2
        );

        // First undo pops the latest merge (Alicia -> Alison).
        let undone = store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        assert_eq!(undone.merges.len(), 1);
        assert_eq!(undone.year.players["Alison"].nights, 1);
        assert_eq!(undone.year.players["Alicia"].nights, 2);
        // The earlier merge is now the latest and can be undone too.
        let undone = store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        assert!(undone.merges.is_empty());
        assert_eq!(undone.year.players["Alice"].nights, 1);
        assert_eq!(undone.year.players["Alicia"].nights, 1);
        assert_eq!(undone.year.players["Alison"].nights, 1);
        assert_eq!(undone.year.players["Bob"].nights, 3);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn undo_after_rollover_skips_rolled_pools() {
        let path = unique_path("undo-rollover");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        record_settle(&store, &sample_result(), DEC_2026);
        record_settle(&store, &alicia_result(), DEC_2026 + 3600);
        store
            .merge_players_at("abcdefghijklmnop", "Alicia", "Alice", DEC_2026)
            .unwrap();
        // A January game rolls over: Alicia and Bob (2 pts each) are
        // co-champions of month, quarter and year.
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &alicia_result(),
            GameModeSettings::Tractor,
            false,
            JAN_2027,
        );
        let board = store.get_board_at("abcdefghijklmnop", JAN_2027).unwrap();
        assert_eq!(board.champions.len(), 6);

        // Undo restores the December session records (Alice is back in
        // them); January pools stay empty (game unsettled) and the
        // crowned champions are permanent.
        let undone = store
            .undo_last_merge_at("abcdefghijklmnop", JAN_2027)
            .unwrap();
        assert!(undone.merges.is_empty());
        assert!(undone.year.players.is_empty());
        assert_eq!(undone.champions.len(), 6);
        assert!(undone.sessions[0].entries.iter().any(|e| e.name == "Alice"));
        // Game 1's detail lists Alice again.
        assert!(undone.recent_games[0]
            .per_player
            .iter()
            .any(|p| p.name == "Alice" && p.points_collected == 100));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn merge_across_periods_and_undo() {
        let path = unique_path("merge-periods");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        // Alice plays in November; Alicia (her new name) plays in December
        // (same quarter and year, so the quarter and year pools still hold
        // Alice's November games; only the month pool has rolled over).
        record_settle(&store, &sample_result(), NOV_2026);
        record_settle(&store, &alicia_result(), DEC_2026);
        // November co-champions Alice and Bob were crowned when the
        // December game recorded.
        assert_eq!(
            store
                .get_board_at("abcdefghijklmnop", DEC_2026)
                .unwrap()
                .champions
                .len(),
            2
        );
        // Merging folds Alice's November stats into Alicia in the quarter
        // and year pools; the December month pool only ever saw Alicia.
        // (Alice's quarter points are 3, not 1: recording the December
        // game auto-settled the unsettled November session first,
        // awarding her 2 points in the quarter pool.)
        let merged = store
            .merge_players_at("abcdefghijklmnop", "Alicia", "Alice", DEC_2026)
            .unwrap();
        assert_eq!(merged.month.players["Alicia"].nights, 1);
        assert!(!merged.month.players.contains_key("Alice"));
        assert_eq!(merged.quarter.players["Alicia"].nights, 2);
        assert_eq!(merged.quarter.players["Alicia"].firsts, 2);
        assert_eq!(merged.quarter.players["Alicia"].points, 2);
        assert!(!merged.quarter.players.contains_key("Alice"));
        assert_eq!(merged.year.players["Alicia"].nights, 2);
        assert!(!merged.year.players.contains_key("Alice"));
        // Undo restores Alice in the quarter and year pools; the month
        // pool is untouched (Alice never played in December).
        let undone = store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        assert!(undone.merges.is_empty());
        assert_eq!(undone.month.players["Alicia"].nights, 1);
        assert!(!undone.month.players.contains_key("Alice"));
        assert_eq!(undone.quarter.players["Alice"].nights, 1);
        assert_eq!(undone.quarter.players["Alicia"].nights, 1);
        assert_eq!(undone.year.players["Alice"].nights, 1);
        assert!(undone.recent_games[0]
            .per_player
            .iter()
            .any(|p| p.name == "Alice" && p.points_collected == 100));
        // The November champion stays crowned: undo does not uncrown.
        assert_eq!(undone.champions.len(), 2);
        assert_eq!(undone.champions[0].name, "Alice");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn old_format_file_reads_as_empty_board() {
        let path = unique_path("old-format");
        // A board written by the pre-champions code: one cumulative
        // `players` map and a `games_recorded` counter, no pools.
        fs::write(
            &path,
            br#"{"abcdefghijklmnop":{"room_name":"abcdefghijklmnop","players":{"Alice":{"name":"Alice","games":2,"wins":1,"points":3,"last_played_game":2}},"games_recorded":2,"recent_games":[],"version":1}}"#,
        )
        .unwrap();
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        // The old cumulative stats do not map onto periods: the board
        // starts empty, in the current periods, and records fine.
        let board = store.get_board_at("abcdefghijklmnop", DEC_2026).unwrap();
        assert!(board.month.players.is_empty());
        assert!(board.year.players.is_empty());
        assert_eq!(board.month.period, Period::default());
        let recorded = store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        assert_eq!(recorded.month.period, Period::month(2026, 12));
        assert!(recorded.year.players.is_empty());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn corrupt_file_starts_empty_and_is_backed_up() {
        let path = unique_path("corrupt");
        fs::write(&path, b"{not valid json").unwrap();
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        assert_eq!(store.get_board("abcdefghijklmnop"), None);
        // The corrupt file was renamed aside, not deleted.
        assert!(!path.exists());
        let backup_prefix = format!("{}.corrupt-", path.display());
        let backed_up = fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .any(|e| e.path().display().to_string().starts_with(&backup_prefix));
        assert!(backed_up, "expected a .corrupt-* backup file");
        // Clean up the backup.
        for e in fs::read_dir(std::env::temp_dir()).unwrap().flatten() {
            if e.path().display().to_string().starts_with(&backup_prefix) {
                let _ = fs::remove_file(e.path());
            }
        }
    }

    #[test]
    fn missing_file_starts_empty() {
        let path = unique_path("missing");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        assert_eq!(store.get_board("abcdefghijklmnop"), None);
    }

    #[test]
    fn settle_session_awards_anchor_points_once() {
        let path = unique_path("settle-once");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        let ff = GameModeSettings::FindingFriends {
            num_friends: Some(1),
        };
        // Two games: Alice climbs 8 -> 9 -> 10, Bob stays 8, Carol
        // climbs 6 -> 7, Dave stays 5.
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &ff_result(&[
                ("Alice", true, level(8), level(9)),
                ("Bob", true, level(8), level(8)),
                ("Carol", false, level(6), level(6)),
                ("Dave", false, level(5), level(5)),
            ]),
            ff,
            false,
            DEC_2026,
        );
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &ff_result(&[
                ("Alice", true, level(9), level(10)),
                ("Bob", false, level(8), level(8)),
                ("Carol", true, level(6), level(7)),
                ("Dave", false, level(5), level(5)),
            ]),
            ff,
            false,
            DEC_2026,
        );
        // No per-game points in Finding Friends yet.
        let before = store.get_board_at("abcdefghijklmnop", DEC_2026).unwrap();
        assert!(before.year.players.values().all(|p| p.points == 0));
        // Settle: levels [10, 8, 7, 5] -> Alice 2, Bob 1, Carol 1, Dave 0.
        let settled = store
            .settle_session_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        assert_eq!(settled.last_settle_at, DEC_2026);
        assert_eq!(settled.last_game_at, DEC_2026);
        for pool in [&settled.month, &settled.quarter, &settled.year] {
            assert_eq!(pool.players["Alice"].points, 2);
            assert_eq!(pool.players["Bob"].points, 1);
            assert_eq!(pool.players["Carol"].points, 1);
            assert_eq!(pool.players["Dave"].points, 0);
            // One night for everyone; Alice finished first.
            assert_eq!(pool.players["Alice"].nights, 1);
            assert_eq!(pool.players["Alice"].firsts, 1);
            assert_eq!(pool.players["Bob"].firsts, 0);
            assert_eq!(pool.players["Dave"].nights, 1);
        }
        // Settling again with nothing new played is a no-op.
        let again = store
            .settle_session_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        assert_eq!(again.year.players["Alice"].points, 2);
        assert_eq!(again.year.players["Bob"].points, 1);
        assert_eq!(again.last_settle_at, DEC_2026);
        // A room with no board has nothing to settle.
        assert_eq!(store.settle_session_at("0123456789abcdef", DEC_2026), None);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn settle_session_early_leaver_included() {
        // A player who leaves after the first game is common at first:
        // they still settle on the level of that game.
        let path = unique_path("settle-leaver");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        let ff = GameModeSettings::FindingFriends {
            num_friends: Some(1),
        };
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &ff_result(&[
                ("Alice", true, level(8), level(9)),
                ("Bob", true, level(8), level(8)),
                ("Carol", false, level(6), level(6)),
                ("Dave", false, level(5), level(5)),
            ]),
            ff,
            false,
            DEC_2026,
        );
        // Game 2 without Dave: he left after game 1.
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &ff_result(&[
                ("Alice", true, level(9), level(10)),
                ("Bob", false, level(8), level(8)),
                ("Carol", true, level(6), level(7)),
            ]),
            ff,
            false,
            DEC_2026,
        );
        let settled = store
            .settle_session_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        // Dave's game-1 level (5) is still in the computation: without
        // it the median would be 8 and Carol would score 0, not 1.
        assert_eq!(settled.year.players["Carol"].points, 1);
        assert_eq!(settled.year.players["Alice"].points, 2);
        assert_eq!(settled.year.players["Bob"].points, 1);
        assert_eq!(settled.year.players["Dave"].points, 0);
        assert_eq!(settled.year.players["Dave"].nights, 1);
        assert_eq!(settled.year.players["Alice"].nights, 1);
        assert_eq!(settled.year.players["Alice"].firsts, 1);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn settle_uses_post_advancement_rank() {
        // The settle must tier on the level AFTER the game, not the
        // pre-game rank in `PlayerGameFinishedResult.rank`: Alice
        // advanced 7 -> 8 in this game, so she settles as an 8 (2
        // points), not as a 7 (which would be 1 point).
        let path = unique_path("settle-new-rank");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &ff_result(&[
                ("Alice", true, level(7), level(8)),
                ("Bob", true, level(8), level(8)),
                ("Carol", false, level(8), level(8)),
                ("Dave", false, level(5), level(5)),
            ]),
            GameModeSettings::FindingFriends {
                num_friends: Some(1),
            },
            false,
            DEC_2026,
        );
        let settled = store
            .settle_session_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        assert_eq!(settled.year.players["Alice"].points, 2);
        assert_eq!(settled.year.players["Bob"].points, 2);
        assert_eq!(settled.year.players["Carol"].points, 2);
        assert_eq!(settled.year.players["Dave"].points, 0);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn settle_session_excludes_merged_away_name() {
        let path = unique_path("settle-merged");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &ff_result(&[
                ("Alice", true, level(8), level(9)),
                ("Bob", true, level(8), level(8)),
                ("Carol", false, level(6), level(6)),
                ("Dave", false, level(5), level(5)),
            ]),
            GameModeSettings::FindingFriends {
                num_friends: Some(1),
            },
            false,
            DEC_2026,
        );
        // Dave changes name to Carol's entry: keep Carol.
        store
            .merge_players_at("abcdefghijklmnop", "Carol", "Dave", DEC_2026)
            .unwrap();
        let settled = store
            .settle_session_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        // Levels [9, 8, 6] -> Alice 2, Bob 1, Carol 0; Dave is gone and
        // the settle must not resurrect him in any pool.
        assert_eq!(settled.year.players["Alice"].points, 2);
        assert_eq!(settled.year.players["Bob"].points, 1);
        assert_eq!(settled.year.players["Carol"].points, 0);
        for pool in [&settled.month, &settled.quarter, &settled.year] {
            assert!(!pool.players.contains_key("Dave"));
        }
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn lazy_auto_settle_after_idle_gap() {
        let path = unique_path("auto-settle");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        let ff = GameModeSettings::FindingFriends {
            num_friends: Some(1),
        };
        // Session 1: two games in the evening.
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &ff_result(&[
                ("Alice", true, level(8), level(9)),
                ("Bob", true, level(8), level(8)),
                ("Carol", false, level(6), level(6)),
                ("Dave", false, level(5), level(5)),
            ]),
            ff,
            false,
            DEC_2026,
        );
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &ff_result(&[
                ("Alice", false, level(9), level(9)),
                ("Bob", false, level(8), level(8)),
                ("Carol", true, level(6), level(7)),
                ("Dave", false, level(5), level(5)),
            ]),
            ff,
            false,
            DEC_2026,
        );
        // 7 hours later the next game starts a new session: the previous
        // session auto-settles first, on the OLD levels [9, 8, 7, 5].
        let after_gap = store.record_finished_game_at(
            "abcdefghijklmnop",
            &ff_result(&[
                ("Alice", true, level(9), level(10)),
                ("Bob", false, level(8), level(8)),
                ("Carol", false, level(7), level(7)),
                ("Dave", true, level(5), level(6)),
            ]),
            ff,
            false,
            DEC_2026 + 7 * 3600,
        );
        assert_eq!(after_gap.year.players["Alice"].points, 2);
        assert_eq!(after_gap.year.players["Bob"].points, 1);
        assert_eq!(after_gap.year.players["Carol"].points, 1);
        assert_eq!(after_gap.year.players["Dave"].points, 0);
        assert_eq!(after_gap.year.players["Alice"].nights, 1);
        assert_eq!(after_gap.last_settle_at, DEC_2026 + 7 * 3600);
        assert_eq!(after_gap.last_game_at, DEC_2026 + 7 * 3600);
        // One hour later: same session continues, no second auto-settle.
        let an_hour_later = store.record_finished_game_at(
            "abcdefghijklmnop",
            &ff_result(&[
                ("Alice", false, level(10), level(10)),
                ("Bob", false, level(8), level(8)),
                ("Carol", false, level(7), level(7)),
                ("Dave", false, level(6), level(6)),
            ]),
            ff,
            false,
            DEC_2026 + 8 * 3600,
        );
        assert_eq!(an_hour_later.year.players["Alice"].points, 2);
        assert_eq!(an_hour_later.year.players["Alice"].nights, 1);
        assert_eq!(an_hour_later.last_settle_at, DEC_2026 + 7 * 3600);
        // Manual settle now awards the new session once, on the latest
        // levels [10, 8, 7, 6]: Alice 2, Bob 1, Carol 1, Dave 0.
        let settled = store
            .settle_session_at("abcdefghijklmnop", DEC_2026 + 8 * 3600)
            .unwrap();
        assert_eq!(settled.year.players["Alice"].points, 4);
        assert_eq!(settled.year.players["Bob"].points, 2);
        assert_eq!(settled.year.players["Carol"].points, 2);
        assert_eq!(settled.year.players["Dave"].points, 0);
        // And settling again right away changes nothing.
        let again = store
            .settle_session_at("abcdefghijklmnop", DEC_2026 + 8 * 3600)
            .unwrap();
        assert_eq!(again.year.players["Alice"].points, 4);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn lazy_auto_settle_short_gap_does_not_trigger() {
        let path = unique_path("auto-settle-short");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        let ff = GameModeSettings::FindingFriends {
            num_friends: Some(1),
        };
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &ff_result(&[
                ("Alice", true, level(8), level(9)),
                ("Bob", true, level(8), level(8)),
                ("Carol", false, level(6), level(6)),
                ("Dave", false, level(5), level(5)),
            ]),
            ff,
            false,
            DEC_2026,
        );
        // 3 hours later is still the same session: no auto-settle.
        let board = store.record_finished_game_at(
            "abcdefghijklmnop",
            &ff_result(&[
                ("Alice", false, level(9), level(9)),
                ("Bob", false, level(8), level(8)),
                ("Carol", false, level(6), level(6)),
                ("Dave", false, level(5), level(5)),
            ]),
            ff,
            false,
            DEC_2026 + 3 * 3600,
        );
        assert!(board.year.players.is_empty());
        assert_eq!(board.last_settle_at, 0);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn history_accumulates_per_game_and_survives_reload() {
        let path = unique_path("history-accumulate");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        // Two finished games in one night: history counts both,
        // even though the pools only score at settle.
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        let board = store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026 + 60,
        );
        let alice = &board.player_history["Alice"];
        assert_eq!(alice.games, 2);
        assert_eq!(alice.wins, 2);
        assert_eq!(alice.games_defending, 2);
        assert_eq!(alice.wins_defending, 2);
        assert_eq!(alice.games_landlord, 2);
        assert_eq!(alice.wins_landlord, 2);
        assert_eq!(alice.ranks_up, 2);
        let carol = &board.player_history["Carol"];
        assert_eq!(carol.games, 2);
        assert_eq!(carol.wins, 0);
        assert_eq!(carol.games_defending, 0);
        // Reloading from disk (server restart) neither loses nor
        // double-counts: totals are persisted, not replayed.
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        let board = store
            .get_board_at("abcdefghijklmnop", DEC_2026 + 120)
            .unwrap();
        assert_eq!(board.player_history["Alice"].games, 2);
        assert_eq!(board.version, 3);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn history_merge_sums_and_undo_restores() {
        let path = unique_path("history-merge");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &alicia_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026 + 60,
        );
        // Alice: 1 landlord win; Alicia: 1 landlord win. Merge sums.
        let board = store
            .merge_players_at("abcdefghijklmnop", "Alice", "Alicia", DEC_2026 + 120)
            .unwrap();
        assert!(!board.player_history.contains_key("Alicia"));
        let alice = &board.player_history["Alice"];
        assert_eq!(alice.games, 2);
        assert_eq!(alice.wins, 2);
        assert_eq!(alice.games_landlord, 2);
        assert_eq!(alice.ranks_up, 2);
        // A game played after the merge stays with the kept name on undo.
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026 + 180,
        );
        let board = store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026 + 240)
            .unwrap();
        assert_eq!(board.player_history["Alice"].games, 2);
        assert_eq!(board.player_history["Alicia"].games, 1);
        assert_eq!(board.player_history["Alicia"].wins_landlord, 1);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn history_survives_rollover_and_clear() {
        let path = unique_path("history-rollover");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        record_settle(&store, &sample_result(), DEC_31_2026);
        // First game of the new year: pools roll over, history does not.
        let board = store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            JAN_2027,
        );
        assert_eq!(board.player_history["Alice"].games, 2);
        assert_eq!(board.year.period, Period::year(2027));
        // Clearing the year (or any period) keeps career history.
        let board = store.clear_board_at("abcdefghijklmnop", PeriodKind::Year, JAN_2027 + 60);
        assert_eq!(board.player_history["Alice"].games, 2);
        assert_eq!(board.player_history["Alice"].wins, 2);
        let board = store.clear_board_at("abcdefghijklmnop", PeriodKind::Month, JAN_2027 + 120);
        assert_eq!(board.player_history["Alice"].games, 2);
        let _ = fs::remove_file(&path);
    }
}
