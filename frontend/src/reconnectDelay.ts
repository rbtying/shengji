// Backoff schedule for WebSocket auto-reconnect (see WebsocketProvider).
// The first reconnect is attempted after 1s, then 2s, then 5s, and every
// further attempt after 10s. The delay resets after a successful connection.
const RECONNECT_DELAYS_MS = [1000, 2000, 5000, 10000];

export const reconnectDelayMs = (attempt: number): number =>
  RECONNECT_DELAYS_MS[
    Math.min(Math.max(attempt, 0), RECONNECT_DELAYS_MS.length - 1)
  ];
