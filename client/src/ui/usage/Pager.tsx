import { tr } from "../../i18n";
import { Icon } from "../lib/icons";

export function Pager(p: { count: number; at: number; size: number; move: (n: number) => void }) {
  return (
    <span class="tu-pager">
      {p.count ? p.at + 1 + (p.size === 1 ? "" : "–" + Math.min(p.count, p.at + p.size)) + " / " + p.count : "0"}
      <button
        class="icon-btn"
        disabled={p.at === 0}
        aria-label={tr("Previous")}
        onClick={() => p.move(Math.max(0, p.at - p.size))}
      >
        <Icon name="chevron-left" size={14} />
      </button>
      <button
        class="icon-btn"
        disabled={p.at + p.size >= p.count}
        aria-label={tr("Next")}
        onClick={() => p.move(p.at + p.size)}
      >
        <Icon name="chevron-right" size={14} />
      </button>
    </span>
  );
}
