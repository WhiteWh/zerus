// Real Machines screen, synthetic read replies and no machine writes or SSH.
// With Vite running: python3 scripts/menu-smoke.py --accessibility
//   --url http://127.0.0.1:1420/scripts/machines-accessibility-smoke.html
//   --title "Zerus Machines accessibility regression (synthetic)"
import { render } from "solid-js/web";
import { catalogScrollClearance } from "./catalogScroll";
import { machinesPage, setMachinesPage } from "../store/machines";
import { emptyMachines, type MachinesView } from "../types";
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/machines.css";

const failures: string[] = [], calls: string[] = [];
const startupReads = new Set(["pending_read_marks", "attention_marks", "cancel_content_search", "settings_get", "machine_resolve", "machines_view"]);
const check = (value: unknown, message: string) => { if (!value) failures.push(message); };
const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
const report = (value: unknown) => (window as unknown as { webkit: { messageHandlers: { result: { postMessage(text: string): void } } } }).webkit.messageHandlers.result.postMessage(JSON.stringify(value));
const view: MachinesView = { ...emptyMachines(), loaded: true, local: "fixture-local", connection_revision: "synthetic-revision", machines: [
  { alias: "fixture-peer", enabled: true, source: "local", inherited: false, transport: "ssh", wsl: null, test_runner: "", hostname: "peer.example.invalid", user: "fixture", port: null, identity_file: "", origin: "Synthetic machine" },
] };
Object.assign(window, { __TAURI_INTERNALS__: { transformCallback: () => 1, invoke: async (command: string, args: { alias?: string } = {}) => {
  if (command === "plugin:event|listen") return 1;
  calls.push(command);
  if (command === "pending_read_marks") return [];
  if (command === "attention_marks") return { marks: {}, replies: {} };
  if (command === "cancel_content_search") return null;
  if (command === "settings_get") return { values: {}, revision: 0 };
  if (command === "machines_view") return { ...machinesPage(), busy: true, refreshing: true };
  if (command === "machine_resolve" && (args.alias === "first" || args.alias === "second"))
    return { ...machinesPage(), effective: { alias: args.alias, pending: true, error: false, text: "Reading…", hostname: "", user: "", port: "", key: "" } };
  if (command === "machine_resolve" && args.alias === "fixture-peer") return { ...view, effective: { alias: args.alias, pending: false, error: false, text: "Synthetic connection read", hostname: "peer.example.invalid", user: "fixture", port: "22", key: "" } };
  failures.push(`Unexpected synthetic IPC: ${command}`);
  throw Error(`Unexpected synthetic IPC: ${command}`);
} } });
async function run() {
  setMachinesPage(view);
  const { MachinesScreen } = await import("../ui/screens/Machines");
  const dispose = render(() => <MachinesScreen />, document.getElementById("root")!);
  try {
    await frame();
    const cards = () => [...document.querySelectorAll<HTMLButtonElement>(".mach-card")];
    const button = (text: string) => [...document.querySelectorAll<HTMLButtonElement>("button")].find((row) => row.textContent?.trim() === text)!;
    const initial = cards();
    check(initial.length === 2, "local and saved peer are listed");
    const list = document.querySelector<HTMLElement>(".mach-list")!;
    check(catalogScrollClearance(list, initial[0]) >= 12, "scrollbar clears the selected machine");
    check(!document.querySelector("#mach-host") && !button("Remove from Zerus"), "local computer has no SSH form or removal action");
    for (const [index, name] of ["fixture-local", "fixture-peer"].entries()) {
      initial[index].focus(); initial[index].click(); await frame();
      check(document.activeElement === initial[index] && initial[index].getAttribute("aria-current") === "true", `${name}: selected button keeps focus`);
      check(document.querySelector(".mach-title h2")?.textContent === name, `${name}: exact editor target`);
    }
    const refresh = document.querySelector<HTMLButtonElement>('[aria-label="Refresh machines"]')!;
    const host = document.querySelector<HTMLInputElement>("#mach-host")!;
    const details = document.querySelector<HTMLDetailsElement>(".mach-effective")!;
    const remove = button("Remove from Zerus");
    const footer = document.querySelector(".mach-summary")!;
    check(footer.getBoundingClientRect().top > initial[1].getBoundingClientRect().bottom, "counts sit below the list");
    details.open = true;
    const before = host.getBoundingClientRect(), opacity = getComputedStyle(remove).opacity;
    refresh.click(); await frame();
    check(refresh.getAttribute("aria-busy") === "true" && refresh.disabled, "refresh is in progress");
    check(remove.disabled && getComputedStyle(remove).opacity === opacity, "remove is guarded without dimming the page");
    check(!host.disabled && host === document.querySelector("#mach-host") && before.top === host.getBoundingClientRect().top,
      "editor remains in place and writable");
    setMachinesPage({ ...machinesPage(), busy: false, refreshing: false }); await frame();
    check(cards()[1] === initial[1] && details.isConnected && details.open, "refresh preserves the selected card and disclosure");
    check(!remove.disabled && !refresh.disabled, "actions return after refresh");

    // Two peers with no overrides. Hold each read across a painted frame.
    details.open = false;
    const peers = ["first", "second"].map(alias => ({ ...view.machines[0], alias, hostname: "", user: "" }));
    setMachinesPage({ ...machinesPage(), machines: [...view.machines, ...peers] });
    const fields = () => ["host", "user", "port", "key"].map(id => document.getElementById("mach-" + id) as HTMLInputElement);
    const hints = () => fields().map(field => field.placeholder).join("|");
    const scheduleTop = () => document.querySelector(".mach-schedule")!.getBoundingClientRect().top;
    const reply = (alias: string, port: string) => setMachinesPage({ ...machinesPage(), effective: {
      alias, pending: false, error: false, transport: "ssh", distribution: "", hgs_path: "", hostname: alias + ".example", user: alias, port, key: "/keys/" + alias, text: "Details for " + alias,
    } });
    for (const [i, peer] of peers.entries()) {
      cards()[i + 2].click(); await frame();
      const top = scheduleTop();
      check(hints() === "|||", "first read shows neither another peer's values nor temporary defaults");
      check(details.isConnected && details.getAttribute("aria-busy") === "true", "details stay mounted during the read");
      reply(peer.alias, String(2200 + i)); await frame();
      check(top === scheduleTop(), "reading inherited values does not move the reconnect schedule");
    }
    const firstHints = "Inherited: first.example|Inherited: first|Inherited: 2200|Inherited: /keys/first";
    details.open = true;
    cards()[2].click();
    check(hints() === firstHints, "revisit paints the selected peer immediately");
    await frame();
    check(hints() === firstHints && details.open && details.textContent?.includes("Details for first"), "pending read preserves the peer's hints and expanded details");
    const current = fields();
    reply("first", "2222"); await frame();
    check(hints() === firstHints.replace("2200", "2222"), "fresh values replace inherited hints");
    check(fields().every((field, i) => field === current[i] && !field.value), "refresh never remounts or writes into the SSH fields");
    initial[1].click(); await frame();

    button("Add machine").click(); await frame();
    check(cards().length === 3 && cards()[2].classList.contains("draft"), "unsaved draft is listed");
    check(document.activeElement === document.getElementById("mach-alias"), "draft focuses its alias field");
    button("Discard draft").click(); await frame(); check(cards().length === 2, "discard removes only the draft card");
    button("Add machine").click(); await frame();
    check(cards()[0] === initial[0] && cards()[1] === initial[1], "selection and draft toggles never remount the saved cards");
    const input = (selector: string, value: string) => {
      const field = document.querySelector<HTMLInputElement>(selector)!;
      field.value = value;
      field.dispatchEvent(new InputEvent("input", { bubbles: true }));
      return field;
    };
    const alias = input("#mach-alias", "fixture-peer");
    check(alias.getAttribute("aria-invalid") === "true" && button("Save connection").disabled, "duplicate alias is explained");
    input("#mach-alias", "new-peer");
    const port = input("#mach-port", "70000");
    check(alias.getAttribute("aria-invalid") !== "true" && port.getAttribute("aria-invalid") === "true" && button("Save connection").disabled, "bad port flags just the port");
    const search = input(".catalog-search input", "example.invalid");
    check(cards().length === 2 && cards()[0].textContent?.includes("fixture-peer"), "host search shows peer and preserves the draft");
    search.focus();
    search.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await frame();
    check(cards().length === 3 && !document.querySelector<HTMLInputElement>(".catalog-search input")!.value && alias.value === "new-peer", "clearing search leaves draft unchanged");
    check(calls.every((command) => startupReads.has(command)), `unexpected IPC: ${calls.filter((command) => !startupReads.has(command)).join(", ")}`);
    const card_geometry = cards().map((card) => { const { x, y, width, height } = card.getBoundingClientRect(); return { x, y, width, height }; });
    // The fixture window owns this render while the native accessibility read runs.
    report({ failures, card_geometry, accessibility_lists: [{ name: "Machines", buttons: ["Computer, Not connected fixture-local", "Computer, Not connected fixture-peer", "New machine"] }], cases: ["local and peer selection", "delayed SSH hints and rapid peer changes", "draft add/discard", "saved buttons remain mounted", "no machine write or SSH"] });
  } catch (error) { dispose(); throw error; }
}
void run().catch((error) => report({ failures: [String(error)] }));
