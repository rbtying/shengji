import composedHandlers from "./websocketHandler";
import { AppState } from "./AppStateProvider";
import { isMeetLink } from "./voice";

describe("isMeetLink", () => {
  it("accepts Google Meet links", () => {
    expect(isMeetLink("https://meet.google.com/abc-defg-hij")).toBe(true);
    expect(isMeetLink("  https://meet.google.com/abc-defg-hij  ")).toBe(true);
  });

  it("rejects other links", () => {
    expect(isMeetLink("https://zoom.us/j/123")).toBe(false);
    // No path after the host is not a meeting link.
    expect(isMeetLink("https://meet.google.com")).toBe(false);
    expect(isMeetLink("")).toBe(false);
    expect(isMeetLink("https://meet.google.com/" + "a".repeat(300))).toBe(
      false,
    );
  });
});

describe("websocketHandler voice", () => {
  const baseState = {
    messages: [],
    voice: { link: null, in_voice: [] },
  } as unknown as AppState;

  it("updates voice state on a Voice message", () => {
    const partial = composedHandlers(
      baseState,
      {
        Voice: {
          link: "https://meet.google.com/abc-defg-hij",
          in_voice: ["Alice"],
        },
      },
      () => {},
    );
    expect(partial.voice).toEqual({
      link: "https://meet.google.com/abc-defg-hij",
      in_voice: ["Alice"],
    });
  });

  it("clears voice state when the link is cleared", () => {
    const partial = composedHandlers(
      baseState,
      { Voice: { link: null, in_voice: [] } },
      () => {},
    );
    expect(partial.voice).toEqual({ link: null, in_voice: [] });
  });
});
