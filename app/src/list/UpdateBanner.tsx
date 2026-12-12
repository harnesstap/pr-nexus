import { useEffect, useRef, useState } from "react";
import type { Api, InAppUpdate, UpdateInfo } from "../api";
import { ArrowUpCircleIcon, CloseIcon, CopyIcon, ExternalIcon } from "../icons";
import { every } from "../every";
import { Tooltip } from "../Tooltip";
import { dismissUpdate, updateDismissed } from "./hints";
import { downloadPercent, type InstallPhase, useUpdateInstall } from "./useUpdateInstall";

/** First check this long after launch, so startup work goes first. */
export const UPDATE_START_DELAY_MS = 4_000;
/** Re-check this often while the app stays open. */
export const UPDATE_CHECK_INTERVAL_MS = 6 * 60 * 60 * 1000;

export function updateSummary(update: UpdateInfo): string {
  if (update.kind === "dev") {
    const n = update.behind_by ?? 0;
    return `${n} ${n === 1 ? "commit" : "commits"} behind main`;
  }
  return `PR Nexus ${update.version} is available`;
}

/** What the banner offers: an in-app install, or a page to open. */
export interface UpdateOffer {
  kind: "release" | "dev";
  version: string;
  current: string;
  url: string;
  notes: string | null;
  /** True when "Update & restart" can install it here. */
  inApp: boolean;
  /** Dev builds: the pull-and-rebuild command. */
  command: string | null;
  behindBy: number | null;
}

/**
 * The signed in-app update wins; otherwise the GitHub release check (dev
 * builds, deb/rpm, releases without latest.json, or a failed updater).
 */
export function pickOffer(inApp: InAppUpdate | null, release: UpdateInfo | null): UpdateOffer | null {
  if (inApp?.status === "available" && inApp.version) {
    return {
      kind: "release",
      version: inApp.version,
      current: inApp.current,
      url: inApp.url ?? release?.url ?? "",
      notes: inApp.notes,
      inApp: true,
      command: null,
      behindBy: null,
    };
  }
  if (!release) {
    return null;
  }
  return {
    kind: release.kind,
    version: release.version,
    current: release.current,
    url: release.url,
    notes: null,
    inApp: false,
    command: release.command,
    behindBy: release.behind_by,
  };
}

function title(offer: UpdateOffer): string {
  if (offer.kind === "dev") {
    const n = offer.behindBy ?? 0;
    return `This build is ${n} ${n === 1 ? "commit" : "commits"} behind main`;
  }
  return `PR Nexus v${offer.version} is available`;
}

/**
 * The update bar across the top of the window (§10 D10). Checks a few
 * seconds after launch and every 6 h. "Update & restart" installs the signed
 * update in place; builds that cannot, or a failed check, get "Open release".
 * × hides it until the next launch; "Skip this version" in What's new hides
 * that version for good.
 */
export function UpdateBanner({ api }: { api: Api }) {
  const [offer, setOffer] = useState<UpdateOffer | null>(null);
  const [hidden, setHidden] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const { state, start } = useUpdateInstall(api);
  const busy = useRef(false);
  useEffect(() => {
    busy.current = state.phase === "downloading" || state.phase === "installing";
  }, [state.phase]);

  useEffect(() => {
    let cancel = false;
    const check = () => {
      if (busy.current) {
        return;
      }
      void Promise.all([
        api.inAppUpdateCheck ? api.inAppUpdateCheck().catch(() => null) : Promise.resolve(null),
        api.checkUpdate().catch((err: unknown) => {
          console.warn("update check failed", err);
          return null;
        }),
      ]).then(([inApp, release]) => {
        if (cancel || busy.current) {
          return;
        }
        const next = pickOffer(inApp, release);
        setOffer(next && !updateDismissed(next.version) ? next : null);
      });
    };
    let stop = () => {};
    const first = window.setTimeout(() => {
      check();
      stop = every(UPDATE_CHECK_INTERVAL_MS, check);
    }, UPDATE_START_DELAY_MS);
    return () => {
      cancel = true;
      window.clearTimeout(first);
      stop();
    };
  }, [api]);

  if (!offer || hidden === offer.version) {
    return null;
  }
  const openRelease = () => void api.openExternal(offer.url);
  const working = state.phase === "downloading" || state.phase === "installing";
  return (
    <div className="relative z-30">
      <div
        role="region"
        aria-label="Update"
        data-update-banner=""
        className="flex min-h-11 items-center gap-3 border-b border-violet-500/40 bg-gradient-to-r from-violet-600/30 via-violet-600/15 to-slate-950 px-4 py-1.5 text-sm"
      >
        <span className="flex shrink-0 text-violet-300">
          <ArrowUpCircleIcon size={18} />
        </span>
        <BannerText offer={offer} state={state} />
        {state.phase !== "error" && !working && (
          <button
            type="button"
            aria-expanded={open}
            data-update-notes=""
            className="shrink-0 whitespace-nowrap text-xs text-violet-200 underline decoration-violet-400/50 underline-offset-2 hover:text-white"
            onClick={() => setOpen((value) => !value)}
          >
            {offer.kind === "dev" ? "Details" : "What's new"}
          </button>
        )}
        <div className="ml-auto flex shrink-0 items-center gap-2">
          {state.phase === "error" && (
            <>
              {offer.inApp && (
                <button type="button" className={PRIMARY} onClick={start}>
                  Retry
                </button>
              )}
              <button type="button" className={SECONDARY} onClick={openRelease}>
                Open release
                <ExternalIcon size={12} />
              </button>
            </>
          )}
          {state.phase === "idle" &&
            (offer.inApp ? (
              <button type="button" className={PRIMARY} onClick={start}>
                Update &amp; restart
              </button>
            ) : (
              <button type="button" className={PRIMARY} onClick={openRelease}>
                {offer.kind === "dev" ? "View changes" : "Open release"}
                <ExternalIcon size={12} />
              </button>
            ))}
          {!working && (
            <Tooltip label="Hide until next launch" side="bottom" align="end">
              <button
                type="button"
                aria-label="Hide until next launch"
                className="flex h-7 w-7 items-center justify-center rounded text-slate-400 hover:bg-slate-800 hover:text-slate-200"
                onClick={() => {
                  setOpen(false);
                  setHidden(offer.version);
                }}
              >
                <CloseIcon size={14} />
              </button>
            </Tooltip>
          )}
        </div>
      </div>
      {open && !working && (
        <WhatsNew
          offer={offer}
          onClose={() => setOpen(false)}
          onOpenRelease={openRelease}
          onSkip={() => {
            dismissUpdate(offer.version);
            setOpen(false);
            setOffer(null);
          }}
        />
      )}
    </div>
  );
}

const PRIMARY =
  "flex h-7 items-center gap-1 whitespace-nowrap rounded-md bg-violet-600 px-3 text-xs font-medium text-white shadow-sm shadow-violet-950 hover:bg-violet-500 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-violet-300";
const SECONDARY =
  "flex h-7 items-center gap-1 whitespace-nowrap rounded-md border border-slate-600 px-3 text-xs text-slate-200 hover:bg-slate-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-violet-300";

function BannerText({ offer, state }: { offer: UpdateOffer; state: InstallPhase }) {
  if (state.phase === "downloading") {
    const percent = downloadPercent(state.downloaded, state.total);
    return (
      <div className="flex min-w-0 items-center gap-3">
        <span role="status" className="whitespace-nowrap font-medium text-slate-100">
          Downloading v{offer.version}…{percent === null ? "" : ` ${percent}%`}
        </span>
        <span
          role="progressbar"
          aria-label="Download progress"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent ?? undefined}
          className="relative h-1.5 w-48 overflow-hidden rounded-full bg-slate-800"
        >
          <span
            className={`absolute inset-y-0 left-0 rounded-full bg-violet-400 transition-[width] duration-200 ${percent === null ? "w-1/3 motion-safe:animate-pulse" : ""}`}
            style={percent === null ? undefined : { width: `${percent}%` }}
          />
        </span>
      </div>
    );
  }
  if (state.phase === "installing") {
    return (
      <span role="status" className="flex items-center gap-2 font-medium text-slate-100">
        <span aria-hidden="true" className="h-3.5 w-3.5 rounded-full border-2 border-violet-300 border-t-transparent motion-safe:animate-spin" />
        Installing &amp; restarting…
      </span>
    );
  }
  if (state.phase === "error") {
    return (
      <span role="alert" className="min-w-0 break-words text-rose-200">
        Update failed: {state.message}
      </span>
    );
  }
  return (
    <span className="min-w-0 truncate">
      <span className="font-medium text-slate-50">{title(offer)}</span>
      <span className="ml-2 text-xs text-slate-400">
        {offer.kind === "dev" ? `Built from ${offer.current} · main is at ${offer.version}` : `You have v${offer.current}`}
      </span>
    </span>
  );
}

function WhatsNew({ offer, onClose, onOpenRelease, onSkip }: { offer: UpdateOffer; onClose: () => void; onOpenRelease: () => void; onSkip: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    close.current = onClose;
  }, [onClose]);
  useEffect(() => {
    ref.current?.focus();
    const onKey = (event: KeyboardEvent) => event.key === "Escape" && close.current();
    const onDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (ref.current && target && !ref.current.contains(target) && !(target as Element).closest?.("[data-update-notes]")) {
        close.current();
      }
    };
    document.addEventListener("keydown", onKey);
    document.addEventListener("mousedown", onDown);
    return () => {
      document.removeEventListener("keydown", onKey);
      document.removeEventListener("mousedown", onDown);
    };
  }, []);
  const dev = offer.kind === "dev";
  return (
    <div
      ref={ref}
      role="dialog"
      aria-label={dev ? "Update details" : "What's new"}
      tabIndex={-1}
      className="absolute left-10 top-full z-30 mt-1 w-96 space-y-2 rounded-lg border border-slate-700 bg-slate-900 p-3 text-xs shadow-xl outline-none"
    >
      <p className="font-medium text-slate-100">{title(offer)}</p>
      {dev ? (
        <>
          <p className="text-slate-300">From the repo root:</p>
          <div className="flex items-start gap-1 rounded bg-slate-950 px-2 py-1.5">
            <code className="min-w-0 flex-1 break-words font-mono text-[11px] text-slate-200">{offer.command}</code>
            <button
              type="button"
              aria-label="Copy command"
              className="shrink-0 rounded p-0.5 text-slate-400 hover:text-slate-200"
              onClick={() => {
                void navigator.clipboard
                  ?.writeText(offer.command ?? "")
                  .then(() => setCopied(true))
                  .catch(() => setCopied(false));
              }}
            >
              <CopyIcon size={12} />
            </button>
          </div>
          {copied && (
            <p role="status" className="text-slate-400">
              Command copied.
            </p>
          )}
        </>
      ) : offer.notes ? (
        <div className="max-h-56 overflow-y-auto whitespace-pre-wrap rounded bg-slate-950 px-2 py-1.5 text-slate-300">{offer.notes}</div>
      ) : (
        <p className="text-slate-400">The release page lists the changes.</p>
      )}
      <div className="flex items-center gap-2 pt-1">
        <button type="button" className="flex items-center gap-1 whitespace-nowrap rounded px-2 py-1 text-violet-300 hover:bg-slate-800" onClick={onOpenRelease}>
          {dev ? "View changes" : "Open release"}
          <ExternalIcon size={12} />
        </button>
        <button type="button" className="ml-auto whitespace-nowrap rounded px-2 py-1 text-slate-400 hover:bg-slate-800 hover:text-slate-200" onClick={onSkip}>
          {dev ? "Skip this commit" : "Skip this version"}
        </button>
      </div>
    </div>
  );
}
