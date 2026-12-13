import websocketHandler from "./websocketHandler";
import { AppState } from "./AppStateProvider";
import { GameMessage } from "./gen-types";

const baseState = (): AppState =>
  ({
    name: "Alice",
    messages: [],
    errors: [],
    gameStatistics: {
      gamesPlayed: 0,
      gamesPlayedAsDefending: 0,
      gamesPlayedAsLandlord: 0,
      gamesWon: 0,
      gamesWonAsDefending: 0,
      gamesWonAsLandlord: 0,
      ranksUp: 0,
    },
  }) as unknown as AppState;

const sampleBoard = {
  version: 1,
  room_name: "abcdefghijklmnop",
  month: {
    period: { kind: "Month", year: 2026, index: 12 },
    players: {
      Alice: {
        name: "Alice",
        games: 1,
        wins: 1,
        points: 1,
        last_played_game: 1,
      },
    },
    games: 1,
  },
  quarter: {
    period: { kind: "Quarter", year: 2026, index: 4 },
    players: {
      Alice: {
        name: "Alice",
        games: 1,
        wins: 1,
        points: 1,
        last_played_game: 1,
      },
    },
    games: 1,
  },
  year: {
    period: { kind: "Year", year: 2026, index: 0 },
    players: {
      Alice: {
        name: "Alice",
        games: 1,
        wins: 1,
        points: 1,
        last_played_game: 1,
      },
    },
    games: 1,
  },
  recent_games: [],
  champions: [],
  merges: [],
  updated_at: 0,
};

describe("websocketHandler winner board", () => {
  it("stores the board on a WinnerBoard message", () => {
    const message = {
      WinnerBoard: { board: sampleBoard },
    } as unknown as GameMessage;
    const partial = websocketHandler(baseState(), message, () => {});
    expect(partial).toEqual({ winnerBoard: sampleBoard });
  });

  it("leaves the board alone for other messages", () => {
    const message = { Message: "hello" } as unknown as GameMessage;
    const partial = websocketHandler(baseState(), message, () => {});
    expect(partial).not.toHaveProperty("winnerBoard");
  });
});
