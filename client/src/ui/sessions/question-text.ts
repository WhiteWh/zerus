import { tr, trNoop } from "../../i18n";

// Keep native choices and commands verbatim. These fixed strings belong to
// the Zerus supervisor and never participate in answer identity.
const updateCopy = new Set<string>([
  trNoop("Start Codex again?"),
  trNoop("Codex updated again. Automatic restart has already been used for this launch."),
  trNoop("Zerus could not confirm the update. Check the installer output in Terminal."),
  trNoop("Start again"),
  trNoop("Keep this session, folder and account. No message will be sent."),
  trNoop("Close"),
  trNoop("End this launch and keep the working folder."),
  trNoop("Restart Codex here once the update succeeds. If the result is unclear, choose whether to start again."),
  trNoop("After the update, choose whether to start Codex again."),
  trNoop("Run the update in Terminal. Codex exits when the installer finishes."),
]);
export const questionText = (id: string, value: string) =>
  id === "codex_update" && updateCopy.has(value) ? tr(value) : value;
