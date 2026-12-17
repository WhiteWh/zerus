import { describe, expect, it, vi } from "vitest";
import { questionText } from "./question-text";

vi.mock("../../i18n", async (importOriginal) => {
  const i18n = await importOriginal<typeof import("../../i18n")>();
  const { default: catalog } = await import("../../i18n.ru.json");
  return { ...i18n, tr: (source: string) => i18n.translateWithCatalog(catalog, "ru", source) };
});

describe("Codex update question text", () => {
  it("translates the supervisor's own prompt and action", () => {
    expect(questionText("codex_update", "Start Codex again?")).toBe("Запустить Codex снова?");
    expect(questionText("codex_update", "Close")).toBe("Закрыть");
  });

  it("preserves agent text even when the catalog contains the same words", () => {
    expect(questionText("another_question", "Close")).toBe("Close");
    expect(questionText("codex_update", "Cancel")).toBe("Cancel");
    expect(questionText("codex_update", "npm install -g @openai/codex")).toBe("npm install -g @openai/codex");
  });
});
