/** Exercise the actual themed dropdown, retaining callers' stable trigger selectors. */
export function chooseDropdown(trigger: HTMLButtonElement, value: string): void {
  if (trigger.disabled) throw Error("Dropdown is disabled");
  if (trigger.getAttribute("aria-expanded") !== "true") trigger.click();
  const list = document.getElementById(trigger.getAttribute("aria-controls") ?? "");
  const option = [...(list?.querySelectorAll<HTMLButtonElement>('[role="option"]') ?? [])].find((row) => row.dataset.value === value);
  if (!option || option.getAttribute("aria-disabled") === "true") throw Error("Dropdown option is unavailable");
  option.click();
}

/** Inspect the actual popup, then dismiss it without changing the selection. */
export function dropdownOptions(trigger: HTMLButtonElement): { value: string; label: string }[] {
  if (trigger.disabled) throw Error("Dropdown is disabled");
  trigger.click();
  const list = document.getElementById(trigger.getAttribute("aria-controls") ?? "");
  if (!list) throw Error("Dropdown did not open");
  const options = [...list.querySelectorAll<HTMLButtonElement>('[role="option"]')].map((row) => ({
    value: row.dataset.value!, label: row.textContent ?? "",
  }));
  trigger.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  return options;
}
