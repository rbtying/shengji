import * as React from "react";
import ReactModal from "react-modal";
import IconButton from "./IconButton";
import Microphone from "./icons/Microphone";
import VoicePane from "./VoicePane";
import { AppStateContext } from "./AppStateProvider";
import { WebsocketContext } from "./WebsocketProvider";

import type { JSX } from "react";

const contentStyle: React.CSSProperties = {
  position: "absolute",
  top: "50%",
  left: "50%",
  transform: "translate(-50%, -50%)",
};

const VoiceButton = (): JSX.Element => {
  const [modalOpen, setModalOpen] = React.useState<boolean>(false);
  const { state } = React.useContext(AppStateContext);
  const { send } = React.useContext(WebsocketContext);
  const hasLink = state.voice.link !== null;
  return (
    <>
      <IconButton
        style={{ paddingLeft: "10px", color: hasLink ? "#2e7d32" : undefined }}
        onClick={() => setModalOpen(true)}
        title={
          hasLink ? "Voice chat is on — click to join" : "Voice chat (optional)"
        }
      >
        <span style={{ position: "relative", display: "inline-block" }}>
          <Microphone width="2em" />
          {hasLink ? (
            <span
              style={{
                position: "absolute",
                top: "-0.1em",
                right: "-0.1em",
                width: "0.6em",
                height: "0.6em",
                borderRadius: "50%",
                background: "#2e7d32",
              }}
            />
          ) : null}
        </span>
      </IconButton>
      <ReactModal
        isOpen={modalOpen}
        onRequestClose={() => setModalOpen(false)}
        shouldCloseOnOverlayClick
        shouldCloseOnEsc
        style={{ content: contentStyle }}
      >
        <VoicePane
          voice={state.voice}
          ownName={state.name}
          onSetLink={(link) => send({ SetVoiceLink: { link } })}
          onClearLink={() => send("ClearVoiceLink")}
          onSetInVoice={(inVoice) =>
            send({ SetInVoice: { in_voice: inVoice } })
          }
        />
      </ReactModal>
    </>
  );
};

export default VoiceButton;
