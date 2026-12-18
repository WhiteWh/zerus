import { expect, it } from "vitest";
import { installationState } from "./update-installation";

const app = { gui_source: "a".repeat(40), disk_release: "1.0.0", restart_required: false };
const cli = { version: "2.0.0", source: "b".repeat(40), disk: "current" as const };
const service = { connected: true, cli_installation: cli };

it("reports mixed builds only with two known revisions in a settled installation", () => {
  expect(installationState(app, service).mismatch).toBe(true);
  for (const source of ["", app.gui_source]) {
    expect(installationState(app, { ...service, cli_installation: { ...cli, source } }).mismatch).toBe(false);
  }
  expect(installationState(app, { connected: true }).mismatch).toBe(false);
  expect(installationState(app, { ...service, connected: false }).cli).toBeUndefined();
  expect(installationState(app, { ...service, executable_upgrade: { state: "draining" } })).toMatchObject({ changing: true, mismatch: false });
  expect(installationState(app, { ...service, cli_installation: { ...cli, disk: "replaced" } }).changing).toBe(true);
});

it("reserves restart for a complete replacement and hides stale mismatch guidance", () => {
  const ready = { ...app, restart_required: true, disk_release: "1.1.0" };
  expect(installationState(ready, service)).toMatchObject({ restart: true, mismatch: false });
  expect(installationState({ ...ready, disk_release: "" }, service))
    .toMatchObject({ incomplete: true, restart: false, mismatch: false });
  expect(installationState({ restart_required: false }).incomplete).toBe(false);
});

it("offers only the known original cask after a failed switch and stops after recovery", () => {
  for (const cask of ["zerus", "zerus@nightly", "zerus@dev"]) {
    const installed = { ...app, recovery_cask: cask };
    const command = installationState({ ...installed, disk_release: "" }).recovery;
    expect(command).toContain(`brew reinstall --cask ufna/zerus/${cask};`);
    expect(command).toContain(`brew install --cask ufna/zerus/${cask};`);
    expect(installationState(installed).recovery).toBeUndefined();
  }
  for (const recovery_cask of [null, "", "zerus; echo unsafe", "zerus@other"]) {
    expect(installationState({ ...app, disk_release: "", recovery_cask }).recovery).toBeUndefined();
  }
});
