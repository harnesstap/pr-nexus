import { useEffect, useRef } from "react";
import { CloseIcon, LogoIcon, SearchIcon } from "../icons";
import { plainText } from "../textInput";
import { Tooltip } from "../Tooltip";

interface Props {
  open: boolean;
  query: string;
  onOpen: () => void;
  onQuery: (query: string) => void;
  /** Empties the query and collapses back to the icon. */
  onClose: () => void;
  /** Enter: opens the first match. */
  onEnter: () => void;
}

/**
 * The sidebar header row: the logo, then a search icon at the right end that
 * turns into a compact search box for views and projects.
 */
export function SidebarSearch({ open, query, onOpen, onQuery, onClose, onEnter }: Props) {
  const input = useRef<HTMLInputElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const wasOpen = useRef(open);

  useEffect(() => {
    if (open) {
      input.current?.focus();
    } else if (wasOpen.current) {
      button.current?.focus();
    }
    wasOpen.current = open;
  }, [open]);

  return (
    <div className="flex h-14 items-center gap-2 px-4" data-testid="sidebar-header">
      <LogoIcon size={20} className="shrink-0 text-violet-400" />
      {open ? (
        <div className="flex h-7 min-w-0 flex-1 items-center gap-1 rounded-md border border-slate-700 bg-slate-900 pl-2 pr-0.5 text-sm focus-within:border-violet-400">
          <SearchIcon size={14} className="shrink-0 text-slate-500" />
          <input
            {...plainText}
            ref={input}
            type="text"
            aria-label="Search views and projects"
            placeholder="Views and projects"
            value={query}
            onChange={(event) => {
              onQuery(event.target.value);
            }}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.preventDefault();
                event.stopPropagation();
                onClose();
              } else if (event.key === "Enter") {
                event.preventDefault();
                onEnter();
              }
            }}
            className="min-w-0 flex-1 bg-transparent text-slate-100 placeholder:text-slate-500 focus:outline-none"
          />
          <button
            type="button"
            aria-label="Clear sidebar search"
            className="grid h-6 w-6 shrink-0 place-items-center rounded text-slate-500 hover:bg-slate-800 hover:text-slate-200"
            onClick={onClose}
          >
            <CloseIcon size={14} />
          </button>
        </div>
      ) : (
        <>
          <span className="min-w-0 flex-1 truncate text-base font-semibold">PR Nexus</span>
          <Tooltip label="Search views and projects" align="end">
            <button
              ref={button}
              type="button"
              aria-label="Search views and projects"
              aria-expanded={false}
              className="-mr-1.5 grid h-7 w-7 shrink-0 place-items-center rounded-md text-slate-500 hover:bg-slate-800 hover:text-slate-200"
              onClick={onOpen}
            >
              <SearchIcon size={16} />
            </button>
          </Tooltip>
        </>
      )}
    </div>
  );
}
