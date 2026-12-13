import {
  boardToText,
  championBannerText,
  championSummaryText,
  championsByYear,
  championsNewestFirst,
  latestChampionGroup,
  monthlyMatrix,
  playerHistoryRows,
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

const stats = (
  name: string,
  nights: number,
  firsts: number,
  points: number,
) => ({
  name,
  nights,
  firsts,
  points,
  last_played_game: nights,
});

const board = (
  players: Record<string, { nights: number; firsts: number; points: number }>,
  overrides?: Partial<RoomWinnerBoard>,
): RoomWinnerBoard => {
  const poolPlayers = Object.fromEntries(
    Object.entries(players).map(([name, s]) => [
      name,
      stats(name, s.nights, s.firsts, s.points),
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
  firsts = 6,
  nights = 10,
): Champion => ({
  period,
  name,
  points,
  firsts,
  nights,
  crowned_at: 1_796_472_000,
});

describe("winner board helpers", () => {
  describe("winRate", () => {
    it("computes a rounded percentage", () => {
      expect(winRate(6, 10)).toBe("6/10 · 60%");
      expect(winRate(2, 10)).toBe("2/10 · 20%");
      expect(winRate(1, 3)).toBe("1/3 · 33%");
    });

    it("shows a dash with no nights played", () => {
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
      const b = board({ Alice: { nights: 10, firsts: 6, points: 12 } });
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
    it("sorts by points desc, then name asc (no firsts tiebreak)", () => {
      const sorted = sortBoardPlayers(
        poolForPeriod(
          board({
            Bob: { nights: 10, firsts: 5, points: 8 },
            Alice: { nights: 10, firsts: 6, points: 12 },
            Carol: { nights: 10, firsts: 7, points: 8 },
            Dave: { nights: 10, firsts: 5, points: 8 },
          }),
          "Month",
        ).players,
      ).map((p) => p.name);
      expect(sorted).toEqual(["Alice", "Bob", "Carol", "Dave"]);
    });
  });

  describe("rankedBoardPlayers", () => {
    it("shares ranks on points ties and skips after them", () => {
      const ranked = rankedBoardPlayers(
        poolForPeriod(
          board({
            Alice: { nights: 10, firsts: 6, points: 12 },
            Bob: { nights: 10, firsts: 5, points: 8 },
            Carol: { nights: 10, firsts: 5, points: 8 },
            Dave: { nights: 10, firsts: 1, points: 3 },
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
            Alice: { nights: 10, firsts: 6, points: 12 },
            Bob: { nights: 10, firsts: 4, points: 8 },
          }),
          "Month",
        ),
      ).toBe(
        "Winner Board (Dec 2026, 10 nights)\n1. Alice 12 pts Win 6/10 · 60%\n2. Bob 8 pts Win 4/10 · 40%",
      );
    });

    it("renders only the header for an empty board", () => {
      expect(boardToText(board({}), "Month")).toBe(
        "Winner Board (Dec 2026, 10 nights)",
      );
    });

    it("labels the quarter and year periods", () => {
      const b = board({ Alice: { nights: 10, firsts: 6, points: 12 } });
      expect(boardToText(b, "Quarter").split("\n")[0]).toBe(
        "Winner Board (Q4 2026, 10 nights)",
      );
      expect(boardToText(b, "Year").split("\n")[0]).toBe(
        "Winner Board (2026, 10 nights)",
      );
    });
  });

  describe("gameInPeriod and recentGamesForPeriod", () => {
    const nights = [
      gameEntry(1, { kind: "Month", year: 2026, index: 11 }, ["Alice"]),
      gameEntry(2, { kind: "Month", year: 2026, index: 12 }, ["Alice"]),
      gameEntry(3, { kind: "Month", year: 2027, index: 1 }, ["Alice"]),
    ];

    it("matches a game to its month, quarter, and year", () => {
      const dec = nights[1];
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

    it("filters recent nights by the selected period, newest first", () => {
      const b = board({}, { recent_games: nights });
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
        "Nov 2026 — Alice, 12 pts, Win 6/10 · 60%",
      );
      expect(championSummaryText(wall[2])).toBe(
        "2026 — Alice, 40 pts, Win 15/20 · 75%",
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

  describe("champion banner, wall by year, monthly matrix", () => {
    const dec = { kind: "Month", year: 2026, index: 12 } as Period;
    const coChamps = [
      champion(dec, "Alice", 14, 3, 10),
      champion(dec, "Bob", 14, 2, 10),
    ];

    it("groups co-champions for the banner", () => {
      const group = latestChampionGroup(board({}, { champions: coChamps }));
      expect(group?.champions.map((c) => c.name)).toEqual(["Alice", "Bob"]);
      expect(championBannerText(group!)).toBe(
        "Dec 2026 champion: Alice, Bob (14 pts)",
      );
      expect(latestChampionGroup(board({}))).toBeNull();
    });

    it("folds the wall by year, newest first", () => {
      const years = championsByYear(
        board(
          {},
          {
            champions: [
              champion({ kind: "Month", year: 2025, index: 12 }, "Carol"),
              ...coChamps,
              champion({ kind: "Year", year: 2026, index: 0 }, "Alice"),
            ],
          },
        ),
      );
      expect(years.map((y) => y.year)).toEqual([2026, 2025]);
      expect(years[0].months[0].champions).toHaveLength(2);
      expect(years[0].yearChampion?.champions[0].name).toBe("Alice");
      expect(years[1].months[0].champions[0].name).toBe("Carol");
    });

    it("builds the 12-month matrix from sessions", () => {
      const rows = monthlyMatrix(
        board(
          {},
          {
            sessions: [
              {
                period: { kind: "Month", year: 2026, index: 12 },
                mode: "FindingFriends",
                settled_at: 1,
                entries: [
                  { name: "weidong", points: 2, first: true, level: 12 },
                  { name: "Wang", points: 0, first: false, level: 9 },
                ],
              },
              {
                period: { kind: "Month", year: 2026, index: 11 },
                mode: "FindingFriends",
                settled_at: 1,
                entries: [{ name: "Wang", points: 2, first: true, level: 12 }],
              },
            ],
          },
        ),
      );
      expect(
        rows.map((r) => [r.name, r.months[10], r.months[11], r.total]),
      ).toEqual([
        ["Wang", 2, 0, 2],
        ["weidong", 0, 2, 2],
      ]);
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
        latestMerge(board({ Alice: { nights: 1, firsts: 1, points: 1 } })),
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
        ...board({ Alison: { nights: 3, firsts: 3, points: 6 } }),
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
      ).toBe('Merged "Alice" (1 night, 1 first, 1 pt) into "Alicia"');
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

  describe("playerHistoryRows", () => {
    it("sorts by games desc and formats rates", () => {
      const rows = playerHistoryRows({
        Bob: {
          name: "Bob",
          games: 10,
          wins: 4,
          games_defending: 4,
          wins_defending: 1,
          games_landlord: 0,
          wins_landlord: 0,
          ranks_up: 3,
        },
        Alice: {
          name: "Alice",
          games: 40,
          wins: 22,
          games_defending: 18,
          wins_defending: 11,
          games_landlord: 6,
          wins_landlord: 4,
          ranks_up: 15,
        },
        Carol: { name: "Carol", games: 0, wins: 0 },
      });
      expect(rows.map((r) => r.name)).toEqual(["Alice", "Bob"]);
      expect(rows[0].winRate).toBe("22/40 · 55%");
      expect(rows[0].defendingWinRate).toBe("11/18 · 61%");
      expect(rows[0].landlordWinRate).toBe("4/6 · 67%");
      expect(rows[0].ranksPerGame).toBe("0.38");
      expect(rows[1].landlordWinRate).toBe("—");
    });

    it("is empty for missing history (old boards)", () => {
      expect(playerHistoryRows(undefined)).toEqual([]);
      expect(playerHistoryRows({})).toEqual([]);
    });
  });
});
