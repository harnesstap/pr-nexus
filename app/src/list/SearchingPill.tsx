import { RefreshIcon } from "../icons";
import { Tooltip } from "../Tooltip";

/**
 * "Searching GitHub…" at the top centre of the list while a view's GitHub
 * search runs. It floats over the first rows instead of pushing them, so the
 * list does not jump when it goes away. Reduced motion keeps the label and
 * drops the spin and the fade-in.
 */
export function SearchingPill() {
  return (
    <div className="pointer-events-none sticky top-1 z-20 flex h-0 justify-center overflow-visible">
      <span
        role="status"
        data-searching-pill=""
        className="searching-pill flex h-6 items-center gap-1.5 rounded-full border border-slate-700 bg-slate-900/95 px-2.5 text-xs text-slate-300 shadow-lg"
      >
        <span aria-hidden="true" className="inline-block h-3 w-3 rounded-full border-2 border-slate-600 border-t-sky-300 motion-safe:animate-spin" />
        Searching GitHub…
      </span>
    </div>
  );
}

/** What a view shows when it was never searched before: a few quiet rows under the pill. */
export function ListPlaceholder() {
  return (
    <div aria-hidden="true" data-list-placeholder="" className="space-y-2 px-1 pt-9">
      {[0, 1, 2].map((item) => (
        <div key={item} className="h-12 rounded-lg bg-slate-800/60 motion-safe:animate-pulse" />
      ))}
    </div>
  );
}

interface RefreshProps {
  /** Runs the view's own search again. Null when the view has no search of its own. */
  onRefresh: (() => void) | null;
  running: boolean;
}

/** The header's "Refresh this view": one view's search, not the whole sync. */
export function RefreshViewButton({ onRefresh, running }: RefreshProps) {
  const unavailable = onRefresh === null;
  return (
    <Tooltip
      label="Refresh this view"
      detail={unavailable ? "This view has no GitHub search of its own. Use Sync now in the sidebar to fetch everything." : "Search GitHub again for this view only"}
      align="end"
    >
      <button
        type="button"
        aria-label="Refresh this view"
        aria-busy={running}
        disabled={unavailable || running}
        className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-slate-400 hover:bg-slate-800 hover:text-slate-200 disabled:opacity-40 disabled:hover:bg-transparent disabled:hover:text-slate-400"
        onClick={() => onRefresh?.()}
      >
        <RefreshIcon className={running ? "motion-safe:animate-spin" : undefined} />
      </button>
    </Tooltip>
  );
}
