import * as React from "react";
import styled from "styled-components";
import { GameBoardEntry, PeriodKind, RoomWinnerBoard } from "./gen-types";
import {
  boardToText,
  championSummaryText,
  championsNewestFirst,
  largestTrophyKind,
  latestMerge,
  mergeRecordKey,
  mergeSummaryText,
  mergeTimeText,
  periodKindPhrase,
  periodLabel,
  plural,
  poolForPeriod,
  rankedBoardPlayers,
  recentGamesForPeriod,
  trophyWidth,
  winRate,
} from "./winnerBoard";
import Trophy from "./icons/Trophy";

import type { JSX } from "react";

const Row = styled.div`
  display: table-row;
  line-height: 23px;
`;
const Cell = styled.div`
  display: table-cell;
  padding-right: 1em;
`;
const HeaderCell = styled.div`
  display: table-cell;
  padding-right: 1em;
  font-weight: bold;
`;

const modeName = (mode: string): string => {
  if (mode === "FindingFriends") {
    return "Finding Friends";
  }
  return "Tractor";
};

const gameSummaryText = (game: GameBoardEntry): string => {
  const parts = [
    `Game ${game.game_index ?? 0}`,
    modeName(game.mode ?? ""),
    (game.landlord_won ?? false) ? "Landlord team won" : "Landlord team lost",
  ];
  if (game.ended_early ?? false) {
    parts.push("Ended early");
  }
  return parts.join(" · ");
};

const copyToClipboard = async (text: string): Promise<boolean> => {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    // Fallback for contexts without clipboard permission.
    try {
      const ta = document.createElement("textarea");
      ta.value = text;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand("copy");
      document.body.removeChild(ta);
      return true;
    } catch {
      return false;
    }
  }
};

interface IProps {
  board: RoomWinnerBoard | null;
  ownName: string;
  onClear: (period: PeriodKind) => void;
  onMerge: (keepName: string, mergeName: string) => void;
  onUndo: () => void;
  onSettle: () => void;
}

const PERIOD_KINDS: PeriodKind[] = ["Month", "Quarter", "Year"];

const WinnerBoardPane = (props: IProps): JSX.Element => {
  const { board, ownName, onClear, onMerge, onUndo, onSettle } = props;
  const [selectedPeriod, setSelectedPeriod] =
    React.useState<PeriodKind>("Month");
  const [copied, setCopied] = React.useState<boolean | null>(null);
  const [clearArmed, setClearArmed] = React.useState<boolean>(false);
  const [settleArmed, setSettleArmed] = React.useState<boolean>(false);
  const [undoArmed, setUndoArmed] = React.useState<boolean>(false);
  const [showRecent, setShowRecent] = React.useState<boolean>(false);
  const [showChampions, setShowChampions] = React.useState<boolean>(true);
  const [mergeFrom, setMergeFrom] = React.useState<string | null>(null);
  const [mergeInto, setMergeInto] = React.useState<string>("");
  const [keepName, setKeepName] = React.useState<string>("");
  const copyTimer = React.useRef<number | null>(null);

  React.useEffect(() => {
    return () => {
      if (copyTimer.current !== null) {
        window.clearTimeout(copyTimer.current);
      }
    };
  }, []);

  const pool = board === null ? null : poolForPeriod(board, selectedPeriod);
  const ranked =
    board === null || pool === null ? [] : rankedBoardPlayers(pool.players);
  const lastMerge = board === null ? null : latestMerge(board);
  const lastMergeKey = lastMerge === null ? "" : mergeRecordKey(lastMerge);
  const champions = board === null ? [] : championsNewestFirst(board);
  const recentGames =
    board === null ? [] : recentGamesForPeriod(board, selectedPeriod);

  // The double-confirm arms the merge currently on display; if a
  // different merge becomes the latest (another player merged, or an
  // undo landed), disarm so the button cannot undo the wrong merge.
  // The clear confirm also disarms when the period tab changes, so the
  // button cannot clear a different period than the one confirmed.
  React.useEffect(() => {
    setUndoArmed(false);
  }, [lastMergeKey]);
  React.useEffect(() => {
    setClearArmed(false);
  }, [selectedPeriod]);
  // The settle confirm disarms when the board changes (a new game landed,
  // or someone else settled), so it cannot settle a stale session.
  React.useEffect(() => {
    setSettleArmed(false);
  }, [board]);
  // Merge candidates come from the year pool: it holds everyone who
  // played this year, while the selected period's pool may not.
  const yearPlayers = board?.year?.players ?? {};
  const otherNames = Object.keys(yearPlayers).filter((n) => n !== mergeFrom);

  const openMerge = (name: string): void => {
    const others = Object.keys(yearPlayers).filter((n) => n !== name);
    setMergeFrom(name);
    setMergeInto(others[0] ?? "");
    // Default: keep the other entry's name.
    setKeepName(others[0] ?? "");
  };

  const handleCopy = (): void => {
    if (board === null) {
      return;
    }
    void copyToClipboard(boardToText(board, selectedPeriod)).then((ok) => {
      setCopied(ok);
      if (copyTimer.current !== null) {
        window.clearTimeout(copyTimer.current);
      }
      copyTimer.current = window.setTimeout(() => setCopied(null), 2000);
    });
  };

  const handleClear = (): void => {
    if (!clearArmed) {
      setClearArmed(true);
      return;
    }
    setClearArmed(false);
    onClear(selectedPeriod);
  };

  const handleSettle = (): void => {
    if (!settleArmed) {
      setSettleArmed(true);
      return;
    }
    setSettleArmed(false);
    onSettle();
  };

  const handleUndo = (): void => {
    if (!undoArmed) {
      setUndoArmed(true);
      return;
    }
    setUndoArmed(false);
    onUndo();
  };

  // The entry being merged away: the one whose name is not kept.
  // Stats shown are for the year, which holds every game this year.
  const mergeSource =
    mergeFrom === null ? "" : keepName === mergeFrom ? mergeInto : mergeFrom;
  const mergeSourceStats =
    board?.year?.players?.[mergeSource] ?? pool?.players?.[mergeSource] ?? null;

  return (
    <div className="winnerBoard">
      <h3>Winner Board</h3>
      <div style={{ marginBottom: "0.5em" }}>
        {PERIOD_KINDS.map((kind) => {
          const label = periodLabel(
            kind === "Quarter"
              ? board?.quarter?.period
              : kind === "Year"
                ? board?.year?.period
                : board?.month?.period,
          );
          return (
            <button
              key={kind}
              onClick={() => setSelectedPeriod(kind)}
              style={{
                fontWeight: selectedPeriod === kind ? "bold" : undefined,
                marginRight: "0.5em",
              }}
            >
              {label !== "" ? label : kind}
            </button>
          );
        })}
      </div>
      {ranked.length === 0 ? (
        <p>
          No games finished {periodKindPhrase(selectedPeriod)} yet — the board
          will show up after the first game.
        </p>
      ) : (
        <>
          <div style={{ marginBottom: "0.5em" }}>
            <button onClick={handleCopy}>Copy standings</button>{" "}
            {copied === true ? <span>Copied ✓</span> : null}
            {copied === false ? (
              <span>Copy failed, please select and copy manually</span>
            ) : null}
            <button onClick={handleClear} style={{ marginLeft: "1em" }}>
              {clearArmed
                ? `Click again to confirm clearing ${periodKindPhrase(selectedPeriod)}`
                : `Clear ${periodKindPhrase(selectedPeriod)}'s board`}
            </button>
            <button onClick={handleSettle} style={{ marginLeft: "1em" }}>
              {settleArmed
                ? "Click again to confirm settling tonight"
                : "Settle tonight"}
            </button>
          </div>
          <p>
            Settling awards session points by each player&apos;s level — highest
            2, lowest 0, middle 1. If nobody settles tonight, the next game
            after a 6-hour break settles it automatically.
          </p>
          {lastMerge !== null ? (
            <div style={{ marginBottom: "0.5em" }}>
              Latest merge: {mergeSummaryText(lastMerge)}
              {mergeTimeText(lastMerge) !== ""
                ? ` (${mergeTimeText(lastMerge)})`
                : null}
              <button onClick={handleUndo} style={{ marginLeft: "1em" }}>
                {undoArmed ? "Click again to confirm undo" : "Undo"}
              </button>
            </div>
          ) : null}
          <div style={{ display: "table" }}>
            <Row>
              <HeaderCell>Rank</HeaderCell>
              <HeaderCell>Name</HeaderCell>
              <HeaderCell>Games</HeaderCell>
              <HeaderCell>Wins</HeaderCell>
              <HeaderCell>Win %</HeaderCell>
              <HeaderCell>Points</HeaderCell>
              <HeaderCell />
            </Row>
            {ranked.map((p) => {
              const isOwn = p.name === ownName;
              const trophyKind = largestTrophyKind(p.name, board?.champions);
              return (
                <Row
                  key={p.name}
                  style={
                    isOwn
                      ? { background: "#fff8e1", fontWeight: "bold" }
                      : undefined
                  }
                >
                  <Cell>{p.rank}</Cell>
                  <Cell>
                    {p.name}
                    {isOwn ? " (you)" : ""}
                    {trophyKind !== null ? (
                      <span
                        style={{
                          display: "inline-block",
                          verticalAlign: "middle",
                          marginLeft: "0.25em",
                          color: "#b8860b",
                        }}
                        title={`Champion (${trophyKind})`}
                      >
                        <Trophy width={trophyWidth(trophyKind)} />
                      </span>
                    ) : null}
                  </Cell>
                  <Cell>{p.games}</Cell>
                  <Cell>{p.wins}</Cell>
                  <Cell>{p.winRate}</Cell>
                  <Cell>{p.points}</Cell>
                  <Cell>
                    {ranked.length >= 2 ? (
                      <button onClick={() => openMerge(p.name)}>Merge</button>
                    ) : null}
                  </Cell>
                </Row>
              );
            })}
          </div>
          {mergeFrom !== null ? (
            <div
              style={{
                marginTop: "1em",
                borderTop: "1px solid #ccc",
                paddingTop: "0.5em",
              }}
            >
              <p>
                Merge “{mergeFrom}” with another entry (e.g. after a name
                change):
              </p>
              <label>
                Merge into:
                <select
                  value={mergeInto}
                  onChange={(e) => {
                    setMergeInto(e.target.value);
                    setKeepName(e.target.value);
                  }}
                >
                  {otherNames.map((n) => (
                    <option key={n} value={n}>
                      {n}
                    </option>
                  ))}
                </select>
              </label>{" "}
              <label>
                Keep name:
                <select
                  value={keepName}
                  onChange={(e) => setKeepName(e.target.value)}
                >
                  {[mergeInto, mergeFrom]
                    .filter((n, i, arr) => n !== "" && arr.indexOf(n) === i)
                    .map((n) => (
                      <option key={n} value={n}>
                        {n}
                      </option>
                    ))}
                </select>
              </label>
              {mergeSourceStats !== null && mergeSource !== "" ? (
                <p>
                  Merge “{mergeSource}” ({mergeSourceStats.games ?? 0}{" "}
                  {plural(mergeSourceStats.games ?? 0, "game", "games")},{" "}
                  {mergeSourceStats.wins ?? 0}{" "}
                  {plural(mergeSourceStats.wins ?? 0, "win", "wins")},{" "}
                  {mergeSourceStats.points ?? 0}{" "}
                  {plural(mergeSourceStats.points ?? 0, "pt", "pts")}, Win{" "}
                  {winRate(
                    mergeSourceStats.wins ?? 0,
                    mergeSourceStats.games ?? 0,
                  )}
                  ) into “{keepName}”. After merging, the “{mergeSource}” entry
                  will disappear; if you play under “{mergeSource}” again later,
                  a new entry will appear.
                </p>
              ) : null}
              <button
                onClick={() => {
                  if (mergeSource !== "" && keepName !== "") {
                    onMerge(keepName, mergeSource);
                    setMergeFrom(null);
                  }
                }}
              >
                Confirm merge
              </button>{" "}
              <button onClick={() => setMergeFrom(null)}>Cancel</button>
            </div>
          ) : null}
          {recentGames.length > 0 ? (
            <div style={{ marginTop: "1em" }}>
              <button onClick={() => setShowRecent(!showRecent)}>
                {showRecent
                  ? "Hide recent games"
                  : `Recent games (${recentGames.length})`}
              </button>
              {showRecent ? (
                <div style={{ marginTop: "0.5em" }}>
                  {recentGames.map((g) => (
                    <div
                      key={g.game_index ?? 0}
                      style={{ marginBottom: "0.5em" }}
                    >
                      <div>{gameSummaryText(g)}</div>
                      {(g.per_player ?? []).map((p) => (
                        <div key={p.name ?? ""} style={{ paddingLeft: "1em" }}>
                          {p.name ?? ""}: {p.points_collected ?? 0} trick
                          points, tier +{p.tier_points ?? 0},{" "}
                          {(p.won ?? false) ? "Won" : "Lost"}
                        </div>
                      ))}
                    </div>
                  ))}
                </div>
              ) : null}
            </div>
          ) : null}
        </>
      )}
      <div style={{ marginTop: "1em" }}>
        <button onClick={() => setShowChampions(!showChampions)}>
          {showChampions
            ? "Hide Champions Wall"
            : `Champions Wall (${champions.length})`}
        </button>
        {showChampions ? (
          <div style={{ marginTop: "0.5em" }}>
            {champions.length === 0 ? (
              <p>
                No champions crowned yet — the first champion is crowned at the
                end of the month.
              </p>
            ) : (
              champions.map((c) => {
                const kind = c.period?.kind as PeriodKind | undefined;
                return (
                  <div
                    key={`${c.period?.kind ?? ""}-${c.period?.year ?? 0}-${c.period?.index ?? 0}-${c.name ?? ""}`}
                    style={{ lineHeight: "23px" }}
                  >
                    <span
                      style={{
                        display: "inline-block",
                        verticalAlign: "middle",
                        marginRight: "0.5em",
                        color: "#b8860b",
                      }}
                    >
                      <Trophy width={trophyWidth(kind)} />
                    </span>
                    {championSummaryText(c)}
                  </div>
                );
              })
            )}
          </div>
        ) : null}
      </div>
    </div>
  );
};

export default WinnerBoardPane;
