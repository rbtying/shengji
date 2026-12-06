import {
  Champion,
  GameBoardEntry,
  MergeRecord,
  Period,
  PeriodKind,
  PeriodPool,
  PlayerBoardStats,
  RoomWinnerBoard,
} from "./gen-types";

/**
 * Pure helpers for the room winner board (sorting, win rates, copy text,
 * period labels, champions). Kept separate from the pane so they are
 * unit-testable without rendering.
 */

export interface RankedPlayer {
  rank: number;
  name: string;
  games: number;
  wins: number;
  winRate: string;
  points: number;
}

export const winRate = (wins: number, games: number): string => {
  if (games > 0) {
    return `${Math.round((wins / games) * 100)}%`;
  }
  return "—";
};

const MONTH_NAMES = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
];

/**
 * English label for a period: "Dec 2026", "Q4 2026", "2026".
 */
export const periodLabel = (period: Period | undefined): string => {
  if (!period) {
    return "";
  }
  const year = period.year ?? 0;
  if (period.kind === "Quarter") {
    return `Q${period.index ?? 0} ${year}`;
  }
  if (period.kind === "Year") {
    return `${year}`;
  }
  const name = MONTH_NAMES[(period.index ?? 1) - 1] ?? "?";
  return `${name} ${year}`;
};

/** Short label for a period kind in clear-button text. */
export const periodKindPhrase = (kind: PeriodKind): string =>
  kind === "Quarter"
    ? "this quarter"
    : kind === "Year"
      ? "this year"
      : "this month";

/**
 * The pool of a board for a period kind. Missing pools (older boards)
 * read as empty.
 */
export const poolForPeriod = (
  board: RoomWinnerBoard,
  kind: PeriodKind,
): PeriodPool => {
  if (kind === "Quarter") {
    return board.quarter ?? { players: {}, games: 0 };
  }
  if (kind === "Year") {
    return board.year ?? { players: {}, games: 0 };
  }
  return board.month ?? { players: {}, games: 0 };
};

/**
 * Board players sorted per the plan: total points desc, then wins desc,
 * then name asc. Missing fields (older boards) default to 0 / "".
 */
export const sortBoardPlayers = (
  players: Record<string, PlayerBoardStats> | undefined,
): PlayerBoardStats[] => {
  const list = Object.values(players ?? {});
  list.sort((a, b) => {
    const pointsDiff = (b.points ?? 0) - (a.points ?? 0);
    if (pointsDiff !== 0) {
      return pointsDiff;
    }
    const winsDiff = (b.wins ?? 0) - (a.wins ?? 0);
    if (winsDiff !== 0) {
      return winsDiff;
    }
    return (a.name ?? "").localeCompare(b.name ?? "");
  });
  return list;
};

/**
 * Sorted players with ranks. Players tied on (points, wins) share a rank,
 * and the next rank skips accordingly (1, 2, 2, 4).
 */
export const rankedBoardPlayers = (
  players: Record<string, PlayerBoardStats> | undefined,
): RankedPlayer[] => {
  const sorted = sortBoardPlayers(players);
  const ranked: RankedPlayer[] = [];
  let rank = 0;
  sorted.forEach((p, i) => {
    const games = p.games ?? 0;
    const wins = p.wins ?? 0;
    const points = p.points ?? 0;
    if (
      i === 0 ||
      points !== (sorted[i - 1].points ?? 0) ||
      wins !== (sorted[i - 1].wins ?? 0)
    ) {
      rank = i + 1;
    }
    ranked.push({
      rank,
      name: p.name ?? "",
      games,
      wins,
      winRate: winRate(wins, games),
      points,
    });
  });
  return ranked;
};

export const plural = (n: number, one: string, many: string): string =>
  n === 1 ? one : many;

/**
 * The board for one period as copyable plain text, one line per player.
 * Meant to be pasted into a chat group.
 */
export const boardToText = (
  board: RoomWinnerBoard,
  kind: PeriodKind,
): string => {
  const pool = poolForPeriod(board, kind);
  const ranked = rankedBoardPlayers(pool.players);
  const games = pool.games ?? 0;
  const lines = [
    `Winner Board (${periodLabel(pool.period)}, ${games} ${plural(games, "game", "games")})`,
  ];
  ranked.forEach((p) => {
    lines.push(
      `${p.rank}. ${p.name} ${p.games} ${plural(p.games, "game", "games")} ${p.wins} ${plural(p.wins, "win", "wins")} Win ${p.winRate} ${p.points} ${plural(p.points, "pt", "pts")}`,
    );
  });
  return lines.join("\n");
};

/**
 * The most recent merge on the board, if any. Only the latest merge can
 * be undone (last-in-first-out); older records are history only. Boards
 * written before merges existed have no `merges` field.
 */
export const latestMerge = (board: RoomWinnerBoard): MergeRecord | null => {
  const merges = board.merges ?? [];
  return merges.length > 0 ? merges[merges.length - 1] : null;
};

/**
 * A stable identity for a merge record, so the pane can reset its
 * double-confirm state when a different merge becomes the latest.
 */
export const mergeRecordKey = (record: MergeRecord): string =>
  `${record.keep_name ?? ""}|${record.merge_name ?? ""}|${record.merged_at ?? 0}`;

/**
 * One-line summary of a merge for display: who was folded into whom,
 * with the merged-away entry's pre-merge stats for the year (the
 * year pool holds every game the player played this year).
 */
export const mergeSummaryText = (record: MergeRecord): string => {
  const before = record.merge_before?.year;
  const games = before?.games ?? 0;
  const wins = before?.wins ?? 0;
  const points = before?.points ?? 0;
  return `Merged "${record.merge_name ?? ""}" (${games} ${plural(games, "game", "games")}, ${wins} ${plural(wins, "win", "wins")}, ${points} ${plural(points, "pt", "pts")}) into "${record.keep_name ?? ""}"`;
};

/**
 * A merge's timestamp as a local date/time string. Empty when the record
 * carries no timestamp.
 */
export const mergeTimeText = (record: MergeRecord): string => {
  const at = record.merged_at ?? 0;
  if (at <= 0) {
    return "";
  }
  return new Date(at * 1000).toLocaleString();
};

/**
 * Whether a game (tagged with the month it was played in) falls inside
 * a period.
 */
export const gameInPeriod = (
  game: GameBoardEntry,
  period: Period | undefined,
): boolean => {
  if (!period) {
    return false;
  }
  const gp = game.period;
  if (!gp || gp.kind !== "Month") {
    return false;
  }
  if (period.kind === "Month") {
    return gp.year === period.year && gp.index === period.index;
  }
  if (period.kind === "Quarter") {
    return (
      gp.year === period.year &&
      Math.floor(((gp.index ?? 1) - 1) / 3) + 1 === period.index
    );
  }
  return gp.year === period.year;
};

/**
 * Recent games for one period, newest first.
 */
export const recentGamesForPeriod = (
  board: RoomWinnerBoard,
  kind: PeriodKind,
): GameBoardEntry[] => {
  const pool = poolForPeriod(board, kind);
  return [...(board.recent_games ?? [])]
    .reverse()
    .filter((g) => gameInPeriod(g, pool.period));
};

/**
 * Champions, newest first. The wall is stored oldest first.
 */
export const championsNewestFirst = (board: RoomWinnerBoard): Champion[] =>
  [...(board.champions ?? [])].reverse();

const trophyRank = (kind: PeriodKind | null | undefined): number =>
  kind === "Year" ? 3 : kind === "Quarter" ? 2 : kind === "Month" ? 1 : 0;

/**
 * The biggest trophy a player holds (Year > Quarter > Month), if any.
 * Used to hang the player's largest trophy next to their name.
 */
export const largestTrophyKind = (
  name: string,
  champions: Champion[] | undefined,
): PeriodKind | null => {
  let best: PeriodKind | null = null;
  for (const c of champions ?? []) {
    if (c.name !== name) {
      continue;
    }
    const kind = c.period?.kind as PeriodKind | undefined;
    if (trophyRank(kind) > trophyRank(best)) {
      best = kind ?? null;
    }
  }
  return best;
};

/**
 * Trophy icon width: the bigger the period, the bigger the trophy.
 */
export const trophyWidth = (kind: PeriodKind | null | undefined): string =>
  kind === "Year" ? "2em" : kind === "Quarter" ? "1.5em" : "1em";

/**
 * One-line champion summary: "Dec 2026 — Alice, 12 pts, 6 wins in 10 games".
 */
export const championSummaryText = (champion: Champion): string => {
  const points = champion.points ?? 0;
  const wins = champion.wins ?? 0;
  const games = champion.games ?? 0;
  return `${periodLabel(champion.period)} — ${champion.name ?? ""}, ${points} ${plural(points, "pt", "pts")}, ${wins} ${plural(wins, "win", "wins")} in ${games} ${plural(games, "game", "games")}`;
};
