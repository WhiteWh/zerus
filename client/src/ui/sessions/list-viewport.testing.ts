import { beforeEach, vi } from "vitest";

/** happy-dom does not lay out elements. Give the real session viewport a
 * height while leaving the other components' measurements alone. */
export function useSessionViewport() {
  beforeEach(() => {
    const size = vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(function (this: HTMLElement) {
      return this.matches(".sp-scroll, .strip-scroll") ? 1200 : 0;
    });
    return () => size.mockRestore();
  });
}
