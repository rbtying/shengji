import * as React from "react";
import GameMode from "./GameMode";
import GameStatisticsButton from "./GameStatisticsButton";
import WinnerBoardButton from "./WinnerBoardButton";
import SettingsButton from "./SettingsButton";
import { GameModeSettings } from "./gen-types";

import type { JSX } from "react";

interface IProps {
  gameMode: GameModeSettings;
  chatLink?: string | null;
}

const Header = (props: IProps): JSX.Element => (
  <div>
    <h1>
      <GameMode gameMode={props.gameMode} />
      &nbsp;
      <SettingsButton />
      <GameStatisticsButton />
      <WinnerBoardButton />
    </h1>
    {props.chatLink !== undefined && props.chatLink !== null ? (
      <p>
        Join the chat at{" "}
        <a href={props.chatLink} target="_blank" rel="noreferrer">
          {props.chatLink}
        </a>
      </p>
    ) : null}
  </div>
);

export default Header;
