// @vitest-environment happy-dom
import { expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import { createComponent } from "solid-js";
import { agentPreviews } from "../../../store/agyPreview";
import { AgentsSection } from "./Agents";

it("reads each local preview once and sends a change only to the selected agent", async () => {
  const panel = document.body.appendChild(document.createElement("div"));
  const writes = Object.values(agentPreviews).map(agent => vi.spyOn(agent, "set").mockResolvedValue({outcome:"done"}));
  const reads = Object.values(agentPreviews).map(agent => vi.spyOn(agent, "recheck"));
  const dispose = render(() => createComponent(AgentsSection, {}), panel);
  try {
    expect(panel.querySelector("[data-preview-unknown]")).toBeNull();
    await vi.waitFor(() => expect(panel.querySelector<HTMLButtonElement>("#set-hermes-preview")!.disabled).toBe(false));
    expect(panel.querySelectorAll('[role="switch"]')).toHaveLength(3);
    for (const read of reads) expect(read).toHaveBeenCalledTimes(1);
    for (const write of writes) expect(write).not.toHaveBeenCalled();
    panel.querySelector<HTMLButtonElement>("#set-hermes-preview")!.click();
    expect(agentPreviews.hermes.set).toHaveBeenCalledExactlyOnceWith(true);
    expect(agentPreviews.qwen.set).not.toHaveBeenCalled();
    expect(agentPreviews.agy.set).not.toHaveBeenCalled();
  } finally {
    dispose();
    panel.remove();
    vi.restoreAllMocks();
  }
});
