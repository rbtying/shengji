import * as React from "react";
import { VoiceState, isMeetLink } from "./voice";

import type { JSX } from "react";

interface IProps {
  voice: VoiceState;
  ownName: string;
  onSetLink: (link: string) => void;
  onClearLink: () => void;
  onSetInVoice: (inVoice: boolean) => void;
}

const VoicePane = (props: IProps): JSX.Element => {
  const { voice, ownName, onSetLink, onClearLink, onSetInVoice } = props;
  const [linkInput, setLinkInput] = React.useState<string>("");
  const [invalidLink, setInvalidLink] = React.useState<boolean>(false);
  const [clearArmed, setClearArmed] = React.useState<boolean>(false);

  const hasLink = voice.link !== null;
  const inVoice = voice.in_voice.includes(ownName);

  const handleSave = (): void => {
    if (!isMeetLink(linkInput)) {
      setInvalidLink(true);
      return;
    }
    setInvalidLink(false);
    onSetLink(linkInput.trim());
  };

  const handleClear = (): void => {
    if (!clearArmed) {
      setClearArmed(true);
      return;
    }
    setClearArmed(false);
    onClearLink();
  };

  const handleJoin = (): void => {
    if (voice.link !== null) {
      window.open(voice.link, "_blank");
      onSetInVoice(true);
    }
  };

  return (
    <div>
      <h3>Voice chat</h3>
      {!hasLink ? (
        <>
          <p>No voice chat yet.</p>
          <ol>
            <li>Click Create meeting to open Google Meet in a new tab.</li>
            <li>Copy the meeting link from the address bar.</li>
            <li>Paste it here and save.</li>
          </ol>
          <div>
            <button
              onClick={() =>
                window.open("https://meet.google.com/new", "_blank")
              }
              title="Free Meet group calls end after 60 minutes. With a Google AI Pro host, up to 24 hours."
            >
              Create meeting
            </button>
          </div>
          <div style={{ marginTop: "0.5em" }}>
            <input
              type="text"
              value={linkInput}
              placeholder="Paste the Google Meet link here"
              onChange={(e) => setLinkInput(e.target.value)}
              style={{ width: "24em", maxWidth: "100%" }}
            />{" "}
            <button onClick={handleSave}>Save link</button>
          </div>
          {invalidLink ? (
            <p>
              Please paste a Google Meet link (https://meet.google.com/...).
            </p>
          ) : null}
        </>
      ) : (
        <>
          <p>Voice chat is on.</p>
          <p>
            Meeting link:{" "}
            <a
              href={voice.link ?? undefined}
              target="_blank"
              rel="noreferrer"
              onClick={() => onSetInVoice(true)}
            >
              {voice.link}
            </a>
          </p>
          {voice.in_voice.length > 0 ? (
            <p>In voice now: {voice.in_voice.join(", ")}.</p>
          ) : null}
          <div>
            {inVoice ? (
              <span>You are in voice chat.</span>
            ) : (
              <button onClick={handleJoin}>Join voice chat</button>
            )}{" "}
            {inVoice ? (
              <button onClick={() => onSetInVoice(false)}>Leave voice</button>
            ) : null}{" "}
            <button onClick={handleClear} style={{ marginLeft: "1em" }}>
              {clearArmed
                ? "Click again to confirm clearing the link"
                : "Clear link"}
            </button>
          </div>
          <p>
            Voice is optional. The game never turns on your microphone — joining
            the meeting is your choice.
          </p>
          <p>
            Tip: allow microphone access in your browser; on the Meet join
            screen you can turn your camera off and microphone on before
            joining. No Google account is needed — guests can join with just a
            name.
          </p>
        </>
      )}
    </div>
  );
};

export default VoicePane;
