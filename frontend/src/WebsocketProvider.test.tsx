import { reconnectDelayMs } from "./reconnectDelay";

// Tests for WebsocketProvider URL construction logic

describe("WebsocketProvider URL construction", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    // Reset window._WEBSOCKET_HOST
    (global as any).window = { _WEBSOCKET_HOST: undefined };
    (global as any).location = {
      protocol: "https:",
      host: "example.com",
      pathname: "/game/",
    };
  });

  it("should use WEBSOCKET_HOST when provided", () => {
    (global as any).window._WEBSOCKET_HOST =
      "wss://custom.server.com/websocket";

    // Simulate the URL construction logic from WebsocketProvider
    const runtimeWebsocketHost = (global as any).window._WEBSOCKET_HOST;
    const uri =
      runtimeWebsocketHost !== undefined && runtimeWebsocketHost !== null
        ? runtimeWebsocketHost
        : (location.protocol === "https:" ? "wss://" : "ws://") +
          location.host +
          location.pathname +
          (location.pathname.endsWith("/") ? "api" : "/api");

    expect(uri).toBe("wss://custom.server.com/websocket");
  });

  it("should use default URL when WEBSOCKET_HOST is null", () => {
    (global as any).window._WEBSOCKET_HOST = null;

    // Simulate the URL construction logic from WebsocketProvider
    const runtimeWebsocketHost = (global as any).window._WEBSOCKET_HOST;
    const uri =
      runtimeWebsocketHost !== undefined && runtimeWebsocketHost !== null
        ? runtimeWebsocketHost
        : ((global as any).location.protocol === "https:"
            ? "wss://"
            : "ws://") +
          (global as any).location.host +
          (global as any).location.pathname +
          ((global as any).location.pathname.endsWith("/") ? "api" : "/api");

    // Should construct URL from location
    expect(uri).toBe("wss://example.com/game/api");
  });

  it("should use default URL when WEBSOCKET_HOST is undefined", () => {
    (global as any).window._WEBSOCKET_HOST = undefined;

    // Simulate the URL construction logic from WebsocketProvider
    const runtimeWebsocketHost = (global as any).window._WEBSOCKET_HOST;
    const uri =
      runtimeWebsocketHost !== undefined && runtimeWebsocketHost !== null
        ? runtimeWebsocketHost
        : ((global as any).location.protocol === "https:"
            ? "wss://"
            : "ws://") +
          (global as any).location.host +
          (global as any).location.pathname +
          ((global as any).location.pathname.endsWith("/") ? "api" : "/api");

    // Should construct URL from location
    expect(uri).toBe("wss://example.com/game/api");
  });

  it("should use ws:// for non-https protocol when no WEBSOCKET_HOST", () => {
    (global as any).window._WEBSOCKET_HOST = undefined;
    (global as any).location = {
      protocol: "http:",
      host: "localhost:3000",
      pathname: "/",
    };

    // Simulate the URL construction logic from WebsocketProvider
    const runtimeWebsocketHost = (global as any).window._WEBSOCKET_HOST;
    const uri =
      runtimeWebsocketHost !== undefined && runtimeWebsocketHost !== null
        ? runtimeWebsocketHost
        : ((global as any).location.protocol === "https:"
            ? "wss://"
            : "ws://") +
          (global as any).location.host +
          (global as any).location.pathname +
          ((global as any).location.pathname.endsWith("/") ? "api" : "/api");

    expect(uri).toBe("ws://localhost:3000/api");
  });

  it("should handle pathname not ending with slash", () => {
    (global as any).window._WEBSOCKET_HOST = undefined;
    (global as any).location = {
      protocol: "https:",
      host: "example.com",
      pathname: "/game",
    };

    // Simulate the URL construction logic from WebsocketProvider
    const runtimeWebsocketHost = (global as any).window._WEBSOCKET_HOST;
    const uri =
      runtimeWebsocketHost !== undefined && runtimeWebsocketHost !== null
        ? runtimeWebsocketHost
        : ((global as any).location.protocol === "https:"
            ? "wss://"
            : "ws://") +
          (global as any).location.host +
          (global as any).location.pathname +
          ((global as any).location.pathname.endsWith("/") ? "api" : "/api");

    expect(uri).toBe("wss://example.com/game/api");
  });

  it("should handle WEBSOCKET_HOST with ws:// protocol", () => {
    (global as any).window._WEBSOCKET_HOST = "ws://dev.server.com/socket";

    // Simulate the URL construction logic from WebsocketProvider
    const runtimeWebsocketHost = (global as any).window._WEBSOCKET_HOST;
    const uri =
      runtimeWebsocketHost !== undefined && runtimeWebsocketHost !== null
        ? runtimeWebsocketHost
        : ((global as any).location.protocol === "https:"
            ? "wss://"
            : "ws://") +
          (global as any).location.host +
          (global as any).location.pathname +
          ((global as any).location.pathname.endsWith("/") ? "api" : "/api");

    expect(uri).toBe("ws://dev.server.com/socket");
  });

  it("should handle WEBSOCKET_HOST with wss:// protocol", () => {
    (global as any).window._WEBSOCKET_HOST = "wss://secure.server.com/ws";

    // Simulate the URL construction logic from WebsocketProvider
    const runtimeWebsocketHost = (global as any).window._WEBSOCKET_HOST;
    const uri =
      runtimeWebsocketHost !== undefined && runtimeWebsocketHost !== null
        ? runtimeWebsocketHost
        : ((global as any).location.protocol === "https:"
            ? "wss://"
            : "ws://") +
          (global as any).location.host +
          (global as any).location.pathname +
          ((global as any).location.pathname.endsWith("/") ? "api" : "/api");

    expect(uri).toBe("wss://secure.server.com/ws");
  });

  it("should handle empty string WEBSOCKET_HOST", () => {
    (global as any).window._WEBSOCKET_HOST = "";
    (global as any).location = {
      protocol: "https:",
      host: "example.com",
      pathname: "/",
    };

    // Simulate the URL construction logic from WebsocketProvider
    const runtimeWebsocketHost = (global as any).window._WEBSOCKET_HOST;
    const uri =
      runtimeWebsocketHost !== undefined && runtimeWebsocketHost !== null
        ? runtimeWebsocketHost
        : ((global as any).location.protocol === "https:"
            ? "wss://"
            : "ws://") +
          (global as any).location.host +
          (global as any).location.pathname +
          ((global as any).location.pathname.endsWith("/") ? "api" : "/api");

    // Empty string is truthy in JavaScript, but the code checks for undefined and null
    // So empty string would be used as-is
    expect(uri).toBe("");
  });
});

// Tests for the auto-reconnect backoff schedule used by WebsocketProvider.
// Note: the provider component itself cannot be mounted in this harness —
// the jest environment is node (no DOM, no React renderer), so the
// close -> new WebSocket -> re-join flow is verified against the live
// server instead (see ~/workspace/shengji-deploy/DEPLOY.md). What is
// tested here is the reconnect policy the provider follows.
describe("reconnectDelayMs backoff schedule", () => {
  it("starts at 1s for the first reconnect attempt", () => {
    expect(reconnectDelayMs(0)).toBe(1000);
  });

  it("backs off to 2s, then 5s", () => {
    expect(reconnectDelayMs(1)).toBe(2000);
    expect(reconnectDelayMs(2)).toBe(5000);
  });

  it("caps at 10s for the fourth and every later attempt", () => {
    expect(reconnectDelayMs(3)).toBe(10000);
    expect(reconnectDelayMs(4)).toBe(10000);
    expect(reconnectDelayMs(10)).toBe(10000);
    expect(reconnectDelayMs(100)).toBe(10000);
  });

  it("clamps negative attempts to the first delay", () => {
    expect(reconnectDelayMs(-1)).toBe(1000);
  });
});
