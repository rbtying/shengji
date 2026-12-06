/// Optional per-room voice chat (manual Google Meet, issue #521).
/// The game hosts no audio: a player creates a Google Meet meeting and
/// pastes its link, which is pinned for the whole room.

export interface VoiceState {
  link: string | null;
  in_voice: string[];
}

/// A Google Meet link must start with this prefix (same rule as the
/// backend, which validates again on receipt).
export const MEET_LINK_PREFIX = "https://meet.google.com/";

const MAX_LINK_LEN = 256;

export const isMeetLink = (link: string): boolean => {
  const trimmed = link.trim();
  return (
    trimmed.length > 0 &&
    trimmed.length <= MAX_LINK_LEN &&
    trimmed.startsWith(MEET_LINK_PREFIX)
  );
};
