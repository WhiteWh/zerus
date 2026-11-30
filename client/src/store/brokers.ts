import { createSignal } from "solid-js";
import * as bridge from "../bridge";

// Build brokers: the tab shows where this computer has the broker executor.
// Read once at start, like the Model servers list.
const [available, setAvailable] = createSignal(false);
let asked = false;

export const brokersAvailable = available;

export function checkBrokers() {
  if (asked) return;
  asked = true;
  bridge.brokersAvailable().then(setAvailable, () => setAvailable(false));
}
