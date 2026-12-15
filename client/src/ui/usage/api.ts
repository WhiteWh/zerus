import { invoke } from "@tauri-apps/api/core";
import type { Status } from "./report";

// Serialize page reads across period changes. A closed view can have at
// most one in-flight request. Do not retry commands on ambiguous outcomes.
let pending = Promise.resolve();
export function request(request: object, cancelled?: () => boolean) {
  const next = pending.then(() => {
    if (cancelled?.()) throw Error();
    return invoke<string>("token_usage", { request });
  });
  pending = next.then(
    () => {},
    () => {},
  );
  return next;
}
export async function policy(payload: object = { action: "status" }): Promise<Status> {
  return JSON.parse(await request(payload));
}

// A slow peer cannot block a subsequent local view or a policy edit.
const pendingReads = [Promise.resolve(), Promise.resolve()];
export function report(host: string, request: object, cancelled: () => boolean) {
  const lane = host ? 1 : 0;
  const next = pendingReads[lane].then(() => {
    if (cancelled()) throw Error();
    return invoke<string>("token_report", { host, request });
  });
  pendingReads[lane] = next.then(() => {}, () => {});
  return next;
}
