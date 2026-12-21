import type { Batch, RowOut } from "../types";

// Only the live-status benchmark enables this. The pump has one pull in
// flight. Hold a batch reference only during synchronous store application.
export class LiveBatch {
  private received = 0;
  private decoded = 0;
  private applying?: { batch: Batch; start: number };

  receive() { this.received = Date.now(); }
  decode() { this.decoded = Date.now(); }
  begin(batch: Batch) { this.applying = { batch, start: Date.now() }; }
  end() { this.applying = undefined; }

  observation(id: string) {
    if (!this.applying || !this.received || this.decoded < this.received) return;
    const { batch, start } = this.applying;
    const matches = (row: RowOut) => row.computer + "\n" + row.key === id;
    if (!batch.upserts.some(matches) && !batch.replaces.some(r => r.rows.some(matches))) return;
    return { received: this.received, decoded: this.decoded, applying: start };
  }
}

export let liveBatch: LiveBatch | undefined;
export function timeLiveBatches() { return liveBatch = new LiveBatch(); }
