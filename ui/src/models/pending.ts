import type { Message } from "../api.ts";

/// How a locally shown pending message recognizes its stored copy.
export type PendingIdentity = {
  client_msg_id?: string;
  /// Slack's ts, once accepted.
  ts?: string | null;
  file_id?: string;
};

export const isStored = (id: PendingIdentity, stored: readonly Message[]): boolean =>
  stored.some(
    (m) =>
      (!!id.client_msg_id && m.client_msg_id === id.client_msg_id) ||
      (!!id.ts && m.ts === id.ts) ||
      (!!id.file_id && m.files.some((f) => f.id === id.file_id)),
  );
