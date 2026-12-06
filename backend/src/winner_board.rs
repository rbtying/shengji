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

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use slog::{error, info, Logger};

use shengji_core::game_state::play_phase::PlayerGameFinishedResult;
use shengji_core::settings::GameModeSettings;
use shengji_core::winner_board::pick_champion;
use shengji_core::winner_board::{
    Champion, GameBoardEntry, MergePoolSnapshot, MergeRecord, Period, PeriodKind, PeriodPool,
    PlayerBoardStats, PlayerGameBoard, RoomWinnerBoard, MAX_CHAMPIONS, MAX_MERGE_RECORDS,
    MAX_RECENT_GAMES,
};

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

/// Crown one pool's champion onto the wall. An empty pool (a period
/// nobody played in) has no champion.
fn crown_pool(board: &mut RoomWinnerBoard, kind: PeriodKind, now: u64) {
    let (period, winner) = {
        let pool = match kind {
            PeriodKind::Month => &board.month,
            PeriodKind::Quarter => &board.quarter,
            PeriodKind::Year => &board.year,
        };
        if pool.is_empty() {
            return;
        }
        (pool.period, pick_champion(&pool.players))
    };
    if let Some(winner) = winner {
        board.champions.push(Champion {
            period,
            name: winner.name.clone(),
            points: winner.points,
            wins: winner.wins,
            games: winner.games,
            crowned_at: now,
        });
        while board.champions.len() > MAX_CHAMPIONS {
            board.champions.remove(0);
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
    changed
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
    /// Rolls over first: a player joining in a new month sees the fresh
    /// month and any newly crowned champion.
    pub fn get_board(&self, room_name: &str) -> Option<RoomWinnerBoard> {
        self.get_board_at(room_name, now_unix_secs())
    }

    /// [`get_board`] with an explicit timestamp, so tests can drive
    /// period boundaries without waiting for the calendar.
    pub fn get_board_at(&self, room_name: &str, now: u64) -> Option<RoomWinnerBoard> {
        let mut boards = self.inner.lock().unwrap();
        let (out, changed) = {
            let board = boards.get_mut(room_name)?;
            let changed = rollover_locked(board, now);
            if changed {
                board.updated_at = now;
            }
            (board.clone(), changed)
        };
        if changed {
            if let Err(e) = save_to_disk_locked(&boards, &self.path) {
                error!(self.logger, "Failed to save winner boards to disk";
                    "error" => format!("{e:?}"), "path" => self.path.display().to_string());
            }
        }
        Some(out)
    }

    /// Record one finished game and persist. Returns the updated board.
    ///
    /// `result` is the `GameFinished` result map (keyed by player name).
    /// The landlord team's win is derived from any player's
    /// `(won_game, is_defending)` pair: `landlord_won == (won_game ==
    /// is_defending)`. Each game credits the month, quarter, and year
    /// pools at once; the game counter (`game_index`) runs within the
    /// current year and resets with the yearly reset.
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
        // A game in a new period first crowns the outgoing periods'
        // champions and resets their pools, then lands in the fresh pools.
        rollover_locked(board, now);
        let (month_period, _, _) = Period::containing(now);
        board.year.games += 1;
        let game_index = board.year.games;
        board.month.games += 1;
        board.quarter.games += 1;

        let landlord_won = result
            .values()
            .next()
            .map(|r| r.won_game == r.is_defending)
            .unwrap_or(false);

        let mut per_player: Vec<PlayerGameBoard> = result
            .iter()
            .map(|(name, r)| {
                for pool in [&mut board.month, &mut board.quarter, &mut board.year] {
                    let stats =
                        pool.players
                            .entry(name.clone())
                            .or_insert_with(|| PlayerBoardStats {
                                name: name.clone(),
                                ..PlayerBoardStats::default()
                            });
                    stats.games += 1;
                    if r.won_game {
                        stats.wins += 1;
                    }
                    stats.points += r.tier_points as i32;
                    stats.last_played_game = game_index;
                }
                PlayerGameBoard {
                    name: name.clone(),
                    points_collected: r.points_collected,
                    tier_points: r.tier_points,
                    won: r.won_game,
                    is_landlord: r.is_landlord,
                }
            })
            .collect();
        // Deterministic order in the stored detail, regardless of HashMap
        // iteration order.
        per_player.sort_by(|a, b| a.name.cmp(&b.name));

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
        let in_any_pool = |board: &RoomWinnerBoard, name: &str| {
            board.month.players.contains_key(name)
                || board.quarter.players.contains_key(name)
                || board.year.players.contains_key(name)
        };
        if !in_any_pool(board, keep_name) {
            return Err(format!("No player \"{keep_name}\" on the board"));
        }
        if !in_any_pool(board, merge_name) {
            return Err(format!("No player \"{merge_name}\" on the board"));
        }

        let mut keep_before = MergePoolSnapshot::default();
        let mut merge_before = MergePoolSnapshot::default();
        merge_pool(
            &mut board.month,
            keep_name,
            merge_name,
            &mut keep_before.month,
            &mut merge_before.month,
        );
        merge_pool(
            &mut board.quarter,
            keep_name,
            merge_name,
            &mut keep_before.quarter,
            &mut merge_before.quarter,
        );
        merge_pool(
            &mut board.year,
            keep_name,
            merge_name,
            &mut keep_before.year,
            &mut merge_before.year,
        );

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
        board.merges.push(MergeRecord {
            keep_name: keep_name.to_owned(),
            merge_name: merge_name.to_owned(),
            keep_before,
            merge_before,
            affected_games,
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
        // Which pools have rolled over since the merge? A rolled pool is
        // skipped (its merged contribution is gone with the reset).
        let month_rolled = board.month.period != record.merged_in;
        let quarter_rolled = board.quarter.period
            != Period::quarter(record.merged_in.year, (record.merged_in.index - 1) / 3 + 1);
        let year_rolled = board.year.period.year != record.merged_in.year;
        // Validate every pool before changing anything.
        check_undo_pool(
            &board.month,
            &record.keep_name,
            &record.merge_name,
            &record.merge_before.month,
            month_rolled,
        )?;
        check_undo_pool(
            &board.quarter,
            &record.keep_name,
            &record.merge_name,
            &record.merge_before.quarter,
            quarter_rolled,
        )?;
        check_undo_pool(
            &board.year,
            &record.keep_name,
            &record.merge_name,
            &record.merge_before.year,
            year_rolled,
        )?;
        apply_undo_pool(
            &mut board.month,
            &record.keep_name,
            &record.merge_name,
            &record.keep_before.month,
            &record.merge_before.month,
            month_rolled,
            &board.recent_games,
        );
        apply_undo_pool(
            &mut board.quarter,
            &record.keep_name,
            &record.merge_name,
            &record.keep_before.quarter,
            &record.merge_before.quarter,
            quarter_rolled,
            &board.recent_games,
        );
        apply_undo_pool(
            &mut board.year,
            &record.keep_name,
            &record.merge_name,
            &record.keep_before.year,
            &record.merge_before.year,
            year_rolled,
            &board.recent_games,
        );
        // Restore the renamed recent games from their pre-merge snapshots.
        // Games that have since scrolled out of the recent list are gone
        // from the detail anyway and are skipped.
        for snapshot in &record.affected_games {
            if let Some(game) = board
                .recent_games
                .iter_mut()
                .find(|g| g.game_index == snapshot.game_index)
            {
                game.per_player = snapshot.per_player.clone();
            }
        }
        board.merges.pop();
        board.updated_at = now;

        let out = board.clone();
        if let Err(e) = save_to_disk_locked(&boards, &self.path) {
            error!(self.logger, "Failed to save winner boards to disk";
                "error" => format!("{e:?}"), "path" => self.path.display().to_string());
        }
        Ok(out)
    }

    /// Clear one period's pool in a room (any player may do this, after
    /// confirming in the UI). Only that period's standings are reset; the
    /// other pools, the recent games outside the period, and the champions
    /// wall are untouched. Merge records are cleared too: they hold
    /// pre-merge snapshots of the cleared pool, so undoing after a clear
    /// would be meaningless. Returns the updated board.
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
            PeriodKind::Month => {
                board.month = PeriodPool::new(board.month.period);
                board.month.period
            }
            PeriodKind::Quarter => {
                board.quarter = PeriodPool::new(board.quarter.period);
                board.quarter.period
            }
            PeriodKind::Year => {
                board.year = PeriodPool::new(board.year.period);
                board.year.period
            }
        };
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

/// Merge `merge_name` into `keep_name` within one pool, recording
/// pre-merge snapshots. A name absent from the pool contributes nothing
/// (its snapshot stays a zero-game entry); the kept entry is created when
/// it is absent but the merged-away name has games in this pool.
fn merge_pool(
    pool: &mut PeriodPool,
    keep_name: &str,
    merge_name: &str,
    keep_before: &mut PlayerBoardStats,
    merge_before: &mut PlayerBoardStats,
) {
    *keep_before = pool
        .players
        .get(keep_name)
        .cloned()
        .unwrap_or_else(|| PlayerBoardStats {
            name: keep_name.to_owned(),
            ..PlayerBoardStats::default()
        });
    let Some(merged) = pool.players.remove(merge_name) else {
        *merge_before = PlayerBoardStats {
            name: merge_name.to_owned(),
            ..PlayerBoardStats::default()
        };
        return;
    };
    *merge_before = merged.clone();
    let kept = pool
        .players
        .entry(keep_name.to_owned())
        .or_insert_with(|| PlayerBoardStats {
            name: keep_name.to_owned(),
            ..PlayerBoardStats::default()
        });
    kept.games += merged.games;
    kept.wins += merged.wins;
    kept.points += merged.points;
    kept.last_played_game = kept.last_played_game.max(merged.last_played_game);
}

/// Whether undoing a merge in `pool` is blocked. `rolled` means the pool
/// has reset since the merge (a new period started); its contribution was
/// crowned or discarded with the reset, so there is nothing to check.
fn check_undo_pool(
    pool: &PeriodPool,
    keep_name: &str,
    merge_name: &str,
    merge_before: &PlayerBoardStats,
    rolled: bool,
) -> Result<(), String> {
    if rolled || merge_before.games == 0 {
        return Ok(());
    }
    // Conflict: the merged-away name was used again after the merge, so
    // a fresh entry exists. Restoring the old one would overwrite it.
    if pool.players.contains_key(merge_name) {
        return Err(format!(
            "\"{merge_name}\" has played new games since the merge, so it cannot be undone"
        ));
    }
    let kept = pool
        .players
        .get(keep_name)
        .ok_or_else(|| format!("No player \"{keep_name}\" on the board"))?;
    if kept.games < merge_before.games
        || kept.wins < merge_before.wins
        || kept.points < merge_before.points
    {
        return Err("Board data is inconsistent, so this merge cannot be undone".to_string());
    }
    Ok(())
}

/// Apply one pool's part of an undo. The caller has already run
/// [`check_undo_pool`] on every pool, so this cannot fail.
fn apply_undo_pool(
    pool: &mut PeriodPool,
    keep_name: &str,
    merge_name: &str,
    keep_before: &PlayerBoardStats,
    merge_before: &PlayerBoardStats,
    rolled: bool,
    recent_games: &VecDeque<GameBoardEntry>,
) {
    if rolled || merge_before.games == 0 {
        return;
    }
    let kept = pool
        .players
        .get_mut(keep_name)
        .expect("checked by check_undo_pool");
    kept.games -= merge_before.games;
    kept.wins -= merge_before.wins;
    kept.points -= merge_before.points;
    // Re-insert the merged-away entry exactly as it was before the merge.
    pool.players
        .insert(merge_name.to_owned(), merge_before.clone());
    // `last_played_game` for the kept entry: the latest game in this
    // pool's period still listing it after the restore, floored by its
    // pre-merge value, so games played after the merge are not forgotten.
    let mut last_played = keep_before.last_played_game;
    for game in recent_games.iter() {
        if pool.period.contains_game(game.period)
            && game.per_player.iter().any(|p| p.name == keep_name)
        {
            last_played = last_played.max(game.game_index);
        }
    }
    if let Some(kept) = pool.players.get_mut(keep_name) {
        kept.last_played_game = last_played;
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
                points_collected: 80,
                tier_points: 2,
            },
        );
        second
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
        assert_eq!(board.year.games, 1);
        assert_eq!(board.month.period, Period::month(2026, 12));
        assert_eq!(board.quarter.period, Period::quarter(2026, 4));
        assert_eq!(board.year.period, Period::year(2026));
        assert_eq!(board.year.players["Alice"].games, 1);
        assert_eq!(board.year.players["Alice"].wins, 1);
        assert_eq!(board.year.players["Alice"].points, 1);
        assert_eq!(board.month.players["Alice"].points, 1);
        assert_eq!(board.quarter.players["Alice"].points, 1);
        assert_eq!(board.year.players["Carol"].wins, 0);
        assert_eq!(board.year.players["Carol"].points, 0);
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
        assert_eq!(board.year.games, (MAX_RECENT_GAMES + 5) as u64);
        assert_eq!(board.month.games, (MAX_RECENT_GAMES + 5) as u64);
        assert_eq!(
            board.year.players["Alice"].games,
            (MAX_RECENT_GAMES + 5) as u32
        );
        assert_eq!(
            board.year.players["Alice"].points,
            (MAX_RECENT_GAMES + 5) as i32
        );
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
        let cleared = store.clear_board_at("abcdefghijklmnop", PeriodKind::Month, DEC_2026);
        assert_eq!(cleared.month.games, 0);
        assert!(cleared.month.players.is_empty());
        // The quarter and year pools are untouched, but the month's games
        // leave the shared recent-games detail.
        assert_eq!(cleared.quarter.games, 2);
        assert_eq!(cleared.year.games, 2);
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
            Some(2)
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
            3
        );
        // Clearing the year pool does not touch the wall.
        let cleared = store.clear_board_at("abcdefghijklmnop", PeriodKind::Year, JAN_2027);
        assert_eq!(cleared.year.games, 0);
        assert_eq!(cleared.champions.len(), 3);
        // The January month pool is untouched by a year clear.
        assert_eq!(cleared.month.games, 1);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rollover_month_crowns_champions_and_resets_pools() {
        let path = unique_path("rollover-month");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        // December: Alice and Bob tie on points (2 each); Bob has more wins.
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
        assert_eq!(board.champions.len(), 3);
        assert_eq!(board.champions[0].period, Period::month(2026, 12));
        assert_eq!(board.champions[0].name, "Bob");
        assert_eq!(board.champions[0].points, 2);
        assert_eq!(board.champions[0].wins, 2);
        assert_eq!(board.champions[1].period, Period::quarter(2026, 4));
        assert_eq!(board.champions[1].name, "Bob");
        assert_eq!(board.champions[2].period, Period::year(2026));
        assert_eq!(board.champions[2].name, "Bob");
        // Every pool holds only the January game now.
        assert_eq!(board.month.games, 1);
        assert_eq!(board.month.period, Period::month(2027, 1));
        assert_eq!(board.quarter.games, 1);
        assert_eq!(board.quarter.period, Period::quarter(2027, 1));
        assert_eq!(board.year.games, 1);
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
            3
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
        assert_eq!(board.champions.len(), 2);
        assert_eq!(board.champions[0].period, Period::month(2026, 9));
        assert_eq!(board.champions[1].period, Period::quarter(2026, 3));
        assert_eq!(board.month.games, 1);
        assert_eq!(board.quarter.games, 1);
        assert_eq!(board.year.games, 2);
        assert_eq!(board.year.players["Alice"].games, 2);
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
        assert_eq!(board.champions.len(), 3);
        assert!(board
            .champions
            .iter()
            .all(|c| c.period != Period::month(2027, 1)));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rollover_on_join_crowns_without_a_game() {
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
        // Joining in January (no game played yet) still crowns December.
        let board = store.get_board_at("abcdefghijklmnop", JAN_2027).unwrap();
        assert_eq!(board.champions.len(), 3);
        assert_eq!(board.month.games, 0);
        assert_eq!(board.year.games, 0);
        // The crowning was persisted: a reload sees it too.
        let reloaded = WinnerBoardStore::load_from(path.clone(), test_logger());
        assert_eq!(
            reloaded
                .get_board_at("abcdefghijklmnop", JAN_2027)
                .unwrap()
                .champions
                .len(),
            3
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn merge_players_sums_stats_and_renames_history() {
        let path = unique_path("merge");
        let _ = fs::remove_file(&path);
        let store = WinnerBoardStore::load_from(path.clone(), test_logger());
        // Game 1: Alice + Bob. Game 2: Alicia (Alice's new name) + Bob.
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
            DEC_2026,
        );

        let board = store
            .merge_players_at("abcdefghijklmnop", "Alicia", "Alice", DEC_2026)
            .unwrap();
        assert_eq!(board.year.games, 2);
        for pool in [&board.month, &board.quarter, &board.year] {
            assert!(!pool.players.contains_key("Alice"));
            let alicia = &pool.players["Alicia"];
            assert_eq!(alicia.games, 2);
            assert_eq!(alicia.wins, 2);
            assert_eq!(alicia.points, 3);
            assert_eq!(alicia.last_played_game, 2);
            assert_eq!(pool.players["Bob"].games, 2);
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
            Some(4)
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn undo_merge_restores_stats_and_history() {
        let path = unique_path("undo");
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
            DEC_2026,
        );
        let before_merge = store.get_board_at("abcdefghijklmnop", DEC_2026).unwrap();

        let merged = store
            .merge_players_at("abcdefghijklmnop", "Alicia", "Alice", DEC_2026)
            .unwrap();
        assert_eq!(merged.year.players["Alicia"].games, 2);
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
            DEC_2026,
        );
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
                points_collected: 10,
                tier_points: 0,
            },
        );
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &third,
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        assert_eq!(
            store
                .get_board_at("abcdefghijklmnop", DEC_2026)
                .unwrap()
                .year
                .players["Alicia"]
                .games,
            3
        );

        let undone = store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        // Alicia keeps the post-merge game: 1 pre-merge game + 1 post-merge
        // game, 1 win (game 2), 2 points, last played game 3.
        assert_eq!(undone.year.players["Alicia"].games, 2);
        assert_eq!(undone.year.players["Alicia"].wins, 1);
        assert_eq!(undone.year.players["Alicia"].points, 2);
        assert_eq!(undone.year.players["Alicia"].last_played_game, 3);
        // Alice is restored to her pre-merge entry.
        assert_eq!(undone.year.players["Alice"].games, 1);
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
            DEC_2026,
        );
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
        // Nothing was changed: the merge record is still there, and the
        // fresh Alice entry (1 game) is untouched.
        let board = store.get_board_at("abcdefghijklmnop", DEC_2026).unwrap();
        assert_eq!(board.merges.len(), 1);
        assert_eq!(board.year.players["Alice"].games, 1);
        assert_eq!(board.year.players["Alicia"].games, 2);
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
            DEC_2026,
        );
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
                points_collected: 70,
                tier_points: 1,
            },
        );
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &third,
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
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
        assert_eq!(undone.year.players["Alison"].games, 1);
        assert_eq!(undone.year.players["Alicia"].games, 2);
        // The earlier merge is now the latest and can be undone too.
        let undone = store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        assert!(undone.merges.is_empty());
        assert_eq!(undone.year.players["Alice"].games, 1);
        assert_eq!(undone.year.players["Alicia"].games, 1);
        assert_eq!(undone.year.players["Alison"].games, 1);
        assert_eq!(undone.year.players["Bob"].games, 3);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn undo_after_rollover_skips_rolled_pools() {
        let path = unique_path("undo-rollover");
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
            DEC_2026,
        );
        store
            .merge_players_at("abcdefghijklmnop", "Alicia", "Alice", DEC_2026)
            .unwrap();
        // A January game rolls all three pools over and crowns the merged
        // December standings (Alicia, 3 points) as champion.
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            JAN_2027,
        );
        let board = store.get_board_at("abcdefghijklmnop", JAN_2027).unwrap();
        assert_eq!(board.champions.len(), 3);
        assert!(board.champions.iter().all(|c| c.name == "Alicia"));

        // Undoing the December merge in January: every pool has rolled,
        // so there is nothing left to subtract — but the undo still
        // succeeds, pops the record, and restores the history detail.
        let undone = store
            .undo_last_merge_at("abcdefghijklmnop", JAN_2027)
            .unwrap();
        assert!(undone.merges.is_empty());
        // The January pool is untouched by the undo.
        assert_eq!(undone.year.players["Alice"].games, 1);
        assert_eq!(undone.year.players["Alice"].points, 1);
        assert!(!undone.year.players.contains_key("Alicia"));
        // The crowned champions are permanent: undo does not uncrown.
        assert_eq!(undone.champions.len(), 3);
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
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            NOV_2026,
        );
        store.record_finished_game_at(
            "abcdefghijklmnop",
            &alicia_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        // The November game crowned Alice as November champion at rollover.
        assert_eq!(
            store
                .get_board_at("abcdefghijklmnop", DEC_2026)
                .unwrap()
                .champions
                .len(),
            1
        );
        // Merging folds Alice's November stats into Alicia in the quarter
        // and year pools; the December month pool only ever saw Alicia.
        let merged = store
            .merge_players_at("abcdefghijklmnop", "Alicia", "Alice", DEC_2026)
            .unwrap();
        assert_eq!(merged.month.players["Alicia"].games, 1);
        assert!(!merged.month.players.contains_key("Alice"));
        assert_eq!(merged.quarter.players["Alicia"].games, 2);
        assert_eq!(merged.quarter.players["Alicia"].wins, 2);
        assert_eq!(merged.quarter.players["Alicia"].points, 3);
        assert!(!merged.quarter.players.contains_key("Alice"));
        assert_eq!(merged.year.players["Alicia"].games, 2);
        assert!(!merged.year.players.contains_key("Alice"));
        // Undo restores Alice in the quarter and year pools; the month
        // pool is untouched (Alice never played in December).
        let undone = store
            .undo_last_merge_at("abcdefghijklmnop", DEC_2026)
            .unwrap();
        assert!(undone.merges.is_empty());
        assert_eq!(undone.month.players["Alicia"].games, 1);
        assert!(!undone.month.players.contains_key("Alice"));
        assert_eq!(undone.quarter.players["Alice"].games, 1);
        assert_eq!(undone.quarter.players["Alicia"].games, 1);
        assert_eq!(undone.year.players["Alice"].games, 1);
        assert!(undone.recent_games[0]
            .per_player
            .iter()
            .any(|p| p.name == "Alice" && p.points_collected == 100));
        // The November champion stays crowned: undo does not uncrown.
        assert_eq!(undone.champions.len(), 1);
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
        assert_eq!(board.month.period, Period::month(2026, 12));
        let recorded = store.record_finished_game_at(
            "abcdefghijklmnop",
            &sample_result(),
            GameModeSettings::Tractor,
            false,
            DEC_2026,
        );
        assert_eq!(recorded.year.players["Alice"].games, 1);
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
}
