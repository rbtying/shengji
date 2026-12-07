import * as React from "react";
import { AppStateContext } from "./AppStateProvider";
import websocketHandler from "./websocketHandler";
import { TimerContext } from "./TimerProvider";
import memoize from "./memoize";
import WasmContext from "./WasmContext";
import { GameMessage } from "./gen-types";
import { reconnectDelayMs } from "./reconnectDelay";

import type { JSX } from "react";

interface Context {
  send: (value: any) => void;
}

export const WebsocketContext = React.createContext<Context>({
  send: () => {},
});

interface IProps {
  children: JSX.Element[] | JSX.Element;
}

interface JoinRoomMessage {
  room_name: string;
  name: string;
  disable_compression: boolean;
}

interface IBlobToArrayBufferQueue {
  enqueue: (blob: Blob, handler: (arr: ArrayBuffer) => void) => void;
}

const getFileReader: () => IBlobToArrayBufferQueue = memoize(() => {
  const queue: Array<{ blob: Blob; handler: (arr: ArrayBuffer) => void }> = [];
  const fr = new FileReader();
  fr.onload = () => {
    const next = queue.shift();
    if (next !== undefined) {
      next.handler(fr.result as ArrayBuffer);
      if (queue.length > 0) {
        fr.readAsArrayBuffer(queue[0].blob);
      }
    }
  };
  return {
    enqueue: (blob: Blob, handler: (arr: ArrayBuffer) => void) => {
      queue.push({ blob, handler });
      if (
        queue.length > 0 &&
        (fr.readyState === FileReader.EMPTY ||
          fr.readyState === FileReader.DONE)
      ) {
        fr.readAsArrayBuffer(queue[0].blob);
      }
    },
  };
});

const getBlobArrayBuffer: () => IBlobToArrayBufferQueue = memoize(() => {
  const queue: Array<{ blob: Blob; handler: (arr: ArrayBuffer) => void }> = [];
  const inflight: number[] = [];
  const onload = (arr: ArrayBuffer): void => {
    const next = queue.shift();
    if (next !== undefined) {
      inflight.shift();
      next.handler(arr);
      if (queue.length > 0) {
        inflight.push(0);
        queue[0].blob.arrayBuffer().then(onload, (err) => console.log(err));
      }
    }
  };
  return {
    enqueue: (blob: Blob, handler: (arr: ArrayBuffer) => void) => {
      queue.push({ blob, handler });
      if (inflight.length === 0 && queue.length > 0) {
        inflight.push(0);
        blob.arrayBuffer().then(onload, (err) => console.log(err));
      }
    },
  };
});

const isJoinRoomMessage = (value: any): value is JoinRoomMessage =>
  value !== null &&
  typeof value === "object" &&
  typeof value.room_name === "string" &&
  typeof value.name === "string" &&
  typeof value.disable_compression === "boolean";

const WebsocketProvider: React.FunctionComponent<
  React.PropsWithChildren<IProps>
> = (props: IProps) => {
  const { state, updateState } = React.useContext(AppStateContext);
  const { decodeWireFormat } = React.useContext(WasmContext);
  const { setTimeout, clearTimeout } = React.useContext(TimerContext);
  const [timer, setTimer] = React.useState<number | null>(null);

  // Because state/updateState are passed in and change every time something
  // happens, we need to maintain a reference to these props to prevent stale
  // closures which may happen if state/updateState is changed between when an
  // event listener is registered and when it fires.
  // https://reactjs.org/docs/hooks-faq.html#why-am-i-seeing-stale-props-or-state-inside-my-function
  const stateRef = React.useRef(state);
  const updateStateRef = React.useRef(updateState);
  const timerRef = React.useRef(timer);
  const setTimerRef = React.useRef(setTimer);
  const setTimeoutRef = React.useRef(setTimeout);
  const clearTimeoutRef = React.useRef(clearTimeout);
  // The socket currently in use. Unlike the state below, this is always
  // up-to-date inside event handlers and send(), so a reconnect never
  // leaves a stale socket behind.
  const wsRef = React.useRef<WebSocket | null>(null);
  // The exact JoinRoom payload the player sent, so a reconnect can re-join
  // the same room with the same name and pick up where they left off.
  const lastJoinRef = React.useRef<JoinRoomMessage | null>(null);
  // Set when the server kicks the player: a kicked player must not be
  // re-joined in a loop.
  const kickedRef = React.useRef(false);
  // Set when the provider unmounts, so no reconnect is scheduled afterwards.
  const unmountedRef = React.useRef(false);
  // Number of consecutive failed reconnect attempts (resets on open).
  const reconnectAttemptRef = React.useRef(0);
  // Pending reconnect timer, if one is scheduled.
  const reconnectTimerRef = React.useRef<number | null>(null);

  React.useEffect(() => {
    stateRef.current = state;
    updateStateRef.current = updateState;
  }, [state, updateState]);

  React.useEffect(() => {
    setTimeoutRef.current = setTimeout;
    clearTimeoutRef.current = clearTimeout;
  }, [setTimeout, clearTimeout]);

  React.useEffect(() => {
    timerRef.current = timer;
    setTimerRef.current = setTimer;
  }, [timer, setTimerRef]);

  React.useEffect(() => {
    unmountedRef.current = false;
    kickedRef.current = false;

    const connect = (): void => {
      const runtimeWebsocketHost = (window as any)._WEBSOCKET_HOST;
      const uri =
        runtimeWebsocketHost !== undefined && runtimeWebsocketHost !== null
          ? runtimeWebsocketHost
          : (location.protocol === "https:" ? "wss://" : "ws://") +
            location.host +
            location.pathname +
            (location.pathname.endsWith("/") ? "api" : "/api");

      const socket = new WebSocket(uri);
      wsRef.current = socket;

      socket.addEventListener("open", () => {
        reconnectAttemptRef.current = 0;
        updateStateRef.current({ connected: true, everConnected: true });
        // Re-join the room we were in before the connection dropped, if we
        // had already joined one. The server lets a player re-join with the
        // same name and pick up where they left off.
        if (lastJoinRef.current !== null) {
          socket.send(JSON.stringify(lastJoinRef.current));
        }
      });
      socket.addEventListener("close", () => {
        updateStateRef.current({ connected: false });
        if (kickedRef.current || unmountedRef.current) {
          return;
        }
        // The connection dropped (mobile browsers do this when a tab goes
        // to the background, the screen locks, or the network blips).
        // Reconnect with backoff instead of leaving the game frozen until
        // the player manually refreshes.
        if (reconnectTimerRef.current !== null) {
          clearTimeoutRef.current(reconnectTimerRef.current);
          reconnectTimerRef.current = null;
        }
        const delay = reconnectDelayMs(reconnectAttemptRef.current);
        reconnectAttemptRef.current += 1;
        reconnectTimerRef.current = setTimeoutRef.current(() => {
          reconnectTimerRef.current = null;
          if (!unmountedRef.current && !kickedRef.current) {
            connect();
          }
        }, delay);
      });
      socket.addEventListener("message", (event: MessageEvent) => {
        if (timerRef.current !== null) {
          clearTimeoutRef.current(timerRef.current);
        }
        setTimerRef.current(null);

        // Check if the message is text (uncompressed JSON) or binary (compressed)
        if (typeof event.data === "string") {
          // Plain text JSON message (uncompressed)
          try {
            const message = JSON.parse(event.data);
            if ("Kicked" in message) {
              kickedRef.current = true;
              socket.close();
            } else {
              updateStateRef.current({
                connected: true,
                everConnected: true,
                ...websocketHandler(stateRef.current, message, (msg) => {
                  socket.send(JSON.stringify(msg));
                }),
              });
            }
          } catch (e) {
            console.error("Failed to parse JSON message:", e);
          }
        } else {
          // Binary message (compressed)
          const f = (buf: ArrayBuffer): void => {
            const message = decodeWireFormat(
              new Uint8Array(buf),
            ) as GameMessage;
            if (message && typeof message === "object" && "Kicked" in message) {
              kickedRef.current = true;
              socket.close();
            } else {
              updateStateRef.current({
                connected: true,
                everConnected: true,
                ...websocketHandler(stateRef.current, message, (msg) => {
                  socket.send(JSON.stringify(msg));
                }),
              });
            }
          };

          if (event.data.arrayBuffer !== undefined) {
            const b2a = getBlobArrayBuffer();
            b2a.enqueue(event.data, f);
          } else {
            const frs = getFileReader();
            frs.enqueue(event.data, f);
          }
        }
      });
    };

    connect();

    return () => {
      unmountedRef.current = true;
      if (reconnectTimerRef.current !== null) {
        clearTimeoutRef.current(reconnectTimerRef.current);
        reconnectTimerRef.current = null;
      }
      if (timerRef.current !== null) {
        clearTimeoutRef.current(timerRef.current);
      }
      wsRef.current?.close();
    };
  }, []);

  const send = (value: any): void => {
    if (isJoinRoomMessage(value)) {
      // Remember the exact JoinRoom payload so a reconnect can re-join
      // the same room with the same name.
      lastJoinRef.current = value;
    }
    if (timerRef.current !== null) {
      clearTimeoutRef.current(timerRef.current);
    }
    // We expect a response back from the server within 5 seconds. Otherwise,
    // we should assume we have lost our websocket connection.
    const socket = wsRef.current;

    const localTimerRef = setTimeoutRef.current(() => {
      // Only act if this socket is still the current one: if the
      // connection already dropped and reconnected, a stale watchdog
      // must not knock the healthy new connection back to disconnected.
      if (timerRef.current === localTimerRef && wsRef.current === socket) {
        updateStateRef.current({ connected: false });
        // Close the stale socket so the reconnect path runs for a
        // half-open connection too.
        socket?.close();
      }
    }, 5000);

    setTimerRef.current(localTimerRef);
    if (socket !== null && socket.readyState === WebSocket.OPEN) {
      socket.send(JSON.stringify(value));
    }
  };

  // TODO(read this from consumers instead of globals)
  (window as any).send = send;

  return (
    <WebsocketContext.Provider value={{ send }}>
      {props.children}
    </WebsocketContext.Provider>
  );
};

export default WebsocketProvider;
