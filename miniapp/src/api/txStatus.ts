import type { SubmitTxResponse, TxStatus, TxStatusResponse } from "./types";

export const TX_STATUS_MESSAGE: Record<TxStatus, string> = {
  submitted: "Transaction submitted, waiting for confirmation",
  confirmed: "Transaction confirmed",
  failed: "Transaction failed",
  expired: "Transaction expired before it was confirmed",
};

/**
 * Polls a submitted transaction until it settles. Gives up after `attempts` and leaves the
 * status as "submitted", since a transaction that has not been seen may still land. A failed
 * poll says nothing about the transaction, so it only uses up an attempt.
 */
export async function pollUntilSettled(
  tx: SubmitTxResponse,
  getStatus: (signature: string) => Promise<TxStatusResponse>,
  { attempts = 30, intervalMs = 3000 }: { attempts?: number; intervalMs?: number } = {},
): Promise<TxStatus> {
  let status = tx.status;
  for (let i = 0; i < attempts && status === "submitted"; i++) {
    await new Promise((resolve) => setTimeout(resolve, intervalMs));
    try {
      status = (await getStatus(tx.signature)).status;
    } catch {
      // Try again on the next attempt.
    }
  }
  return status;
}
