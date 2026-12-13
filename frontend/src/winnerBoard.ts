import {
  Champion,
  GameBoardEntry,
  MergeRecord,
  Period,
  PeriodKind,
  PeriodPool,
  PlayerBoardStats,
  PlayerHistoryStats,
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
  nights: number;
  firsts: number;
  winRate: string;
  points: number;
}

/**
 * Win rate as one value: first-place nights / nights played, e.g.
 * "2/10 · 20%".
 */
export const winRate = (firsts: number, nights: number): string => {
  if (nights > 0) {
    return `${firsts}/${nights} · ${Math.round((firsts / nights) * 100)}%`;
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
 * Board players sorted by total points desc, then name asc (no wins
 * tiebreak: equal points share a rank). Missing fields default to 0.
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
    return (a.name ?? "").localeCompare(b.name ?? "");
  });
  return list;
};

/**
 * Sorted players with ranks. Players tied on points share a rank, and
 * the next rank skips accordingly (1, 2, 2, 4).
 */
export const rankedBoardPlayers = (
  players: Record<string, PlayerBoardStats> | undefined,
): RankedPlayer[] => {
  const sorted = sortBoardPlayers(players);
  const ranked: RankedPlayer[] = [];
  let rank = 0;
  sorted.forEach((p, i) => {
    const nights = p.nights ?? 0;
    const firsts = p.firsts ?? 0;
    const points = p.points ?? 0;
    if (i === 0 || points !== (sorted[i - 1].points ?? 0)) {
      rank = i + 1;
    }
    ranked.push({
      rank,
      name: p.name ?? "",
      nights,
      firsts,
      winRate: winRate(firsts, nights),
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
  const nights = pool.games ?? 0;
  const lines = [
    `Winner Board (${periodLabel(pool.period)}, ${nights} ${plural(nights, "night", "nights")})`,
  ];
  ranked.forEach((p) => {
    lines.push(
      `${p.rank}. ${p.name} ${p.points} ${plural(p.points, "pt", "pts")} Win ${p.winRate}`,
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
  const nights = before?.nights ?? 0;
  const firsts = before?.firsts ?? 0;
  const points = before?.points ?? 0;
  return `Merged "${record.merge_name ?? ""}" (${nights} ${plural(nights, "night", "nights")}, ${firsts} first, ${points} ${plural(points, "pt", "pts")}) into "${record.keep_name ?? ""}"`;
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
 * One-line champion summary: "Dec 2026 — Alice, 12 pts, Win 2/10 · 20%".
 */
export const championSummaryText = (champion: Champion): string => {
  const points = champion.points ?? 0;
  return `${periodLabel(champion.period)} — ${champion.name ?? ""}, ${points} ${plural(points, "pt", "pts")}, Win ${winRate(champion.firsts ?? 0, champion.nights ?? 0)}`;
};

/** Co-champions of one crowning: same period, crowned together. */
export interface ChampionGroup {
  period: Period | undefined;
  champions: Champion[];
}

const championGroupKey = (c: Champion): string =>
  `${c.period?.kind ?? ""}|${c.period?.year ?? 0}|${c.period?.index ?? 0}|${c.crowned_at ?? 0}`;

/**
 * The most recently crowned champion group (co-champions together), for
 * the announcement banner. Null when nobody has been crowned yet.
 */
export const latestChampionGroup = (
  board: RoomWinnerBoard,
): ChampionGroup | null => {
  const champions = board.champions ?? [];
  if (champions.length === 0) {
    return null;
  }
  const key = championGroupKey(champions[champions.length - 1]);
  const group = champions.filter((c) => championGroupKey(c) === key);
  return { period: group[0].period, champions: group };
};

/**
 * Banner text, e.g. "Dec 2026 champion: Alice (14 pts)".
 * Co-champions are all listed.
 */
export const championBannerText = (group: ChampionGroup): string => {
  const points = group.champions[0]?.points ?? 0;
  return `${periodLabel(group.period)} champion: ${group.champions.map((c) => c.name ?? "").join(", ")} (${points} ${plural(points, "pt", "pts")})`;
};

export interface ChampionsYear {
  year: number;
  months: ChampionGroup[];
  quarters: ChampionGroup[];
  yearChampion: ChampionGroup | null;
}

/**
 * Champions wall folded by year, newest year first. Inside a year:
 * month champions (Jan→Dec), quarter champions, year champion.
 */
export const championsByYear = (board: RoomWinnerBoard): ChampionsYear[] => {
  const groups = new Map<string, ChampionGroup>();
  for (const c of board.champions ?? []) {
    const key = championGroupKey(c);
    const existing = groups.get(key);
    if (existing) {
      existing.champions.push(c);
    } else {
      groups.set(key, { period: c.period, champions: [c] });
    }
  }
  const byYear = new Map<number, ChampionsYear>();
  groups.forEach((group) => {
    const year = group.period?.year ?? 0;
    let entry = byYear.get(year);
    if (!entry) {
      entry = { year, months: [], quarters: [], yearChampion: null };
      byYear.set(year, entry);
    }
    if (group.period?.kind === "Quarter") {
      entry.quarters.push(group);
    } else if (group.period?.kind === "Year") {
      entry.yearChampion = group;
    } else {
      entry.months.push(group);
    }
  });
  const byIndex = (a: ChampionGroup, b: ChampionGroup): number =>
    (a.period?.index ?? 0) - (b.period?.index ?? 0);
  const years = Array.from(byYear.values()).sort((a, b) => b.year - a.year);
  years.forEach((y) => {
    y.months.sort(byIndex);
    y.quarters.sort(byIndex);
  });
  return years;
};

export interface MonthlyMatrixRow {
  name: string;
  /** Points per month, Jan..Dec. */
  months: number[];
  total: number;
}

/**
 * 12-month points matrix for the board's year, derived from the
 * nightly session records. Rows sorted by total desc, then name.
 */
export const monthlyMatrix = (board: RoomWinnerBoard): MonthlyMatrixRow[] => {
  const year = board.year?.period?.year ?? 0;
  const byName = new Map<string, number[]>();
  for (const session of board.sessions ?? []) {
    const period = session.period;
    if (!period || period.year !== year) {
      continue;
    }
    const month = (period.index ?? 1) - 1;
    if (month < 0 || month > 11) {
      continue;
    }
    for (const entry of session.entries ?? []) {
      const name = entry.name ?? "";
      let months = byName.get(name);
      if (!months) {
        months = new Array(12).fill(0);
        byName.set(name, months);
      }
      months[month] += entry.points ?? 0;
    }
  }
  return Array.from(byName.entries())
    .map(([name, months]) => ({
      name,
      months,
      total: months.reduce((a: number, b: number) => a + b, 0),
    }))
    .sort((a, b) => b.total - a.total || a.name.localeCompare(b.name));
};

export interface PlayerHistoryRow {
  name: string;
  games: number;
  /** Overall win rate, e.g. "22/40 · 55%". */
  winRate: string;
  /** Win rate as defending team, same format. */
  defendingWinRate: string;
  /** Win rate as landlord, same format. */
  landlordWinRate: string;
  /** Average levels advanced per game, e.g. "0.38". */
  ranksPerGame: string;
}

const historyWinRate = (wins: number, games: number): string =>
  games > 0 ? `${wins}/${games} · ${Math.round((wins / games) * 100)}%` : "—";

/**
 * Long-term per-player history rows, accumulated per
 * finished game since 2026-12-12 and never reset by period. Sorted by
 * games played desc, then name. Reference only.
 */
export const playerHistoryRows = (
  history: Record<string, PlayerHistoryStats> | undefined,
): PlayerHistoryRow[] =>
  Object.values(history ?? {})
    .filter((p) => (p.games ?? 0) > 0)
    .sort(
      (a, b) =>
        (b.games ?? 0) - (a.games ?? 0) ||
        (a.name ?? "").localeCompare(b.name ?? ""),
    )
    .map((p) => {
      const games = p.games ?? 0;
      return {
        name: p.name ?? "",
        games,
        winRate: historyWinRate(p.wins ?? 0, games),
        defendingWinRate: historyWinRate(
          p.wins_defending ?? 0,
          p.games_defending ?? 0,
        ),
        landlordWinRate: historyWinRate(
          p.wins_landlord ?? 0,
          p.games_landlord ?? 0,
        ),
        ranksPerGame: games > 0 ? ((p.ranks_up ?? 0) / games).toFixed(2) : "—",
      };
    });
