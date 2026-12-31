import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import { DismissedReviewChip } from "../slack/DismissedReviewChip";
import { DismissedReviewsGroupChip } from "../slack/DismissedReviewsGroup";
import { askLabel, groupAskLabel, useAskRereview, useAskRereviewGroup } from "../slack/rereview";
import type { Api, Explanation, ListRow, MentionsScope, PrDetail, PrOverview, SlackWorkspace } from "../api";
import { errorMessage } from "../api";
import { CloseButton } from "../CloseButton";
import { AlertIcon, CheckIcon, DeclinedIcon, GitHubIcon, MoreIcon } from "../icons";
import { isTypingTarget } from "../list/keys";
import { ago } from "../list/model";
import { SlackContextPanel } from "../list/SlackContextPanel";
import { stackMergeNote } from "../list/stack";
import { StarButton } from "../list/StarButton";
import { Tooltip } from "../Tooltip";
import { AutoMerge } from "./AutoMerge";
import { BotReviews } from "./BotReviews";
import { CloseDialog } from "./CloseDialog";
import { EditRequestDialog } from "./EditRequestDialog";
import { BranchAction, BranchCard, BranchError, RebaseConfirm, useBranch } from "./BranchCard";
import { Expander } from "./Expander";
import { NoteSection } from "./NoteSection";
import { draftView, type DraftView } from "./draft";
import { beginDraftFlip, offerOverview, settleDraftCall, settleDraftFlip, takeGeneration } from "./draftRecord";
import { ownerSeatTeams, peopleGroups, PeopleRow, requiredSeats } from "./People";
import { SlackLine } from "./SlackLine";
import { StatCards, VerdictIcon } from "./StatCards";
import { applyQueueVerdict } from "./mergeQueue";
import { StackSection } from "./StackSection";
import { behindLine, CONFLICTS_BLOCKER, DRAFT_BLOCKER, mergeVerdict, missingApprovals, TONE_TEXT } from "./status";

interface Props {
  api: Api;
  row: ListRow;
  /** Bumps after every sync so the overview refreshes. */
  version: number;
  onClose: () => void;
  onOpen: (url: string) => void;
  /** Opens the Slack request/bump preview for this PR. */
  onRequestReview?: () => void;
  onNotice: (text: string) => void;
  /**
   * The draft flag changed here: `true`/`false` optimistically, `null` to roll the
   * row back, and `"saved"` once GitHub agreed (the caller then refreshes).
   */
  onDraftChange?: (id: number, draft: boolean | null | "saved") => void;
  /** GitHub confirmed a merge made here; the caller drops the PR and closes the panel. */
  onMerged?: () => void;
  /** The pull request joined or left the merge queue; the caller refreshes the list. */
  onQueueChange?: () => void;
  /** GitHub confirmed a close, or the pull request was already closed or merged. */
  onClosed?: (ids: number[]) => void;
  /** Adds the full Slack threads and mention search (§7.10) as an expander. */
  slack?: { mentions: MentionsScope; workspaces?: SlackWorkspace[] };
  /** Stars or unstars this PR; the header shows the star when set. */
  onToggleStar?: () => void;
  /** Opens another pull request in this panel, for example a stack neighbour. */
  onOpenPr?: (id: number) => void;
  /** Snooze choices from the header menu. Absent keeps the menu to Close. */
  onSnooze?: (choice: "day" | "week" | "activity" | "off") => void;
  /** Mute or unmute from the header menu. */
  onMute?: (muted: boolean) => void;
  /** Owners for this PR, once `prDetail` returns. */
  onDetail?: (detail: PrDetail) => void;
  /** Opened from a URL and not stored. The panel only shows what was fetched. */
  ephemeral?: boolean;
  /** Overview for an ephemeral row. The panel does not ask again. */
  previewOverview?: PrOverview | null;
}

/** Panel width as a share of the window, remembered across launches. */
export const WIDTH_KEY = "pr-nexus.detail-width";
export const DEFAULT_WIDTH = 0.4;
const MIN_WIDTH = 0.28;
const MAX_WIDTH = 0.7;
const MIN_PX = 380;

export function clampWidth(share: number): number {
  return Number.isFinite(share) ? Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, share)) : DEFAULT_WIDTH;
}

function storedWidth(): number {
  try {
    const raw = window.localStorage.getItem(WIDTH_KEY);
    return raw === null ? DEFAULT_WIDTH : clampWidth(Number(raw));
  } catch {
    return DEFAULT_WIDTH;
  }
}

/**
 * The PR detail slide-over (§7.2): docked on the right while the list stays usable, so a
 * click or ↑/↓ in the list switches the PR. Esc or ✕ closes it.
 */
export function DetailPanel({ api, row, version, onClose, onOpen, onRequestReview, onNotice, onDraftChange, onMerged, onQueueChange, onClosed, slack, onToggleStar, onOpenPr, onSnooze, onMute, onDetail, ephemeral = false, previewOverview = null }: Props) {
  const [overview, setOverview] = useState<PrOverview | null>(ephemeral ? previewOverview : null);
  const [overviewError, setOverviewError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(ephemeral);
  const [detail, setDetail] = useState<PrDetail | null>(null);
  const onDetailRef = useRef(onDetail);
  useEffect(() => {
    onDetailRef.current = onDetail;
  }, [onDetail]);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [width, setWidth] = useState(storedWidth);
  const [flipping, setFlipping] = useState(false);
  const [confirmClose, setConfirmClose] = useState(false);
  const [editRequest, setEditRequest] = useState(false);
  /** Bumped after a Slack request edit so the Slack card reads the thread again. */
  const [slackEdits, setSlackEdits] = useState(0);
  const panelRef = useRef<HTMLElement>(null);
  const branch = useBranch({
    api,
    prId: row.id,
    overview,
    fresh: loaded && !overviewError && !ephemeral,
    ephemeral,
    onOverview: (next, observed) => {
      if (offerOverview(row.id, next, observed)) setOverview(next);
    },
    onNotice,
  });

  // Cache first so the cards show at once, then GitHub; again after every sync.
  // Each read keeps the generation it started with, so a late draft copy cannot
  // replace the overview a newer mark-ready already stored.
  useEffect(() => {
    if (ephemeral) {
      return;
    }
    let cancel = false;
    const cachedGen = takeGeneration();
    const freshGen = takeGeneration();
    api
      .prOverview(row.id, false)
      .then((cached) => {
        if (cancel || !cached || !offerOverview(row.id, cached, cachedGen)) return;
        setOverview((current) => current ?? cached);
      })
      .catch(() => undefined);
    api
      .prOverview(row.id, true)
      .then((fresh) => {
        if (cancel) return;
        setOverviewError(null);
        if (fresh && offerOverview(row.id, fresh, freshGen)) setOverview(fresh);
      })
      .catch((err: unknown) => !cancel && setOverviewError(errorMessage(err)))
      .finally(() => !cancel && setLoaded(true));
    return () => {
      cancel = true;
    };
  }, [api, row.id, version, ephemeral]);

  useEffect(() => {
    if (ephemeral) {
      return;
    }
    let cancel = false;
    api
      .prDetail(row.id)
      .then((next) => {
        if (cancel) {
          return;
        }
        setDetail(next);
        onDetailRef.current?.(next);
      })
      .catch((err: unknown) => !cancel && setDetailError(errorMessage(err)));
    return () => {
      cancel = true;
    };
  }, [api, row.id, ephemeral]);

  // The minimum time between bumps, from settings (0 = no limit).
  const [minBumpHours, setMinBumpHours] = useState(0);
  useEffect(() => {
    let live = true;
    api
      .loadPreferences()
      .then((prefs) => live && setMinBumpHours(prefs.min_bump_interval_hours))
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [api]);

  // Esc closes the panel before the list sees it (the list clears its selection on Esc).
  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (event.key !== "Escape" || document.querySelector('[role="dialog"][aria-modal="true"]')) {
        return;
      }
      const target = event.target instanceof HTMLElement ? event.target : null;
      if (isTypingTarget(target) && !panelRef.current?.contains(target)) {
        return;
      }
      event.stopPropagation();
      onClose();
    }
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onClose]);

  function resize(share: number) {
    const next = clampWidth(share);
    setWidth(next);
    try {
      window.localStorage.setItem(WIDTH_KEY, String(next));
    } catch {
      // Private mode: the width just isn't remembered.
    }
  }

  function startDrag(event: React.PointerEvent<HTMLDivElement>) {
    event.preventDefault();
    const move = (moved: PointerEvent) => resize((window.innerWidth - moved.clientX) / window.innerWidth);
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  async function toggleDraft() {
    const view = draftView(row, overview);
    if (!view.available || flipping || !overview) return;
    const before = overview;
    const next = !view.draft;
    const observed = beginDraftFlip(row.id, next);
    setFlipping(true);
    setOverview({
      ...before,
      is_draft: next,
      merge_state: next ? "draft" : before.merge_state === "draft" ? "unknown" : before.merge_state,
    });
    onDraftChange?.(row.id, next);
    try {
      const fresh = await api.setPrDraft(row.id, next);
      settleDraftCall(row.id, observed, fresh, next);
      setOverview(fresh);
      onDraftChange?.(row.id, "saved");
      onNotice(next ? `#${row.number} is a draft again` : `#${row.number} is ready for review`);
    } catch (err) {
      settleDraftFlip(row.id, observed, { ok: false });
      setOverview(before);
      onDraftChange?.(row.id, null);
      onNotice(`Couldn't ${next ? "convert to draft" : "mark ready for review"}: ${errorMessage(err)}`);
    } finally {
      setFlipping(false);
    }
  }

  const draft = draftView(row, overview);
  const state = overview
    ? overview.state === "open" && overview.is_draft
      ? "draft"
      : overview.state
    : row.state === "open" && row.is_draft
      ? "draft"
      : row.state;
  const verdict = overview ? applyQueueVerdict(overview, mergeVerdict(overview, branch.view.behindBy, detail)) : null;
  /** The fix that sits on a blocker's row: Mark ready on the draft line, Update branch or Resolve on the branch line. */
  const blockerAction = (text: string, only: boolean): ReactNode => {
    if (ephemeral || overview?.state !== "open") {
      return undefined;
    }
    if (draft.draft && (text === DRAFT_BLOCKER || only)) {
      return <DraftAction draft={draft} busy={flipping} onToggle={() => void toggleDraft()} />;
    }
    const branchLine =
      branch.view.state === "update_required" ? behindLine(branch.view.behindBy) : branch.view.state === "conflicts" ? CONFLICTS_BLOCKER : null;
    return branchLine !== null && (text === branchLine || only) ? <BranchAction branch={branch} onOpen={onOpen} /> : undefined;
  };
  const files = detail ? `${detail.files.length}${detail.files_truncated ? "+" : ""}` : "…";

  return (
    <aside
      ref={panelRef}
      aria-labelledby="pr-detail-title"
      data-testid="detail-panel"
      data-detail-panel=""
      style={{ width: `${width * 100}%`, minWidth: MIN_PX }}
      className="relative flex h-full shrink-0 flex-col border-l border-slate-800 bg-slate-900 text-sm text-slate-200 shadow-[-12px_0_32px_rgba(0,0,0,0.35)]"
    >
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize the detail panel"
        aria-valuenow={Math.round(width * 100)}
        aria-valuemin={MIN_WIDTH * 100}
        aria-valuemax={MAX_WIDTH * 100}
        tabIndex={0}
        onPointerDown={startDrag}
        onKeyDown={(event) => {
          if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
            event.preventDefault();
            event.stopPropagation();
            resize(width + (event.key === "ArrowLeft" ? 0.02 : -0.02));
          }
        }}
        className="absolute inset-y-0 -left-1 z-10 w-2 cursor-col-resize outline-none hover:bg-violet-500/30 focus-visible:bg-violet-500/40"
      />
      <header className="flex items-start gap-3 border-b border-slate-800 px-5 pb-3 pt-4">
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-2">
            <StateBadge state={state} />
            <Tooltip label={row.repo} detail={`${overview?.base_ref ?? ""} ← ${overview?.head_ref ?? row.head_ref}`} align="start" className="min-w-0">
              <span tabIndex={0} className="block min-w-0 truncate text-xs text-slate-500 outline-none">
                {row.repo}
                {" · "}
                <span className="font-mono">{overview?.base_ref ?? "…"}</span>
                {" ← "}
                <span className="font-mono">{overview?.head_ref ?? row.head_ref}</span>
              </span>
            </Tooltip>
          </div>
          <Tooltip label={`#${row.number} ${row.title}`} wide align="start" className="min-w-0">
            <h2 id="pr-detail-title" tabIndex={0} className="mt-1.5 text-base font-semibold leading-snug break-words outline-none">
              <span className="text-slate-500">#{row.number}</span> {row.title}
            </h2>
          </Tooltip>
          {!ephemeral && <DismissedReviews row={row} />}
        </div>
        <div className="flex shrink-0 items-center gap-0.5">
          {onToggleStar && <StarButton starred={row.starred} title={row.title} size={16} onToggle={onToggleStar} />}
          <IconButton label="Open on GitHub" shortcut="O" onClick={() => onOpen(row.url)}>
            <GitHubIcon size={16} />
          </IconButton>
          {row.state === "open" && !ephemeral && (
            <HeaderMenu
              canClose={overview?.viewer.can_close !== false}
              onClosePr={() => setConfirmClose(true)}
              snoozed={row.snoozed}
              muted={row.muted}
              onSnooze={onSnooze}
              onMute={onMute}
              onEditRequest={row.slack ? () => setEditRequest(true) : undefined}
            />
          )}
          <CloseButton label="Close details" onClick={onClose} />
        </div>
      </header>

      <div className="min-h-0 flex-1 space-y-5 overflow-y-auto px-5 py-4">
        {!overview && !loaded && <Skeleton />}
        {!overview && loaded && (
          <p className="rounded-lg border border-slate-800 p-3 text-slate-400">
            {overviewError ? `Could not load this pull request: ${overviewError}` : "This provider has no overview for this pull request."}
          </p>
        )}
        {overview && (
          <>
            {ephemeral && <p className="text-xs text-slate-400">Opened from GitHub. Not in your lists.</p>}
            <StatCards overview={overview} owners={detail} onOpen={onOpen} branch={<BranchCard branch={branch} onOpen={onOpen} />} />
            <BotReviews reviews={overview.bot_reviews} onOpen={onOpen} />
            <BranchError branch={branch} />
            <RebaseConfirm branch={branch} headRef={overview.head_ref} />
            {verdict && (
              <section aria-label="Merge" className="flex flex-col gap-2 rounded-lg border border-slate-800 bg-slate-950/40 p-3" data-testid="merge-verdict">
                <div className="flex min-w-0 items-center gap-2">
                  <span className={`shrink-0 ${TONE_TEXT[verdict.tone]}`}>
                    <VerdictIcon tone={verdict.tone} />
                  </span>
                  <Tooltip
                    label="How this is worked out"
                    detail="GitHub doesn't say exactly who may press Merge, so this comes from the merge state, your permission and the branch rules your token can read."
                    align="start"
                    className="min-w-0"
                  >
                    <p tabIndex={0} className={`truncate font-medium outline-none ${TONE_TEXT[verdict.tone]}`}>
                      {verdict.title}
                    </p>
                  </Tooltip>
                </div>
                <BlockerList
                  items={(verdict.blockers.length > 1 ? verdict.blockers : [verdict.reason]).map((text) => ({
                    text,
                    action: blockerAction(text, verdict.blockers.length <= 1),
                  }))}
                  bullets={verdict.blockers.length > 1}
                />
                {overview.state === "open" && !ephemeral && (
                  <div data-testid="merge-controls" className="flex flex-wrap items-center gap-2 border-t border-slate-800/70 pt-2">
                    <AutoMerge
                      api={api}
                      prId={row.id}
                      overview={overview}
                      onChange={(next, observed) => offerOverview(row.id, next, observed) && setOverview(next)}
                      onNotice={onNotice}
                      onMerged={onMerged}
                      onQueueChange={onQueueChange}
                      hint={stackMergeNote(overview.base_ref, row.stack)}
                    />
                    {!draft.draft && <DraftAction draft={draft} busy={flipping} onToggle={() => void toggleDraft()} />}
                  </div>
                )}
              </section>
            )}
            {/* The one primary action, right under "can I merge": asking for review is what unblocks it. */}
            {!ephemeral && <SlackLine api={api} prId={row.id} version={version + slackEdits} minBumpHours={minBumpHours} onOpen={onOpen} onRequest={onRequestReview} workspaces={slack?.workspaces} />}
            {overviewError && (
              <p className="text-xs text-amber-200">
                Showing the copy from {ago(overview.fetched_at, new Date())}; refreshing failed: {overviewError}
              </p>
            )}
            {!ephemeral && <StackSection api={api} prId={row.id} onOpen={(id) => onOpenPr?.(id)} />}
            <PeopleRow
              groups={peopleGroups(overview, detail ? requiredSeats(overview.reviewers, ownerSeatTeams(detail?.mandatory_teams ?? [], detail?.owner_groups ?? [], row.owner_teams), detail?.approved_teams ?? [], detail?.owner_groups ?? []) : [])}
              missing={missingApprovals(overview, detail)}
            />
          </>
        )}
        {!overview && !ephemeral && (
          <SlackLine api={api} prId={row.id} version={version + slackEdits} minBumpHours={minBumpHours} onOpen={onOpen} onRequest={onRequestReview} workspaces={slack?.workspaces} />
        )}
        {!ephemeral && <NoteSection api={api} prId={row.id} />}
        {!ephemeral && <div>
          <Expander title={`Files changed (${files})`} aside={detail?.codeowners_path ? "with code owners" : undefined}>
            <FilesBody detail={detail} error={detailError} />
          </Expander>
          <Expander title="Details">
            <DetailsBody detail={detail} error={detailError} />
          </Expander>
          {slack && (
            <Expander title="Slack threads and mentions">
              <SlackContextPanel api={api} prId={row.id} mentions={slack.mentions} onOpen={onOpen} />
            </Expander>
          )}
        </div>}
        {overview && <p className="text-[11px] text-slate-600">Updated {ago(overview.fetched_at, new Date())}</p>}
      </div>
      {editRequest && (
        <EditRequestDialog
          api={api}
          prId={row.id}
          onDismiss={() => setEditRequest(false)}
          onEdited={() => setSlackEdits((count) => count + 1)}
          onNotice={onNotice}
        />
      )}
      {confirmClose && (
        <CloseDialog
          api={api}
          ids={[row.id]}
          known={[{ id: row.id, repo: row.repo, number: row.number, title: row.title }]}
          onDismiss={() => setConfirmClose(false)}
          onClosed={(ids) => onClosed?.(ids)}
          onNotice={onNotice}
        />
      )}
    </aside>
  );
}

const PILL: Record<string, { label: string; tone: string }> = {
  open: {
    label: "Open",
    tone: "bg-teal-500/15 text-teal-200 ring-teal-400/30",
  },
  draft: {
    label: "Draft",
    tone: "bg-slate-700/60 text-slate-300 ring-slate-500/40",
  },
  merged: {
    label: "Merged",
    tone: "bg-violet-500/20 text-violet-200 ring-violet-400/30",
  },
  closed: {
    label: "Closed",
    tone: "bg-rose-500/15 text-rose-200 ring-rose-400/30",
  },
};

/** The PR state, in normal flow next to the repo path. Never a control. */
function StateBadge({ state }: { state: string }) {
  const pill = PILL[state] ?? PILL.open;
  return (
    <span data-testid="state-badge" className={`shrink-0 rounded-full px-2 py-0.5 text-[11px] font-medium ring-1 ${pill.tone}`}>
      {pill.label}
    </span>
  );
}

/** One thing in the way of merging, with an optional fix beside it (Mark ready, Update branch, …). */
export interface BlockerItem {
  text: string;
  action?: ReactNode;
}

/** Full-width blocker rows: text on the left, its action right-aligned on the same row. */
export function BlockerList({ items, bullets }: { items: BlockerItem[]; bullets: boolean }) {
  return (
    <ul aria-label="What's in the way" className="flex flex-col gap-1 text-xs text-slate-400">
      {items.map((item) => (
        <li key={item.text} className="flex min-w-0 items-center gap-2">
          {bullets && <span aria-hidden className="h-1 w-1 shrink-0 rounded-full bg-slate-500" />}
          <span className="min-w-0 flex-1 break-words">{item.text}</span>
          {item.action && <span className="shrink-0">{item.action}</span>}
        </li>
      ))}
    </ul>
  );
}

/**
 * Draft ↔ ready, in the merge card: "Mark ready for review" on the draft blocker
 * line, or a quiet "Convert to draft" beside the merge controls.
 */
function DraftAction({ draft, busy, onToggle }: { draft: DraftView; busy: boolean; onToggle: () => void }) {
  const ready = draft.draft;
  const look = ready
    ? "rounded-md bg-violet-500/20 px-2 py-0.5 text-xs font-medium text-violet-100 ring-1 ring-violet-400/40 enabled:hover:bg-violet-500/30"
    : "rounded-md px-2 py-0.5 text-xs text-slate-400 enabled:hover:bg-slate-800 enabled:hover:text-slate-200";
  const button = (
    <button
      type="button"
      data-testid="draft-action"
      disabled={!draft.available || busy}
      onClick={onToggle}
      className={`${look} shrink-0 disabled:cursor-default disabled:opacity-50`}
    >
      {busy ? "Saving…" : draft.action}
    </button>
  );
  if (!draft.available) {
    return (
      <Tooltip label={`Can't ${draft.action.toLowerCase()}`} detail={draft.reason ?? undefined} align="end">
        <span
          tabIndex={0}
          data-testid="draft-action-disabled"
          className="inline-flex rounded-md outline-none focus-visible:ring-2 focus-visible:ring-violet-400"
        >
          {button}
        </span>
      </Tooltip>
    );
  }
  return (
    <Tooltip
      label={draft.action}
      detail={ready ? "Reviewers get notified and it can merge" : "Hides it from merging until you mark it ready again"}
      align="end"
    >
      {button}
    </Tooltip>
  );
}

function HeaderMenu({
  canClose,
  onClosePr,
  snoozed,
  muted,
  onSnooze,
  onMute,
  onEditRequest,
}: {
  canClose: boolean;
  onClosePr: () => void;
  snoozed: boolean;
  muted: boolean;
  onSnooze?: (choice: "day" | "week" | "activity" | "off") => void;
  onMute?: (muted: boolean) => void;
  /** Set when a Slack review request was posted for this pull request. */
  onEditRequest?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) {
      return;
    }
    ref.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
    const onDown = (event: MouseEvent) => {
      if (!ref.current?.contains(event.target as Node)) {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [open]);
  function onMenuKey(event: ReactKeyboardEvent<HTMLDivElement>) {
    if (event.key !== "Escape") {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    setOpen(false);
    ref.current?.querySelector<HTMLElement>("[aria-haspopup]")?.focus();
  }
  const pick = (label: string, action: () => void) => (
    <button
      key={label}
      type="button"
      role="menuitem"
      className="flex w-full px-3 py-1.5 text-left text-slate-200 hover:bg-slate-800 focus:bg-slate-800 focus:outline-none"
      onClick={() => {
        setOpen(false);
        action();
      }}
    >
      {label}
    </button>
  );
  const item = (
    <button
      type="button"
      role="menuitem"
      disabled={!canClose}
      className="flex w-full px-3 py-1.5 text-left text-rose-300 hover:bg-slate-800 focus:bg-slate-800 focus:outline-none disabled:text-slate-500"
      onClick={() => {
        setOpen(false);
        onClosePr();
      }}
    >
      Close PR
    </button>
  );
  const attention = onSnooze || onMute || onEditRequest;
  return (
    <div ref={ref} className="relative" onKeyDown={onMenuKey}>
      <Tooltip label="More actions" detail={onSnooze || onMute ? "Snooze, mute, or close this pull request" : "Close this pull request"} align="end">
        <button
          type="button"
          aria-label="More actions"
          aria-haspopup="menu"
          aria-expanded={open}
          className="rounded-md p-1.5 text-slate-400 hover:bg-slate-800 hover:text-slate-100"
          onClick={() => setOpen((value) => !value)}
        >
          <MoreIcon size={16} />
        </button>
      </Tooltip>
      {open && (
        <div
          role="menu"
          aria-label="More actions"
          className="absolute right-0 top-full z-30 mt-1 min-w-44 whitespace-nowrap rounded-md border border-slate-700 bg-slate-900 py-1 text-sm shadow-xl"
        >
          {onSnooze && pick("Snooze for 1 day", () => onSnooze("day"))}
          {onSnooze && pick("Snooze for 1 week", () => onSnooze("week"))}
          {onSnooze && pick("Snooze until update", () => onSnooze("activity"))}
          {onSnooze && snoozed && pick("Unsnooze", () => onSnooze("off"))}
          {onMute && pick(muted ? "Unmute" : "Mute", () => onMute(!muted))}
          {onEditRequest && (onSnooze || onMute) && <div role="separator" className="my-1 h-px bg-slate-800" />}
          {onEditRequest && pick("Edit Slack request…", onEditRequest)}
          {attention && <div role="separator" className="my-1 h-px bg-slate-800" />}
          {canClose ? (
            item
          ) : (
            <Tooltip label="You don't have permission to close this pull request." align="end">
              <span className="block">{item}</span>
            </Tooltip>
          )}
        </div>
      )}
    </div>
  );
}

function IconButton({
  label,
  detail,
  shortcut,
  onClick,
  children,
}: {
  label: string;
  detail?: string;
  shortcut?: string;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <Tooltip label={label} detail={detail} shortcut={shortcut} align="end">
      <button type="button" aria-label={label} onClick={onClick} className="rounded-md p-1.5 text-slate-400 hover:bg-slate-800 hover:text-slate-100">
        {children}
      </button>
    </Tooltip>
  );
}

function Skeleton() {
  return (
    <div aria-label="Loading pull request" role="status" className="space-y-4">
      <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
        {[0, 1, 2, 3].map((item) => (
          <div key={item} className="h-[5.5rem] animate-pulse rounded-lg bg-slate-800/70" />
        ))}
      </div>
      <div className="h-14 animate-pulse rounded-lg bg-slate-800/70" />
      <div className="h-4 w-1/3 animate-pulse rounded bg-slate-800/70" />
      <div className="flex gap-2">
        {[0, 1, 2].map((item) => (
          <div key={item} className="h-7 w-28 animate-pulse rounded-full bg-slate-800/70" />
        ))}
      </div>
    </div>
  );
}

function Pending({ error }: { error: string | null }) {
  return error ? <p className="text-xs text-rose-300">{error}</p> : <p className="text-xs text-slate-500">Reading code owners…</p>;
}

function FilesBody({ detail, error }: { detail: PrDetail | null; error: string | null }) {
  if (!detail) {
    return <Pending error={error} />;
  }
  if (detail.files.length === 0) {
    return <p className="text-xs text-slate-500">No changed files.</p>;
  }
  return (
    <>
      <ul className="max-h-72 overflow-auto rounded-lg border border-slate-800" aria-label="Changed files">
        {detail.files.map((file) => (
          <li key={file.path} className="flex items-center justify-between gap-3 border-t border-slate-800 px-3 py-1.5 first:border-t-0">
            <span className="truncate font-mono text-xs text-slate-300">{file.path}</span>
            <span className="flex shrink-0 gap-1">
              {file.teams.length === 0 ? (
                <span className="text-xs text-slate-600">no owner</span>
              ) : (
                file.teams.map((team) => (
                  <span key={team} className="rounded bg-indigo-500/15 px-1.5 text-[11px] text-indigo-200">
                    {team}
                  </span>
                ))
              )}
            </span>
          </li>
        ))}
      </ul>
      {detail.files_truncated && <p className="mt-1 text-xs text-slate-500">GitHub listed only the first files.</p>}
    </>
  );
}

const TONE_ICON: Record<Explanation["tone"], { icon: ReactNode; tone: string }> = {
  good: { icon: <CheckIcon size={14} />, tone: "text-teal-300" },
  warn: { icon: <AlertIcon size={14} />, tone: "text-amber-300" },
  bad: { icon: <DeclinedIcon size={14} />, tone: "text-rose-300" },
  info: {
    icon: <span className="block h-1.5 w-1.5 rounded-full bg-slate-500" />,
    tone: "text-slate-500",
  },
};

function DetailsBody({ detail, error }: { detail: PrDetail | null; error: string | null }) {
  if (!detail) {
    return <Pending error={error} />;
  }
  const lines: Explanation[] = [...detail.explanations, { tone: "info", text: detail.protection.replace(/\.?$/, ".") }];
  return (
    <ul className="space-y-1.5" aria-label="Details">
      {lines.map((line) => (
        <li key={line.text} className="flex items-start gap-2 text-xs text-slate-300">
          <span className={`mt-0.5 flex h-3.5 w-3.5 shrink-0 items-center justify-center ${TONE_ICON[line.tone].tone}`}>{TONE_ICON[line.tone].icon}</span>
          <span>{line.text}</span>
        </li>
      ))}
    </ul>
  );
}

/** Dismissed reviews on the user's own pull request, each with its "Ask <name> to re-review" button (§7.15). */
function DismissedReviews({ row }: { row: ListRow }) {
  const ask = useAskRereview();
  const askGroup = useAskRereviewGroup();
  const reviews = row.dismissed_reviews ?? [];
  if (reviews.length === 0) {
    return null;
  }
  return (
    <div className="mt-2 flex flex-wrap items-center gap-1.5" data-testid="dismissed-reviews">
      {reviews.length > 1 ? (
        <span className="inline-flex items-center gap-1.5">
          <DismissedReviewsGroupChip row={row} reviews={reviews} />
          {askGroup && (
            <button type="button" className="whitespace-nowrap rounded border border-slate-700 px-2 py-0.5 text-xs text-slate-200 hover:bg-slate-800" onClick={() => askGroup(row, reviews)}>
              {groupAskLabel(reviews)}
            </button>
          )}
        </span>
      ) : reviews.map((review) => (
        <span key={review.login} className="inline-flex items-center gap-1.5">
          <DismissedReviewChip row={row} review={review} />
          {ask && (
            <button type="button" className="rounded border border-slate-700 px-2 py-0.5 text-xs text-slate-200 hover:bg-slate-800" onClick={() => ask(row, review)}>
              {askLabel(review)}
            </button>
          )}
        </span>
      ))}
    </div>
  );
}
