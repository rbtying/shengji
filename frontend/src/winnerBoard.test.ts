import {
  boardToText,
  championSummaryText,
  championsNewestFirst,
  gameInPeriod,
  largestTrophyKind,
  latestMerge,
  mergeRecordKey,
  mergeSummaryText,
  mergeTimeText,
  periodLabel,
  poolForPeriod,
  rankedBoardPlayers,
  recentGamesForPeriod,
  sortBoardPlayers,
  trophyWidth,
  winRate,
} from "./winnerBoard";
import {
  Champion,
  GameBoardEntry,
  MergeRecord,
  Period,
  RoomWinnerBoard,
} from "./gen-types";

const stats = (name: string, games: number, wins: number, points: number) => ({
  name,
  games,
  wins,
  points,
  last_played_game: games,
});

const board = (
  players: Record<string, { games: number; wins: number; points: number }>,
  overrides?: Partial<RoomWinnerBoard>,
): RoomWinnerBoard => {
  const poolPlayers = Object.fromEntries(
    Object.entries(players).map(([name, s]) => [
      name,
      stats(name, s.games, s.wins, s.points),
    ]),
  );
  return {
    version: 1,
    room_name: "abcdefghijklmnop",
    month: {
      period: { kind: "Month", year: 2026, index: 12 },
      players: poolPlayers,
      games: 10,
    },
    quarter: {
      period: { kind: "Quarter", year: 2026, index: 4 },
      players: poolPlayers,
      games: 10,
    },
    year: {
      period: { kind: "Year", year: 2026, index: 0 },
      players: poolPlayers,
      games: 10,
    },
    recent_games: [],
    champions: [],
    merges: [],
    updated_at: 0,
    ...overrides,
  };
};

const gameEntry = (
  game_index: number,
  period: Period,
  names: string[],
): GameBoardEntry => ({
  game_index,
  period,
  mode: "Tractor",
  landlord_won: true,
  ended_early: false,
  per_player: names.map((name) => ({
    name,
    points_collected: 100,
    tier_points: 1,
    won: true,
    is_landlord: false,
  })),
  finished_at: 1_796_472_000,
});

const champion = (
  period: Period,
  name: string,
  points = 12,
  wins = 6,
  games = 10,
): Champion => ({
  period,
  name,
  points,
  wins,
  games,
  crowned_at: 1_796_472_000,
});

describe("winner board helpers", () => {
  describe("winRate", () => {
    it("computes a rounded percentage", () => {
      expect(winRate(6, 10)).toBe("60%");
      expect(winRate(1, 3)).toBe("33%");
      expect(winRate(2, 3)).toBe("67%");
    });

    it("shows a dash with no games", () => {
      expect(winRate(0, 0)).toBe("—");
    });
  });

  describe("periodLabel", () => {
    it("labels months, quarters, and years in English", () => {
      expect(periodLabel({ kind: "Month", year: 2026, index: 12 })).toBe(
        "Dec 2026",
      );
      expect(periodLabel({ kind: "Quarter", year: 2026, index: 4 })).toBe(
        "Q4 2026",
      );
      expect(periodLabel({ kind: "Year", year: 2026, index: 0 })).toBe("2026");
    });

    it("is empty without a period", () => {
      expect(periodLabel(undefined)).toBe("");
    });
  });

  describe("poolForPeriod", () => {
    it("returns the pool for each period kind", () => {
      const b = board({ Alice: { games: 10, wins: 6, points: 12 } });
      expect(poolForPeriod(b, "Month").period).toEqual({
        kind: "Month",
        year: 2026,
        index: 12,
      });
      expect(poolForPeriod(b, "Quarter").period).toEqual({
        kind: "Quarter",
        year: 2026,
        index: 4,
      });
      expect(poolForPeriod(b, "Year").period).toEqual({
        kind: "Year",
        year: 2026,
        index: 0,
      });
    });
  });

  describe("sortBoardPlayers", () => {
    it("sorts by points desc, then wins desc, then name asc", () => {
      const sorted = sortBoardPlayers(
        poolForPeriod(
          board({
            Bob: { games: 10, wins: 5, points: 8 },
            Alice: { games: 10, wins: 6, points: 12 },
            Carol: { games: 10, wins: 7, points: 8 },
            Dave: { games: 10, wins: 5, points: 8 },
          }),
          "Month",
        ).players,
      ).map((p) => p.name);
      expect(sorted).toEqual(["Alice", "Carol", "Bob", "Dave"]);
    });
  });

  describe("rankedBoardPlayers", () => {
    it("shares ranks on (points, wins) ties and skips after them", () => {
      const ranked = rankedBoardPlayers(
        poolForPeriod(
          board({
            Alice: { games: 10, wins: 6, points: 12 },
            Bob: { games: 10, wins: 5, points: 8 },
            Carol: { games: 10, wins: 5, points: 8 },
            Dave: { games: 10, wins: 1, points: 3 },
          }),
          "Month",
        ).players,
      );
      expect(ranked.map((p) => [p.name, p.rank])).toEqual([
        ["Alice", 1],
        ["Bob", 2],
        ["Carol", 2],
        ["Dave", 4],
      ]);
    });
  });

  describe("boardToText", () => {
    it("renders one line per player for the selected period", () => {
      expect(
        boardToText(
          board({
            Alice: { games: 10, wins: 6, points: 12 },
            Bob: { games: 10, wins: 4, points: 8 },
          }),
          "Month",
        ),
      ).toBe(
        "Winner Board (Dec 2026, 10 games)\n1. Alice 10 games 6 wins Win 60% 12 pts\n2. Bob 10 games 4 wins Win 40% 8 pts",
      );
    });

    it("renders only the header for an empty board", () => {
      expect(boardToText(board({}), "Month")).toBe(
        "Winner Board (Dec 2026, 10 games)",
      );
    });

    it("labels the quarter and year periods", () => {
      const b = board({ Alice: { games: 10, wins: 6, points: 12 } });
      expect(boardToText(b, "Quarter").split("\n")[0]).toBe(
        "Winner Board (Q4 2026, 10 games)",
      );
      expect(boardToText(b, "Year").split("\n")[0]).toBe(
        "Winner Board (2026, 10 games)",
      );
    });
  });

  describe("gameInPeriod and recentGamesForPeriod", () => {
    const games = [
      gameEntry(1, { kind: "Month", year: 2026, index: 11 }, ["Alice"]),
      gameEntry(2, { kind: "Month", year: 2026, index: 12 }, ["Alice"]),
      gameEntry(3, { kind: "Month", year: 2027, index: 1 }, ["Alice"]),
    ];

    it("matches a game to its month, quarter, and year", () => {
      const dec = games[1];
      expect(gameInPeriod(dec, { kind: "Month", year: 2026, index: 12 })).toBe(
        true,
      );
      expect(gameInPeriod(dec, { kind: "Month", year: 2026, index: 11 })).toBe(
        false,
      );
      expect(gameInPeriod(dec, { kind: "Quarter", year: 2026, index: 4 })).toBe(
        true,
      );
      expect(gameInPeriod(dec, { kind: "Quarter", year: 2026, index: 3 })).toBe(
        false,
      );
      expect(gameInPeriod(dec, { kind: "Year", year: 2026, index: 0 })).toBe(
        true,
      );
      expect(gameInPeriod(dec, { kind: "Year", year: 2027, index: 0 })).toBe(
        false,
      );
    });

    it("filters recent games by the selected period, newest first", () => {
      const b = board({}, { recent_games: games });
      expect(recentGamesForPeriod(b, "Month").map((g) => g.game_index)).toEqual(
        [2],
      );
      expect(
        recentGamesForPeriod(b, "Quarter").map((g) => g.game_index),
      ).toEqual([2, 1]);
      expect(recentGamesForPeriod(b, "Year").map((g) => g.game_index)).toEqual([
        2, 1,
      ]);
    });
  });

  describe("champions wall", () => {
    const wall = [
      champion({ kind: "Month", year: 2026, index: 11 }, "Alice"),
      champion({ kind: "Quarter", year: 2026, index: 4 }, "Bob", 20, 9, 12),
      champion({ kind: "Year", year: 2026, index: 0 }, "Alice", 40, 15, 20),
    ];

    it("lists champions newest first", () => {
      expect(
        championsNewestFirst(board({}, { champions: wall })).map((c) => c.name),
      ).toEqual(["Alice", "Bob", "Alice"]);
    });

    it("summarizes a champion in one line", () => {
      expect(championSummaryText(wall[0])).toBe(
        "Nov 2026 — Alice, 12 pts, 6 wins in 10 games",
      );
      expect(championSummaryText(wall[2])).toBe(
        "2026 — Alice, 40 pts, 15 wins in 20 games",
      );
    });

    it("picks the biggest trophy a player holds", () => {
      const champions = board({}, { champions: wall }).champions;
      expect(largestTrophyKind("Alice", champions)).toBe("Year");
      expect(largestTrophyKind("Bob", champions)).toBe("Quarter");
      expect(largestTrophyKind("Carol", champions)).toBeNull();
    });

    it("sizes trophies by period, bigger period bigger trophy", () => {
      expect(trophyWidth("Year")).toBe("2em");
      expect(trophyWidth("Quarter")).toBe("1.5em");
      expect(trophyWidth("Month")).toBe("1em");
      expect(trophyWidth(null)).toBe("1em");
    });
  });

  describe("latestMerge", () => {
    const mergeRecord = (overrides?: Partial<MergeRecord>): MergeRecord => ({
      keep_name: "Alicia",
      merge_name: "Alice",
      keep_before: {
        month: stats("Alicia", 1, 1, 2),
        quarter: stats("Alicia", 1, 1, 2),
        year: stats("Alicia", 1, 1, 2),
      },
      merge_before: {
        month: stats("Alice", 1, 1, 1),
        quarter: stats("Alice", 1, 1, 1),
        year: stats("Alice", 1, 1, 1),
      },
      affected_games: [],
      merged_at: 1_700_000_000,
      merged_in: { kind: "Month", year: 2026, index: 12 },
      ...overrides,
    });

    it("returns null when the board has no merges", () => {
      expect(
        latestMerge(board({ Alice: { games: 1, wins: 1, points: 1 } })),
      ).toBeNull();
    });

    it("returns the last record, and keys tell records apart", () => {
      const first = mergeRecord({ merged_at: 1_700_000_000 });
      const second = mergeRecord({
        keep_name: "Alison",
        merge_name: "Alicia",
        merged_at: 1_700_000_100,
      });
      const withMerges: RoomWinnerBoard = {
        ...board({ Alison: { games: 3, wins: 3, points: 6 } }),
        merges: [first, second],
      };
      expect(latestMerge(withMerges)).toEqual(second);
      expect(mergeRecordKey(latestMerge(withMerges)!)).not.toBe(
        mergeRecordKey(first),
      );
    });
  });

  describe("mergeSummaryText", () => {
    it("summarizes who was folded into whom", () => {
      expect(
        mergeSummaryText({
          keep_name: "Alicia",
          merge_name: "Alice",
          keep_before: {
            month: stats("Alicia", 1, 1, 2),
            quarter: stats("Alicia", 1, 1, 2),
            year: stats("Alicia", 1, 1, 2),
          },
          merge_before: {
            month: stats("Alice", 1, 1, 1),
            quarter: stats("Alice", 1, 1, 1),
            year: stats("Alice", 1, 1, 1),
          },
          affected_games: [],
          merged_at: 1_700_000_000,
          merged_in: { kind: "Month", year: 2026, index: 12 },
        }),
      ).toBe('Merged "Alice" (1 game, 1 win, 1 pt) into "Alicia"');
    });
  });

  describe("mergeTimeText", () => {
    it("is empty without a timestamp", () => {
      expect(
        mergeTimeText({
          keep_name: "Alicia",
          merge_name: "Alice",
          merged_at: 0,
        }),
      ).toBe("");
    });

    it("formats a real timestamp", () => {
      expect(
        mergeTimeText({
          keep_name: "Alicia",
          merge_name: "Alice",
          merged_at: 1_700_000_000,
        }).length,
      ).toBeGreaterThan(0);
    });
  });
});
