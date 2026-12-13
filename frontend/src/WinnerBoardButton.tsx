import * as React from "react";
import ReactModal from "react-modal";
import IconButton from "./IconButton";
import Trophy from "./icons/Trophy";
import WinnerBoardPane from "./WinnerBoardPane";
import { AppStateContext } from "./AppStateProvider";
import { WebsocketContext } from "./WebsocketProvider";

import type { JSX } from "react";

const contentStyle: React.CSSProperties = {
  position: "absolute",
  top: "50%",
  left: "50%",
  transform: "translate(-50%, -50%)",
};

const WinnerBoardButton = (): JSX.Element => {
  const [modalOpen, setModalOpen] = React.useState<boolean>(false);
  const { state } = React.useContext(AppStateContext);
  const { send } = React.useContext(WebsocketContext);
  return (
    <>
      <IconButton
        style={{ paddingLeft: "10px" }}
        onClick={() => setModalOpen(true)}
      >
        <Trophy width="2em" />
      </IconButton>
      <ReactModal
        isOpen={modalOpen}
        onRequestClose={() => setModalOpen(false)}
        shouldCloseOnOverlayClick
        shouldCloseOnEsc
        style={{ content: contentStyle }}
      >
        <WinnerBoardPane
          board={state.winnerBoard}
          ownName={state.name}
          onClear={(period) => send({ ClearWinnerBoard: { period } })}
          onMerge={(keepName, mergeName) =>
            send({
              MergeWinnerBoard: { keep_name: keepName, merge_name: mergeName },
            })
          }
          onUndo={() => send("UndoWinnerBoardMerge")}
          onSettle={() => send("SettleWinnerBoard")}
        />
      </ReactModal>
    </>
  );
};

export default WinnerBoardButton;
