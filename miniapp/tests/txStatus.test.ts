import { describe, expect, it } from "vitest";

import { pollUntilSettled } from "../src/api/txStatus";
import type { TxStatus, TxStatusResponse } from "../src/api/types";

function statuses(...results: (TxStatus | Error)[]) {
  let calls = 0;
  const getStatus = async (signature: string): Promise<TxStatusResponse> => {
    const result = results[Math.min(calls++, results.length - 1)]!;
    if (result instanceof Error) throw result;
    return { signature, status: result, error: null };
  };
  return { getStatus, calls: () => calls };
}

const options = { attempts: 4, intervalMs: 0 };

describe("pollUntilSettled", () => {
  it.each(["confirmed", "failed", "expired"] as const)("does not poll a tx already %s", async (status) => {
    const { getStatus, calls } = statuses("confirmed");
    expect(await pollUntilSettled({ signature: "s", status }, getStatus, options)).toBe(status);
    expect(calls()).toBe(0);
  });

  it("reports a failure seen after submission, through a failed poll", async () => {
    const { getStatus } = statuses("submitted", new Error("offline"), "failed");
    expect(await pollUntilSettled({ signature: "s", status: "submitted" }, getStatus, options)).toBe("failed");
  });

  it("never claims confirmation when it gives up", async () => {
    const { getStatus, calls } = statuses("submitted");
    expect(await pollUntilSettled({ signature: "s", status: "submitted" }, getStatus, options)).toBe("submitted");
    expect(calls()).toBe(4);
  });
});
