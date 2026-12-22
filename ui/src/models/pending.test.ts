import { describe, it } from "node:test";
import assert from "node:assert/strict";
import type { Message } from "../api.ts";
import { isStored } from "./pending.ts";

const row = (extra: Partial<Message>) => ({ ts: "1.000001", files: [], ...extra }) as unknown as Message;

describe("isStored", () => {
  it("matches by client id, Slack ts or file id", () => {
    assert.equal(isStored({ client_msg_id: "a" }, [row({ client_msg_id: "a" })]), true);
    assert.equal(isStored({ client_msg_id: "a", ts: "1.000001" }, [row({})]), true);
    assert.equal(isStored({ file_id: "F1" }, [row({ files: [{ id: "F1" }] as Message["files"] })]), true);
  });
  it("never matches on missing identities", () => {
    assert.equal(isStored({}, [row({})]), false);
    assert.equal(isStored({ ts: null }, [row({})]), false);
    assert.equal(isStored({ client_msg_id: "a", ts: "2.000001", file_id: "F2" }, [row({ client_msg_id: "b" })]), false);
  });
});
