import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { errorMessage, type ListRow, type ProjectDto } from "../api";
import { PlusIcon, SearchIcon } from "../icons";
import { Tooltip } from "../Tooltip";
import { plainText } from "../textInput";

const CANDIDATE_LIMIT = 12;
const SEARCH_DEBOUNCE_MS = 150;
const POPOVER_WIDTH = 384;

interface Props {
  project: ProjectDto;
  loadCandidates: (projectId: number, query: string, limit: number) => Promise<ListRow[]>;
  /** `false` means the PR was not linked and the caller already said why. */
  onLinkPr: (projectId: number, prId: number) => Promise<boolean | void> | boolean | void;
}

/**
 * Compact header button in a project view that opens a searchable popover to
 * link open pull requests to that project.
 */
export function ProjectAddPrPopover({ project, loadCandidates, onLinkPr }: Props) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [candidates, setCandidates] = useState<ListRow[]>([]);
  const [loadedKey, setLoadedKey] = useState<string | null>(null);
  const [addingId, setAddingId] = useState<number | null>(null);
  const [addedIds, setAddedIds] = useState<ReadonlySet<number>>(() => new Set());
  const [activeIndex, setActiveIndex] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);

  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const dialogId = useId();
  const titleId = useId();


  function place() {
    const rect = triggerRef.current?.getBoundingClientRect();
    if (!rect) {
      return;
    }
    const width = Math.min(POPOVER_WIDTH, Math.max(240, window.innerWidth - 16));
    const left = Math.max(8, Math.min(rect.right - width, window.innerWidth - width - 8));
    const top = Math.min(rect.bottom + 6, Math.max(8, window.innerHeight - 160));
    setPos({ left, top });
  }

  useLayoutEffect(() => {
    if (!open) {
      return;
    }
    place();
    inputRef.current?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onResize = () => place();
    const onDown = (event: MouseEvent) => {
      const target = event.target as Node;
      if (!panelRef.current?.contains(target) && !triggerRef.current?.contains(target)) {
        setOpen(false);
      }
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    window.addEventListener("resize", onResize);
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("resize", onResize);
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open) {
      return;
    }
    let cancel = false;
    const needle = query.trim();
    const requestKey = `${project.id}:${needle}`;
    const delay = needle ? SEARCH_DEBOUNCE_MS : 0;
    const timer = window.setTimeout(() => {
      void loadCandidates(project.id, needle, CANDIDATE_LIMIT)
        .then((rows) => {
          if (!cancel) {
            setCandidates(rows);
            setActiveIndex(0);
            setError(null);
            setLoadedKey(requestKey);
          }
        })
        .catch((err: unknown) => {
          if (!cancel) {
            setError(errorMessage(err));
            setLoadedKey(requestKey);
          }
        });
    }, delay);
    return () => {
      cancel = true;
      window.clearTimeout(timer);
    };
  }, [open, project.id, query, loadCandidates]);

  const loading = open && loadedKey !== `${project.id}:${query.trim()}`;
  const visibleCandidates = candidates.filter((row) => !addedIds.has(row.id));

  async function addCandidate(row: ListRow) {
    if (addingId !== null) {
      return;
    }
    setAddingId(row.id);
    setError(null);
    try {
      if ((await onLinkPr(project.id, row.id)) === false) {
        return;
      }
      setAddedIds((current) => {
        const next = new Set(current);
        next.add(row.id);
        return next;
      });
      setActiveIndex(0);
      inputRef.current?.focus();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setAddingId(null);
    }
  }

  return (
    <>
      <Tooltip label="Add PR" detail="Link an open pull request to this project" align="end">
        <button
          ref={triggerRef}
          type="button"
          aria-haspopup="dialog"
          aria-expanded={open}
          aria-controls={open ? dialogId : undefined}
          className="inline-flex h-7 items-center gap-1.5 rounded border border-slate-700 bg-slate-900 px-2.5 text-xs font-medium text-slate-200 hover:bg-slate-800 hover:text-white"
          onClick={() => {
            if (open) {
              setOpen(false);
            } else {
              setAddedIds(new Set());
              setQuery("");
              setLoadedKey(null);
              setError(null);
              setOpen(true);
            }
          }}
        >
          <PlusIcon size={13} />
          <span>Add PR</span>
        </button>
      </Tooltip>
      {open &&
        createPortal(
          <div
            ref={panelRef}
            id={dialogId}
            role="dialog"
            aria-labelledby={titleId}
            style={pos ? { left: pos.left, top: pos.top, width: Math.min(POPOVER_WIDTH, window.innerWidth - 16) } : undefined}
            className="fixed z-40 rounded-lg border border-slate-700 bg-slate-900 p-2.5 text-sm text-slate-200 shadow-2xl"
          >
            <div className="flex items-center justify-between gap-2 pb-2">
              <h2 id={titleId} className="truncate text-xs font-medium text-slate-300">
                Add PR to {project.name}
              </h2>
              <span className="shrink-0 text-[11px] text-slate-500">Enter to add · Esc</span>
            </div>
            <label className="relative flex items-center">
              <SearchIcon size={13} className="pointer-events-none absolute left-2.5 text-slate-500" />
              <input
                {...plainText}
                ref={inputRef}
                aria-label="Search pull requests to add"
                className="w-full rounded border border-slate-700 bg-slate-950 py-1.5 pl-8 pr-2.5 text-xs text-slate-100 placeholder:text-slate-500 focus:border-slate-500 focus:outline-none"
                placeholder="Title, repo, #number, or PR URL"
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "ArrowDown") {
                    event.preventDefault();
                    setActiveIndex((current) => Math.min(visibleCandidates.length - 1, current + 1));
                  } else if (event.key === "ArrowUp") {
                    event.preventDefault();
                    setActiveIndex((current) => Math.max(0, current - 1));
                  } else if (event.key === "Enter" && visibleCandidates.length > 0) {
                    event.preventDefault();
                    const picked = visibleCandidates[Math.min(activeIndex, visibleCandidates.length - 1)];
                    if (picked) {
                      void addCandidate(picked);
                    }
                  }
                }}
              />
            </label>
            {error && <p className="mt-2 text-xs text-rose-300">{error}</p>}
            <ul
              aria-label="Pull requests to add"
              className="mt-2 max-h-64 divide-y divide-slate-800/80 overflow-y-auto rounded border border-slate-800 bg-slate-950/60"
            >
              {loading && visibleCandidates.length === 0 ? (
                <li className="px-2.5 py-3 text-xs text-slate-500">Loading pull requests…</li>
              ) : visibleCandidates.length === 0 ? (
                <li className="px-2.5 py-3 text-xs text-slate-500">
                  {query.trim() ? "No matching open pull requests outside this project." : "All open pull requests are already in this project."}
                </li>
              ) : (
                visibleCandidates.map((row, index) => {
                  const highlighted = index === Math.min(activeIndex, visibleCandidates.length - 1);
                  return (
                    <li
                      key={row.id}
                      className={"flex items-center justify-between gap-2 px-2.5 py-1.5 " + (highlighted ? "bg-slate-800/80" : "hover:bg-slate-800/50")}
                      onMouseEnter={() => setActiveIndex(index)}
                    >
                      <div className="min-w-0 flex-1">
                        <p className="truncate text-xs text-slate-100">{row.title}</p>
                        <p className="truncate text-[11px] text-slate-500">
                          {row.repo}#{row.number} · {row.author_login}
                        </p>
                      </div>
                      <button
                        type="button"
                        disabled={addingId === row.id}
                        aria-label={"Add " + row.title}
                        className="shrink-0 rounded bg-slate-800 px-2 py-1 text-xs font-medium text-slate-200 hover:bg-slate-700 hover:text-white disabled:opacity-50"
                        onClick={() => void addCandidate(row)}
                      >
                        {addingId === row.id ? "Adding…" : "Add"}
                      </button>
                    </li>
                  );
                })
              )}
            </ul>
          </div>,
          document.body,
        )}
    </>
  );
}
