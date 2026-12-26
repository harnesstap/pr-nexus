import { createPortal } from "react-dom";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Api, Bootstrap, DismissedReview, ListRow, PrDetail, PrOverview, ProjectDto, RemoteReviewFilter, ReplacedLinkDto } from "../api";
import { GithubResultCache } from "./githubResultCache";
import { CloseDialog, type CloseTarget } from "../detail/CloseDialog";
import { ApproveDialog, type ApproveTargetRow } from "./ApproveDialog";
import { MergeQueueDialog } from "../detail/MergeQueueDialog";
import { errorMessage } from "../api";
import { every } from "../every";
import { CloseIcon, FolderIcon, PlusIcon, RefreshIcon } from "../icons";
import { SidebarSearch } from "./SidebarSearch";
import { nameMatches, sidebarMatches } from "./sidebarSearchFilter";
import { parseOpenRequest } from "./openRequest";
import { Tooltip } from "../Tooltip";
import { OrgOption } from "../orgs";
import {
  TOAST_MS,
  bulkToast,
  defaultView,
  parseViewState,
  listHidesClosed,
  moreReviews,
  remoteFilterKey,
  remoteReviewFilter,
  renameError,
  reviewsFor,
  reviewsLabel,
  sentToast,
  syncLabel,
  type SavedView,
  type SnoozeChoice,
  type Toast,
} from "./model";
import { copyText } from "./markdown";
import { PrList, type ListActions } from "./PrList";
import { exactPrLink, githubQueryOf, searchFieldValue, type PrLink } from "./searchText";
import { DeleteProjectDialog, ProjectMenu, ProjectRow } from "./SidebarProjects";
import { SectionHeader } from "./SectionHeader";
import { SidebarViews } from "./SidebarViews";
import { OPEN_SIDEBAR, normalizeCollapse } from "./sidebarCollapse";
import { defaultCatalog, effectiveQuery, newViewDraft, normalizeCatalog, parentKey, type SidebarView } from "./viewCatalog";
import { analyzeViewRule, isBumpQueueQuery } from "./viewRule";
import { loadProjectCounts } from "./projectCount";
import { knownTotal, loadViewCounts, localRuleCounts, type RemoteFetch } from "./viewCount";
import { DEFAULT_REVIEW_SLA, DEFAULT_REVIEW_WARN_HOURS, type ReviewSla } from "./sla";
import { loadStandupRows, standupRecap } from "./standup";
import { archivedProjects, sidebarProjects } from "./projects";
import { GlobalCommands } from "./GlobalCommands";
import type { PageRequest } from "./paging";

/** Sync status poll while syncing. The backend updates the count at most this often too. */
const SYNC_POLL_MS = 500;
/** Idle poll that notices scheduled background syncs (§6). */
const IDLE_POLL_MS = 15_000;

function sameIds(a: readonly number[], b: readonly number[]): boolean {
  return a.length === b.length && a.every((id, index) => id === b[index]);
}
/** Quiet time after a To review filter change before GitHub is searched with it (§6). */
export const REMOTE_FILTER_DEBOUNCE_MS = 400;
/** Quiet time after a GitHub query edit before it is sent. */
export const GITHUB_QUERY_DEBOUNCE_MS = 400;
const GITHUB_QUERY_PAGE = 100;
const GITHUB_QUERY_CAP = 1000;
const NO_REMOTE_FILTER: RemoteReviewFilter = { orgs: [], repos: [], draft: null, review: null, ci: null, teams: [], assignees: [], unassigned: false };
import { DetailPanel } from "../detail/DetailPanel";
import { ProjectDialog } from "./ProjectDialog";
import { AccountsSettings } from "../settings/AccountsSettings";
import { BulkDialog } from "../slack/BulkDialog";
import { ReviewDialog } from "../slack/ReviewDialog";
import { RereviewDialog, rereviewToast } from "../slack/RereviewDialog";
import { RereviewContext, RereviewGroupContext } from "../slack/rereview";
import { BulkRereviewDialog } from "../slack/BulkRereviewDialog";
import { cancelReviewPrefetch, scheduleReviewPrefetch } from "../slack/reviewPrefetch";
import type { McpClient } from "../settings/mcpClients";
import { SettingsScreen } from "../settings/SettingsScreen";
import { readSettingsSection, type SettingsSection } from "../settings/tabs";
import { KeyringBanner } from "../KeyringBanner";
import { SetupBanners } from "./SetupBanners";
import { setupProblems, type SetupProblem } from "./setupNotices";
import { SlackSignInBanner, SyncErrorBanner, SyncPopover } from "./SyncBanners";
import { MappingHint } from "./Banners";
import { FOOTER_ICON_BUTTON, FOOTER_ROW } from "./sidebarFooter";
import { UpdateBanner } from "./UpdateBanner";
import { AccountMenu } from "./AccountMenu";
import { showMappingHint } from "./hints";
import { plainText } from "../textInput";
import { BumpQueue } from "./BumpQueue";
import { WhatsNew } from "../changelog/WhatsNew";

interface Props {
  api: Api;
  boot: Bootstrap;
  onBoot: (boot: Bootstrap) => void;
  /** Settings → Setup. */
  onRerunSetup?: () => void;
  /** Account menu → another profile. */
  onSwitchProfile?: (id: string) => void;
  /** Account menu → Add a profile. */
  onAddProfile?: () => void;
  /** First view, for the preview harness. */
  startView?: string;
  /** Opens the My PRs toolbar menu on first paint (preview). */
  openStandupMenu?: boolean;
}

export function ListScreen({ api, boot, onBoot, onRerunSetup, onSwitchProfile, onAddProfile, startView = "mine", openStandupMenu = false }: Props) {
  /** Bumped whenever stored rows may have changed; the list re-reads in place. */
  const [version, setVersion] = useState(0);
  const [projects, setProjects] = useState<ProjectDto[]>([]);
  const [viewKey, setViewKey] = useState(startView);
  const [catalog, setCatalog] = useState<SidebarView[]>(defaultCatalog);
  const skipCatalogSave = useRef(Boolean(api.listSidebarViews));
  const [collapse, setCollapse] = useState(OPEN_SIDEBAR);
  /** The sidebar header search: open shows the input instead of the icon. */
  const [sidebarSearchOpen, setSidebarSearchOpen] = useState(false);
  const [sidebarFind, setSidebarFind] = useState("");
  const skipCollapseSave = useRef(true);
  const [dueCount, setDueCount] = useState(0);
  const [dueIds, setDueIds] = useState<number[]>([]);
  const [counts, setCounts] = useState<Record<string, number | null>>({});
  const [projectCounts, setProjectCounts] = useState<Record<number, number | null>>({});
  const [projectMenu, setProjectMenu] = useState<{ id: number; x: number; y: number; anchor: HTMLElement | null } | null>(null);
  const [deleteProjectId, setDeleteProjectId] = useState<number | null>(null);
  const [showArchivedProjects, setShowArchivedProjects] = useState(false);
  const [remotes, setRemotes] = useState<Record<string, RemoteFetch>>({});
  const [dueTick, setDueTick] = useState(0);
  const [views, setViews] = useState<Record<string, SavedView>>({});
  const [loaded, setLoaded] = useState<string | null>(null);
  const [sync, setSync] = useState(boot.sync);
  // The last sync revision the list was read at: re-read only when it moves,
  // so a sync that changed nothing costs no list query (§6).
  const revision = useRef(boot.sync.revision);
  // Each view's GitHub search result, so switching back shows it at once (§6).
  // The window is keyed by profile (App remounts it per profile), and the keys
  // carry the profile and account too.
  const [githubCache] = useState(() => new GithubResultCache());
  const activeProfile = boot.profiles?.find((profile) => profile.active)?.id ?? "default";
  const noteRevision = useCallback(
    (next: number) => {
      if (next !== revision.current) {
        revision.current = next;
        // New sync data: lists stay on screen, and are asked for again on the next visit.
        githubCache.markAllStale();
        setVersion((value) => value + 1);
      }
    },
    [githubCache],
  );
  const [detail, setDetail] = useState(false);
  const [now, setNow] = useState(() => new Date());
  const [sla, setSla] = useState<ReviewSla>(DEFAULT_REVIEW_SLA);
  const [warnHours, setWarnHours] = useState(DEFAULT_REVIEW_WARN_HOURS);
  const [wipLimit, setWipLimit] = useState<number | null>(null);
  const [orgs, setOrgs] = useState(boot.tracked_orgs);
  const [personal, setPersonal] = useState(boot.include_personal);
  const [error, setError] = useState<string | null>(null);
  /** First load of the list: null while loading, then "ready" or the error. */
  const [listState, setListState] = useState<{ phase: "loading" } | { phase: "ready" } | { phase: "error"; message: string }>({ phase: "loading" });
  const [attempt, setAttempt] = useState(0);
  const [settingsTab, setSettingsTab] = useState<SettingsSection>(readSettingsSection);
  const [setupProblemsList, setSetupProblemsList] = useState<SetupProblem[]>([]);
  const [setupRevision, setSetupRevision] = useState(0);
  const [mcpFocus, setMcpFocus] = useState<McpClient | null>(null);
  const [mappingHint, setMappingHint] = useState(() => showMappingHint(boot.mapping_count, boot.slack_workspaces.length));
  const [draft, setDraft] = useState<{ name: string; error: string | null; withSelection: boolean } | null>(null);
  /** The list's current selection, offered to the sidebar's new-project field. */
  const [selection, setSelection] = useState<number[]>([]);
  /** A sidebar project to scroll to and highlight after PRs were added to it. */
  const [flash, setFlash] = useState<number | null>(null);
  const [editingProject, setEditingProject] = useState<number | null>(null);
  const [detailRow, setDetailRow] = useState<ListRow | null>(null);
  const [linkNote, setLinkNote] = useState<string | null>(null);
  const [linkOverview, setLinkOverview] = useState<PrOverview | null>(null);
  const detailRef = useRef<ListRow | null>(null);
  detailRef.current = detailRow;
  /** The panel from before a pull request link took over. `undefined` means the field is not a link. */
  const linkSnap = useRef<ListRow | null | undefined>(undefined);
  const linkAsked = useRef("");
  const linkGen = useRef(0);
  const openDetailRef = useRef<(row: ListRow) => void>(() => undefined);
  const [reviewRow, setReviewRow] = useState<ListRow | null>(null);
  const [rereview, setRereview] = useState<{ row: ListRow; review: DismissedReview } | null>(null);
  const askRereview = useCallback((row: ListRow, review: DismissedReview) => setRereview({ row, review }), []);
  /** The grouped dialog, for two or more dismissed reviewers (§7.15). */
  const [bulkRereview, setBulkRereview] = useState<{ row: ListRow; reviews: DismissedReview[] } | null>(null);
  const askRereviewGroup = useCallback((row: ListRow, reviews: DismissedReview[]) => setBulkRereview({ row, reviews }), []);
  const [panelDetail, setPanelDetail] = useState<PrDetail | null>(null);
  useEffect(() => {
    let cancel = false;
    const load = () => {
      const clients = api.mcpClientStates();
      const spaces = api.slackWorkspaces();
      void Promise.allSettled([clients, spaces]).then(([clientResult, spaceResult]) => {
        if (cancel) {
          return;
        }
        setSetupProblemsList(
          setupProblems({
            clients: clientResult.status === "fulfilled" ? clientResult.value : [],
            workspaces: spaceResult.status === "fulfilled" ? spaceResult.value : boot.slack_workspaces,
          }),
        );
      });
    };
    load();
    window.addEventListener("focus", load);
    return () => {
      cancel = true;
      window.removeEventListener("focus", load);
    };
  }, [api, boot.slack_workspaces, setupRevision]);
  const panelDetailRef = useRef<PrDetail | null>(null);
  useEffect(() => {
    panelDetailRef.current = null;
    if (!detailRow) {
      cancelReviewPrefetch();
      return;
    }
    const id = detailRow.id;
    scheduleReviewPrefetch(api, id, () => {
      const known = panelDetailRef.current;
      return known && known.id === id ? known : null;
    });
    return () => cancelReviewPrefetch();
  }, [api, detailRow]);
  const closeDetail = () => {
    setDetailRow(null);
    // The detail may have resolved code-owner status the list row now uses.
    void reload();
  };
  const [bulkIds, setBulkIds] = useState<number[] | null>(null);
  const listActions = useRef<ListActions | null>(null);
  const [notice, setNotice] = useState<Toast | null>(null);

  useEffect(() => {
    if (viewKey === "settings") {
      return;
    }
    let live = true;
    void api.loadPreferences().then((prefs) => {
      if (!live) {
        return;
      }
      setSla({ hours: prefs.review_sla_hours, workingDays: prefs.review_sla_working_days });
      setWarnHours(prefs.review_request_warn_hours);
      setWipLimit(prefs.my_prs_wip_limit);
    }).catch(() => undefined);
    return () => {
      live = false;
    };
  }, [api, viewKey]);

  const copyStandup = useCallback(async () => {
    try {
      const rows = await loadStandupRows((request) => api.listPage(request), now);
      await copyText(standupRecap(rows, now));
      setNotice({ text: "Copied stand-up recap" });
    } catch (error) {
      setNotice({ text: errorMessage(error) });
    }
  }, [api, now, setNotice]);
  /** The list column; with a selection, toasts sit just above its bar, clear of the detail panel. */
  const [listColumn, setListColumn] = useState<HTMLDivElement | null>(null);
  /** The bulk run's summary, shown as a toast once its dialog closes. */
  const [bulkSummary, setBulkSummary] = useState<string | null>(null);
  const fallbackView = useRef(defaultView());
  const view = views[viewKey] ?? fallbackView.current;
  const viewRef = useRef(view);
  viewRef.current = view;
  const endLink = useCallback(() => {
    linkGen.current += 1;
    linkAsked.current = "";
    setLinkNote(null);
    setLinkOverview(null);
    if (linkSnap.current !== undefined) {
      const previous = linkSnap.current;
      linkSnap.current = undefined;
      setDetailRow(previous);
    }
  }, []);
  const onExactLink = useCallback(
    (report: { link: PrLink; row: ListRow | null } | null) => {
      if (!report) {
        endLink();
        return;
      }
      const live = exactPrLink(searchFieldValue(viewRef.current.filters));
      if (!live || !sameLink(live, report.link)) {
        return;
      }
      const key = linkKey(live);
      if (report.row) {
        if (linkAsked.current === `row:${report.row.id}`) {
          return;
        }
        linkGen.current += 1;
        linkAsked.current = `row:${report.row.id}`;
        setLinkNote(null);
        setLinkOverview(null);
        if (linkSnap.current === undefined) {
          linkSnap.current = detailRef.current;
        }
        openDetailRef.current(report.row);
        return;
      }
      if (linkAsked.current === `miss:${key}`) {
        return;
      }
      linkAsked.current = `miss:${key}`;
      if (linkSnap.current === undefined) {
        linkSnap.current = detailRef.current;
      }
      setDetailRow(null);
      setLinkOverview(null);
      const label = `${report.link.owner}/${report.link.name}#${report.link.number}`;
      setLinkNote(`Opening ${label}…`);
      const lookup = api.lookupPullRequest;
      if (!lookup) {
        setLinkNote(`No pull request ${label}, or no access.`);
        return;
      }
      const gen = linkGen.current + 1;
      linkGen.current = gen;
      void lookup(report.link.owner, report.link.name, report.link.number)
        .then((hit) => {
          if (gen !== linkGen.current) {
            return;
          }
          switch (hit.status) {
            case "stored":
              setLinkNote(null);
              setLinkOverview(null);
              if (linkSnap.current === undefined) {
                linkSnap.current = detailRef.current;
              }
              openDetailRef.current(hit.row);
              return;
            case "opened":
              setLinkOverview(hit.overview);
              setLinkNote("Opened from GitHub. Not in your lists.");
              setDetailRow(hit.row);
              return;
            case "missing":
              setLinkOverview(null);
              setDetailRow(null);
              setLinkNote(hit.message);
              return;
            default: {
              const unexpected: never = hit;
              return unexpected;
            }
          }
        })
        .catch((err: unknown) => {
          if (gen !== linkGen.current) {
            return;
          }
          setDetailRow(null);
          setLinkNote(`Couldn't open that pull request. ${errorMessage(err)}`);
        });
    },
    [api, endLink],
  );
  const sidebarView = catalog.find((item) => item.key === viewKey) ?? null;
  const sidebarQuery = sidebarView ? effectiveQuery(sidebarView, catalog) : "";
  const shownIds = useRef<number[]>([]);
  const publishHint = useCallback(
    (ids: number[]) => {
      void api.setSyncHint?.({ view_key: viewKey, query: sidebarQuery, pr_ids: ids });
    },
    [api, viewKey, sidebarQuery],
  );
  useEffect(() => {
    shownIds.current = [];
    publishHint([]);
  }, [publishHint]);
  const onShownIds = useCallback(
    (ids: number[]) => {
      shownIds.current = ids;
      publishHint(ids);
    },
    [publishHint],
  );
  const ruleInfo = analyzeViewRule(sidebarQuery);
  const toolbarGithub = githubQueryOf(view.filters);
  // A toolbar qualifier replaces membership, as it did before view rules.
  // A view rule reaches GitHub only for qualifiers the synced rows cannot decide.
  const ruleGithub = toolbarGithub === "" && !ruleInfo.fullyLocal && !ruleInfo.invalid ? ruleInfo.github : "";
  const githubText = toolbarGithub !== "" ? toolbarGithub : ruleGithub;
  const viewTitles = Object.fromEntries(catalog.map((item) => [item.key, item.name]));
  const githubKey = `${viewKey}\0${githubText}\0${view.filters.repos.join("\n")}`;
  const cacheKey = GithubResultCache.key(activeProfile, boot.github_login ?? "", viewKey, githubText, view.filters.repos);
  const [githubLimit, setGithubLimit] = useState(GITHUB_QUERY_PAGE);
  const [githubLimitKey, setGithubLimitKey] = useState(githubKey);
  if (githubLimitKey !== githubKey) {
    setGithubLimitKey(githubKey);
    // A view that was loaded further than one page comes back as far as it was.
    setGithubLimit(Math.max(GITHUB_QUERY_PAGE, githubCache.get(cacheKey)?.limit ?? 0));
  }
  // The visit whose search last finished, and how often "Refresh this view" was used.
  const [githubDone, setGithubDone] = useState<object | null>(null);
  const [viewRefreshes, setViewRefreshes] = useState(0);
  const githubToken = `${cacheKey}\0${githubLimit}\0${viewRefreshes}`;
  const githubActive = githubText !== "" && Boolean(api.searchGithubQuery);
  // Decided once per visit (a new object each time the token changes, so a
  // finished search never counts for a later visit to the same view): a
  // search that is current is not asked again.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const githubVisit = useMemo(() => ({ current: githubCache.isFresh(cacheKey, githubLimit, Date.now()) }), [githubCache, githubToken]);
  const githubCurrent = githubVisit.current;
  const githubEntry = githubActive ? (githubCache.get(cacheKey) ?? null) : null;
  const githubSettled = githubCurrent || githubDone === githubVisit;
  const githubSearching = githubActive && !githubSettled;
  const githubError = githubSettled ? (githubEntry?.error ?? "") : "";
  const githubIds = githubActive ? (githubEntry?.ids ?? []) : null;
  const githubOpenOnly = githubEntry?.openOnly ?? null;
  const githubTotal = githubEntry?.total ?? 0;
  const needsOrgs = orgs.length === 0 && !personal;

  useEffect(() => {
    // A hidden window skips the tick and catches up when shown again.
    const tick = () => {
      if (!document.hidden) {
        setNow(new Date());
      }
    };
    const stop = every(30_000, tick);
    document.addEventListener("visibilitychange", tick);
    return () => {
      stop();
      document.removeEventListener("visibilitychange", tick);
    };
  }, []);

  useEffect(() => {
    if (flash === null) {
      return;
    }
    document.querySelector(`[data-project-id="${flash}"]`)?.scrollIntoView?.({ block: "nearest" });
    const timer = window.setTimeout(() => setFlash(null), 1_500);
    return () => window.clearTimeout(timer);
  }, [flash, projects]);

  useEffect(() => {
    if (!notice) {
      return;
    }
    const timer = window.setTimeout(() => setNotice(null), TOAST_MS);
    return () => window.clearTimeout(timer);
  }, [notice]);

  // Review requests sync lazily (§6): the first visit to To review starts
  // them in the background; the list stays usable and fills in as they land.
  const reviewsAsked = useRef(false);
  /** Search text to keep when "Show in …" switches views, applied once that view loads. */
  const carriedSearch = useRef<{ viewKey: string; search: string; github: string } | null>(null);
  useEffect(() => {
    if (viewKey !== "to_review" || reviewsAsked.current || !api.activateReviews) {
      return;
    }
    reviewsAsked.current = true;
    void api.activateReviews().then(setSync, (err: unknown) => setError(errorMessage(err)));
  }, [api, viewKey]);
  const reviewsLoading = sync.reviews?.state === "loading";
  const loadMoreReviews = useCallback(() => {
    if (!api.loadMoreReviews) {
      return;
    }
    setSync((current) => (current.reviews ? { ...current, reviews: { ...current.reviews, state: "loading", message: "Loading reviews…" } } : current));
    void api.loadMoreReviews().then(setSync, (err: unknown) => setError(errorMessage(err)));
  }, [api]);
  const searchReviews = useCallback(
    (terms: string) => {
      if (!api.searchReviews || viewKey !== "to_review") {
        return;
      }
      void api.searchReviews(terms).then(
        (status) => {
          setSync(status);
          noteRevision(status.revision);
        },
        (err: unknown) => setError(errorMessage(err)),
      );
    },
    [api, viewKey, noteRevision],
  );

  // GitHub-side filters (§6): what the To review filters can say as search
  // qualifiers goes to GitHub, debounced, with a window of its own; the rest
  // keeps filtering locally. Answers for an older filter are dropped, and
  // the backend caches each query and backs off on rate limits.
  const remoteFilter = useMemo(() => (viewKey === "to_review" ? remoteReviewFilter(view.filters) : null), [viewKey, view.filters]);
  const remoteKey = remoteFilter ? remoteFilterKey(remoteFilter) : null;
  const latestRemote = useRef<RemoteReviewFilter | null>(null);
  useEffect(() => {
    latestRemote.current = remoteFilter;
  }, [remoteFilter]);
  const remoteSent = useRef<string | null>(null);
  const remoteToken = useRef(0);
  const filterReviews = useCallback(
    (more: boolean) => {
      if (!api.filterReviews) {
        return;
      }
      const filter = latestRemote.current ?? NO_REMOTE_FILTER;
      const token = ++remoteToken.current;
      remoteSent.current = latestRemote.current ? remoteFilterKey(filter) : null;
      void api.filterReviews(filter, more).then(
        (status) => {
          if (token !== remoteToken.current) {
            return;
          }
          setSync(status);
          noteRevision(status.revision);
        },
        (err: unknown) => token === remoteToken.current && setError(errorMessage(err)),
      );
    },
    [api, noteRevision],
  );
  useEffect(() => {
    if (githubText !== "" || viewKey !== "to_review" || (remoteKey === null && remoteSent.current === null)) {
      return;
    }
    const timer = window.setTimeout(() => filterReviews(false), REMOTE_FILTER_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [viewKey, remoteKey, filterReviews, githubText]);
  const searchMeta = useRef({ viewKey: "", query: "", forView: false });
  searchMeta.current = {
    viewKey,
    query: sidebarQuery.trim(),
    forView: toolbarGithub === "" && githubText !== "" && !ruleInfo.fullyLocal && !ruleInfo.invalid,
  };
  useEffect(() => {
    const search = api.searchGithubQuery;
    if (githubText === "" || !search || githubCurrent) {
      return;
    }
    const searched = searchMeta.current;
    let cancel = false;
    // A view that was searched before shows its list and asks again at once;
    // only new text waits for the typing to stop.
    const wait = githubCache.get(cacheKey) ? 0 : GITHUB_QUERY_DEBOUNCE_MS;
    const timer = window.setTimeout(() => {
      const offsetMinutes = -new Date().getTimezoneOffset();
      void search(githubText, [...view.filters.repos], offsetMinutes, githubLimit).then(
        (result) => {
          if (cancel) {
            return;
          }
          githubCache.store(cacheKey, result, githubLimit, Date.now());
          setGithubDone(githubVisit);
          if (searched.forView) {
            setRemotes((current) => ({
              ...current,
              [searched.viewKey]: {
                query: searched.query,
                ids: result.ok ? result.ids : [],
                total: result.ok ? result.total : 0,
                ok: result.ok,
                openOnly: result.ok ? result.openOnly : true,
              },
            }));
          }
          if (result.ok) {
            setVersion((value) => value + 1);
          }
        },
        (err: unknown) => {
          if (cancel) {
            return;
          }
          githubCache.store(cacheKey, { ok: false, message: errorMessage(err), ids: [], total: 0, openOnly: true }, githubLimit, Date.now());
          setGithubDone(githubVisit);
          if (searched.forView) {
            setRemotes((current) => ({
              ...current,
              [searched.viewKey]: { query: searched.query, ids: [], total: 0, ok: false, openOnly: true },
            }));
          }
        },
      );
    }, wait);
    return () => {
      cancel = true;
      window.clearTimeout(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, githubCache, githubToken, githubVisit, githubCurrent, githubText, view.filters.repos]);
  // "Refresh this view" runs only this view's own GitHub search again (§6), not the sync.
  const reviewFilterLoading = viewKey === "to_review" && sync.reviews?.filtered?.state === "loading";
  const viewRefreshable = githubText !== "" ? githubActive : viewKey === "to_review" && remoteKey !== null && Boolean(api.filterReviews);
  const viewRefreshing = githubText !== "" ? githubSearching : reviewFilterLoading;
  const refreshView = useCallback(() => {
    if (githubText !== "") {
      githubCache.markStale(cacheKey);
      setViewRefreshes((value) => value + 1);
      return;
    }
    filterReviews(false);
  }, [githubText, githubCache, cacheKey, filterReviews]);
  const reviews = reviewsFor(sync.reviews, remoteKey);
  const loadMore = reviews?.filtered ? () => filterReviews(true) : loadMoreReviews;

  // Sync runs in the background (§8.2): poll its status, and re-read the list
  // while it writes so new rows show up without blocking the first screen.
  const syncing = sync.phase === "syncing";
  const polling = syncing || reviewsLoading;
  useEffect(() => {
    if (!polling) {
      return;
    }
    let cancel = false;
    const stop = every(SYNC_POLL_MS, () => {
      void api.syncStatus().then((status) => {
        if (cancel) {
          return;
        }
        // An unchanged status would still re-render the whole screen every poll.
        setSync((current) => (JSON.stringify(current) === JSON.stringify(status) ? current : status));
        noteRevision(status.revision);
        if (status.phase !== "syncing") {
          void api.listProjects().then((next) => !cancel && setProjects(next));
        }
      });
    });
    return () => {
      cancel = true;
      stop();
    };
  }, [api, polling, noteRevision]);

  // Between syncs, poll slowly so a scheduled background sync that changed
  // rows shows up, and so its "Syncing…" phase starts the fast poll above.
  useEffect(() => {
    if (polling) {
      return;
    }
    let cancel = false;
    const stop = every(IDLE_POLL_MS, () => {
      void api.syncStatus().then((status) => {
        if (cancel) {
          return;
        }
        const changed = status.revision !== revision.current;
        if (status.phase === "syncing" || status.reviews?.state === "loading" || changed) {
          setSync(status);
        }
        noteRevision(status.revision);
        if (changed) {
          // An agent may have renamed, archived or filled a project.
          void api.listProjects().then((next) => !cancel && setProjects(next));
        }
      });
    });
    return () => {
      cancel = true;
      stop();
    };
  }, [api, polling, noteRevision]);

  // An agent write (MCP Local writes) reloads rows and projects at once.
  useEffect(() => {
    let cancel = false;
    const stop = api.onDataChanged?.(() => {
      void api.syncStatus().then((status) => !cancel && noteRevision(status.revision));
      void api.listProjects().then((next) => !cancel && setProjects(next));
    });
    return () => {
      cancel = true;
      stop?.();
    };
  }, [api, noteRevision]);

  useEffect(() => {
    const stop = api.onOpenRequest?.((payload) => {
      const request = parseOpenRequest(payload);
      if (!request) {
        return;
      }
      setViewKey(request.view);
      if (request.prId == null) {
        return;
      }
      void api
        .rowsById([request.prId])
        .then((rows) => {
          const row = rows.find((item) => item.id === request.prId);
          if (row) {
            openDetailRef.current(row);
          }
        })
        .catch(() => undefined);
    });
    return () => stop?.();
  }, [api]);

  const [openCount, setOpenCount] = useState<number | null>(null);
  const loadPage = useCallback(
    async (request: PageRequest) => {
      const page = await api.listPage(request);
      setOpenCount(page.summary.open);
      return page;
    },
    [api],
  );

  useEffect(() => {
    let cancel = false;
    void api
      .listProjects()
      .then((nextProjects) => {
        if (!cancel) {
          setProjects(nextProjects);
          setListState({ phase: "ready" });
        }
      })
      .catch((err: unknown) => {
        if (!cancel) {
          setListState({ phase: "error", message: errorMessage(err) });
        }
      });
    return () => {
      cancel = true;
    };
  }, [api, attempt]);

  useEffect(() => {
    if (!api.dueBumps) {
      return;
    }
    let cancel = false;
    void api.dueBumps().then(
      (items) => {
        if (!cancel) {
          const list = Array.isArray(items) ? items : [];
          setDueCount(list.length);
          const next = list.map((item) => item.pr_id);
          // The view counts depend on these ids: an equal array would count every view twice.
          setDueIds((current) => (sameIds(current, next) ? current : next));
        }
      },
      () => {
        if (!cancel) {
          setDueCount(0);
          setDueIds((current) => (current.length === 0 ? current : []));
        }
      },
    );
    return () => {
      cancel = true;
    };
  }, [api, dueTick, version]);

  useEffect(() => {
    // Projects load first. Counting every view before that just delays the list.
    if (listState.phase !== "ready") {
      return;
    }
    let cancel = false;
    const counted = catalog.map((view) => ({ ...view, query: effectiveQuery(view, catalog) }));
    void loadViewCounts(counted, dueCount, dueIds, remotes, (request) => api.listPage(request), new Date()).then(
      (next) => {
        if (!cancel) {
          setCounts(next);
        }
      },
      () => {
        if (!cancel) {
          setCounts({});
        }
      },
    );
    return () => {
      cancel = true;
    };
  }, [api, catalog, dueCount, dueIds, listState.phase, remotes, version]);

  useEffect(() => {
    if (listState.phase !== "ready") {
      return;
    }
    const ids = projects.filter((project) => !project.archived).map((project) => project.id);
    let cancel = false;
    void loadProjectCounts(ids, (request) => api.listPage(request), new Date()).then((next) => {
      if (!cancel) {
        setProjectCounts(next);
      }
    });
    return () => {
      cancel = true;
    };
  }, [api, listState.phase, projects, version]);

  useEffect(() => {
    if (!api.listSidebarViews) {
      return;
    }
    let cancel = false;
    void api.listSidebarViews().then(
      (saved) => {
        if (!cancel && Array.isArray(saved)) {
          skipCatalogSave.current = true;
          setCatalog(normalizeCatalog(saved));
        }
      },
      () => undefined,
    );
    return () => {
      cancel = true;
    };
  }, [api]);

  // A custom view deleted while open would leave a key with no rule, which
  // lists every pull request. Fall back to the view it was nested under.
  const knownViews = useRef(new Map<string, string>());
  useEffect(() => {
    const fallback = catalog.some((view) => view.key === viewKey) ? undefined : knownViews.current.get(viewKey);
    knownViews.current = new Map(catalog.map((view) => [view.key, view.parent ?? "mine"]));
    if (fallback) {
      setViewKey(fallback);
    }
  }, [catalog, viewKey]);

  const catalogJson = JSON.stringify(catalog);
  useEffect(() => {
    if (!api.saveSidebarViews) {
      return;
    }
    if (skipCatalogSave.current) {
      skipCatalogSave.current = false;
      return;
    }
    const timer = window.setTimeout(() => {
      void api.saveSidebarViews?.(catalog).then(
        (saved) => {
          if (!Array.isArray(saved)) {
            return;
          }
          const next = normalizeCatalog(saved);
          if (JSON.stringify(next) !== catalogJson) {
            skipCatalogSave.current = true;
            setCatalog(next);
          }
        },
        (err: unknown) => setNotice({ text: `Couldn't save the sidebar views: ${errorMessage(err)}` }),
      );
    }, 200);
    return () => window.clearTimeout(timer);
  }, [api, catalog, catalogJson]);

  useEffect(() => {
    if (!api.sidebarCollapse) {
      return;
    }
    let cancel = false;
    void api.sidebarCollapse().then(
      (saved) => {
        if (!cancel) {
          skipCollapseSave.current = true;
          setCollapse(normalizeCollapse(saved));
        }
      },
      () => undefined,
    );
    return () => {
      cancel = true;
    };
  }, [api]);

  const collapseJson = JSON.stringify(collapse);
  useEffect(() => {
    if (!api.saveSidebarCollapse) {
      return;
    }
    if (skipCollapseSave.current) {
      skipCollapseSave.current = false;
      return;
    }
    const timer = window.setTimeout(() => {
      void api.saveSidebarCollapse?.(collapse);
    }, 200);
    return () => window.clearTimeout(timer);
  }, [api, collapse, collapseJson]);

  useEffect(() => {
    let cancel = false;
    void api.loadViewState(viewKey).then((json) => {
      if (cancel) {
        return;
      }
      let parsed = parseViewState(json);
      const carried = carriedSearch.current;
      if (carried && carried.viewKey === viewKey) {
        carriedSearch.current = null;
        parsed = { ...parsed, filters: { ...parsed.filters, search: carried.search, github: carried.github } };
      } else if (carried) {
        carriedSearch.current = null;
      }
      setViews((current) => ({ ...current, [viewKey]: parsed }));
      setLoaded(viewKey);
    });
    return () => {
      cancel = true;
    };
  }, [api, viewKey]);

  useEffect(() => {
    if (loaded !== viewKey) {
      return;
    }
    const timer = window.setTimeout(() => {
      void api.saveViewState(viewKey, JSON.stringify(view));
    }, 200);
    return () => window.clearTimeout(timer);
  }, [api, view, viewKey, loaded]);

  // Optimistic draft flips, kept until the reload after the save has landed.
  const [draftPatches, setDraftPatches] = useState<Record<number, { draft: boolean; until: number }>>({});
  const shownDraftPatches = useMemo(() => {
    const live: Record<number, boolean> = {};
    for (const [id, patch] of Object.entries(draftPatches)) if (version <= patch.until) live[Number(id)] = patch.draft;
    return live;
  }, [draftPatches, version]);

  function showViewKeepingSearch(next: string) {
    const search = searchFieldValue(view.filters);
    const github = githubQueryOf(view.filters);
    carriedSearch.current = { viewKey: next, search, github };
    setViews((current) => {
      const destination = current[next] ?? defaultView();
      return { ...current, [next]: { ...destination, filters: { ...destination.filters, search, github } } };
    });
    setViewKey(next);
  }

  function changeDraft(id: number, draft: boolean | null | "saved") {
    if (draft === "saved") {
      githubCache.markAllStale();
      setDraftPatches((current) => (current[id] ? { ...current, [id]: { ...current[id], until: version + 1 } } : current));
      void reload();
      return;
    }
    if (draft === null) {
      setDraftPatches((current) => {
        const rest = { ...current };
        delete rest[id];
        return rest;
      });
      setDetailRow((current) => (current && current.id === id ? { ...current, is_draft: !current.is_draft } : current));
      setReviewRow((current) => (current && current.id === id ? { ...current, is_draft: !current.is_draft } : current));
      return;
    }
    setDraftPatches((current) => ({ ...current, [id]: { draft, until: Number.MAX_SAFE_INTEGER } }));
    setDetailRow((current) => (current && current.id === id ? { ...current, is_draft: draft } : current));
    setReviewRow((current) => (current && current.id === id ? { ...current, is_draft: draft } : current));
  }

  // PRs merged or closed from the app leave the list at once. The backend has
  // already stored that, so the reload agrees and the mark can lapse. A later
  // sync that still says open does not put them back.
  const [mergedPatches, setMergedPatches] = useState<Record<number, number>>({});
  const [closeTargets, setCloseTargets] = useState<CloseTarget[] | null>(null);
  const [queueRows, setQueueRows] = useState<ListRow[] | null>(null);
  const [approveRows, setApproveRows] = useState<ApproveTargetRow[] | null>(null);
  const removedIds = useMemo(() => {
    const ids = new Set<number>();
    for (const [id, until] of Object.entries(mergedPatches)) if (version <= until) ids.add(Number(id));
    return ids;
  }, [mergedPatches, version]);

  function forgetOpenPrs(ids: number[]) {
    if (ids.length === 0) {
      return;
    }
    // Merged or closed here: other views' searches may no longer match.
    githubCache.markAllStale();
    if ((githubText !== "" && !listHidesClosed(githubOpenOnly)) || ruleInfo.showsFinished) {
      void reload();
      return;
    }
    const gone = new Set(ids);
    setMergedPatches((current) => {
      const next = { ...current };
      for (const id of ids) {
        next[id] = version + 1;
      }
      return next;
    });
    setDetailRow((current) => (current && gone.has(current.id) ? null : current));
    setReviewRow((current) => (current && gone.has(current.id) ? null : current));
    setSelection((current) => current.filter((item) => !gone.has(item)));
    void reload();
  }

  function prMerged(id: number) {
    forgetOpenPrs([id]);
  }

  function openDetail(row: ListRow) {
    setDetailRow(row.unread ? { ...row, unread: false } : row);
    if (row.unread) {
      void markRead([row.id], null, row.id);
    }
  }
  openDetailRef.current = openDetail;

  async function markRead(ids: number[], notice: string | null, rollbackId?: number) {
    if (ids.length === 0) {
      return;
    }
    const marked = new Set(ids);
    setDetailRow((current) => (current && marked.has(current.id) ? { ...current, unread: false } : current));
    try {
      await api.markPrsRead(ids);
      if (notice) {
        setNotice({ text: notice });
      }
      setVersion((value) => value + 1);
    } catch (err) {
      if (rollbackId !== undefined) {
        setDetailRow((current) => (current && current.id === rollbackId ? { ...current, unread: true } : current));
      }
      setError(errorMessage(err));
    }
  }

  async function snoozeRows(ids: number[], choice: SnoozeChoice) {
    try {
      await api.setPrsSnooze(ids, choice);
      const marked = new Set(ids);
      setDetailRow((current) => (current && marked.has(current.id) ? { ...current, snoozed: choice !== "off" } : current));
      setNotice({ text: snoozeNotice(choice) });
      setVersion((value) => value + 1);
    } catch (err) {
      setError(errorMessage(err));
    }
  }

  async function muteRows(ids: number[], muted: boolean) {
    try {
      await api.setPrsMuted(ids, muted);
      const marked = new Set(ids);
      setDetailRow((current) => (current && marked.has(current.id) ? { ...current, muted, unread: muted ? false : current.unread } : current));
      setNotice({ text: muted ? "Muted" : "Unmuted" });
      setVersion((value) => value + 1);
    } catch (err) {
      setError(errorMessage(err));
    }
  }

  /** Stars or unstars a PR, then reloads so it moves to (or out of) the pinned top. */
  async function toggleStar(row: ListRow) {
    const starred = !row.starred;
    try {
      await api.setPrStarred(row.id, starred);
      setDetailRow((current) => (current && current.id === row.id ? { ...current, starred } : current));
      setVersion((value) => value + 1);
    } catch (err) {
      setError(errorMessage(err));
    }
  }

  async function reload() {
    setVersion((value) => value + 1);
    setProjects(await api.listProjects());
  }

  async function refresh(full = false) {
    setError(null);
    githubCache.markAllStale();
    setSync({ ...sync, phase: "syncing", message: "Syncing…" });
    try {
      const hint = { view_key: viewKey, query: sidebarQuery, pr_ids: shownIds.current };
      const status = await (full ? api.fullResync(hint) : api.syncNow(hint));
      setSync(status);
      await reload();
      onBoot(await api.bootstrap());
    } catch (err) {
      setError(errorMessage(err));
    }
  }

  async function createProject() {
    if (!draft) {
      return;
    }
    const problem = renameError(draft.name, projects, null);
    if (problem) {
      setDraft({ ...draft, error: problem });
      return;
    }
    const prIds = draft.withSelection ? selection : [];
    try {
      const name = draft.name.trim();
      const project = prIds.length > 0 ? await api.createProjectWithPrs(name, prIds) : await api.createProject(name);
      setDraft(null);
      if (prIds.length > 0) {
        await reload();
        setNotice({ text: `Created ${project.name} with ${prCount(prIds.length)}` });
      } else {
        setProjects(await api.listProjects());
      }
      setViewKey(`project:${project.id}`);
    } catch (err) {
      setDraft({ ...draft, error: errorMessage(err) });
    }
  }

  async function archiveProject(id: number) {
    const project = projects.find((item) => item.id === id);
    if (!project) {
      return;
    }
    const nextArchived = !project.archived;
    setError(null);
    try {
      await api.archiveProject(id, nextArchived);
      await reload();
      if (nextArchived && viewKey === `project:${id}` && !showArchivedProjects) {
        setViewKey("mine");
      }
      setNotice({
        text: nextArchived ? `Archived ${project.name}` : `Unarchived ${project.name}`,
        undo: () => {
          void api
            .archiveProject(id, !nextArchived)
            .then(async () => {
              await reload();
              if (nextArchived) {
                setViewKey(`project:${id}`);
              }
            })
            .catch((err: unknown) => setError(errorMessage(err)));
        },
      });
    } catch (err) {
      setError(errorMessage(err));
    }
  }

  /** Opens `url` in the browser; a link the app refuses shows why. */
  function openLink(url: string) {
    api.openExternal(url).catch((err: unknown) => setError(errorMessage(err)));
  }

  async function removeProject(id: number) {
    setError(null);
    try {
      await api.deleteProject(id);
      await reload();
      if (viewKey === `project:${id}`) {
        setViewKey("mine");
      }
    } catch (err) {
      setError(errorMessage(err));
    }
  }

  function openProjectMenu(id: number, x: number, y: number, anchor: HTMLElement | null) {
    setProjectMenu({ id, x, y, anchor });
  }

  function closeProjectMenu(restore: boolean) {
    const anchor = projectMenu?.anchor ?? null;
    setProjectMenu(null);
    if (restore) {
      anchor?.focus();
    }
  }

  /** Links `prIds` to the project; resolves whether the link was saved. */
  async function linkPrs(projectId: number, prIds: number[]): Promise<boolean> {
    setError(null);
    const name = projects.find((project) => project.id === projectId)?.name ?? "project";
    let linked = false;
    try {
      const outcome = await api.linkPrs(projectId, prIds);
      linked = true;
      await reload();
      const count = prCount(prIds.length);
      setNotice(
        outcome.changed > 0
          ? { text: `Added ${count} to ${name}`, undo: () => void undoLinkPrs(projectId, name, outcome.undo) }
          : { text: `${count} already in ${name}` },
      );
      setFlash(projectId);
    } catch (err) {
      setError(errorMessage(err));
    }
    return linked;
  }

  async function undoLinkPrs(projectId: number, name: string, undo: ReplacedLinkDto[]) {
    setError(null);
    setNotice(null);
    try {
      const reverted = await api.undoLinkPrs(projectId, undo);
      await reload();
      setNotice({ text: reverted > 0 ? `Undid adding ${prCount(reverted)} to ${name}` : `Nothing to undo in ${name}` });
    } catch (err) {
      setError(errorMessage(err));
    }
  }

  /** "Add to project → New project from selection…": one transaction, then a toast. */
  async function createProjectWithPrs(name: string, prIds: number[]) {
    setError(null);
    const project = await api.createProjectWithPrs(name, prIds);
    await reload();
    setNotice({ text: `Created ${project.name} with ${prCount(prIds.length)}` });
    setFlash(project.id);
  }

  const activeProjects = sidebarProjects(projects);
  const archivedList = archivedProjects(projects);
  const sidebarSearching = sidebarSearchOpen && sidebarFind.trim() !== "";
  const shownProjects = sidebarSearching ? activeProjects.filter((project) => nameMatches(project.name, sidebarFind)) : activeProjects;
  const sidebarFound = sidebarSearching ? sidebarMatches(catalog, activeProjects, sidebarFind) : [];
  const sidebarMatchCount = sidebarFound.length;

  function closeSidebarSearch() {
    setSidebarSearchOpen(false);
    setSidebarFind("");
  }

  /** Enter in the sidebar search opens the first matching view or project. */
  function openFirstSidebarMatch() {
    const first = sidebarFound[0];
    if (!first) {
      return;
    }
    setViewKey(first.key);
    closeSidebarSearch();
  }
  const dialogProject = projects.find((project) => project.id === editingProject) ?? null;
  const menuProject = projects.find((project) => project.id === projectMenu?.id) ?? null;
  const deletingProject = projects.find((project) => project.id === deleteProjectId) ?? null;
  const syncTone =
    sync.phase === "error"
      ? "bg-rose-400"
      : sync.paused || sync.phase === "paused"
        ? "bg-amber-400"
        : sync.phase === "syncing"
          ? "bg-sky-400"
          : "bg-emerald-400";

  const orgPicker = () => (
    <div>
      <h1 className="text-lg font-semibold">Choose orgs to track</h1>
      <p className="mt-2 text-sm text-slate-400">
        Nothing is selected by default. The list stays empty until you pick at least one org or include personal repos.
      </p>
      <ul className="mt-4 space-y-2">
        {boot.org_choices.map((org) => (
          <li key={org}>
            <OrgOption
              org={org}
              checked={orgs.includes(org)}
              needsSso={boot.orgs_needing_sso.includes(org)}
              onToggle={() => setOrgs((current) => (current.includes(org) ? current.filter((item) => item !== org) : [...current, org]))}
              onOpen={openLink}
            />
          </li>
        ))}
      </ul>
      <label className="mt-4 flex items-center gap-2">
        <input type="checkbox" checked={personal} onChange={(event) => setPersonal(event.target.checked)} />
        Include my personal repos
      </label>
      <button type="button" className="mt-4 rounded bg-violet-500 px-3 py-2 text-sm" onClick={() => void saveOrgs()}>
        Save orgs
      </button>
    </div>
  );

  async function saveOrgs() {
    setError(null);
    try {
      await api.saveOrgs(orgs, personal);
      await refresh();
    } catch (err) {
      setError(errorMessage(err));
    }
  }

  const toastAbove = selection.length > 0 && listColumn !== null;
  /** Floats the toast above the selection bar, in the list column, when there is one. */
  const placeToast = (toast: ReactNode) => (toastAbove ? createPortal(toast, listColumn) : toast);

  return (
    <div className="flex h-screen bg-slate-950 text-slate-100">
      <aside className="flex min-h-0 w-60 shrink-0 flex-col overflow-hidden border-r border-slate-800 bg-slate-950">
        <SidebarSearch
          open={sidebarSearchOpen}
          query={sidebarFind}
          onOpen={() => setSidebarSearchOpen(true)}
          onQuery={setSidebarFind}
          onClose={closeSidebarSearch}
          onEnter={openFirstSidebarMatch}
        />
        <SidebarViews
          views={catalog}
          current={viewKey}
          counts={counts}
          collapsed={collapse.views}
          onToggleCollapsed={() => setCollapse((current) => ({ ...current, views: !current.views }))}
          collapsedParents={collapse.parents}
          onToggleParent={(key) =>
            setCollapse((current) => ({
              ...current,
              parents: current.parents.includes(key) ? current.parents.filter((item) => item !== key) : [...current.parents, key],
            }))
          }
          createDraft={newViewDraft(catalog, viewKey, searchFieldValue(view.filters))}
          fill={collapse.projects}
          onSelect={setViewKey}
          query={sidebarSearching ? sidebarFind : ""}
          onChange={setCatalog}
          countMove={(before, after) => localRuleCounts(before, after, dueIds, (request) => api.listPage(request), new Date())}
          onDuplicateState={(from, to) => {
            const live = views[from];
            if (live && loaded === from) {
              const json = JSON.stringify(live);
              setViews((current) => ({ ...current, [to]: live }));
              void api.saveViewState(to, json);
              return;
            }
            void api.loadViewState(from).then((json) => {
              if (json) {
                void api.saveViewState(to, json);
              }
            });
          }}
        />
        {!(sidebarSearching && shownProjects.length === 0) && (
        <section
          aria-labelledby="projects-heading"
          className={`mt-4 flex flex-col px-2 text-sm ${collapse.projects ? "" : "min-h-0 flex-1"}`}
        >
          <SectionHeader
            id="projects-heading"
            icon={<FolderIcon size={14} />}
            label="Projects"
            collapsed={collapse.projects && !sidebarSearching}
            hint={knownTotal(activeProjects.map((project) => projectCounts[project.id] ?? null))}
            onToggle={() => setCollapse((current) => ({ ...current, projects: !current.projects }))}
            controls={
              <Tooltip label="New project" detail="Group related PRs, for example by feature or initiative" align="end">
                <button
                  type="button"
                  aria-label="New project"
                  className="rounded p-0.5 text-slate-500 hover:bg-slate-800 hover:text-slate-200"
                  onClick={() => setDraft({ name: "", error: null, withSelection: selection.length > 0 })}
                >
                  <PlusIcon />
                </button>
              </Tooltip>
            }
          />
          {(!collapse.projects || sidebarSearching) && (!sidebarSearching || shownProjects.length > 0) && <div className="flex min-h-0 min-w-0 flex-col gap-0.5 overflow-auto">
            {shownProjects.map((project) => (
              <ProjectRow
                key={project.id}
                name={project.name}
                color={project.color}
                selected={viewKey === `project:${project.id}`}
                count={projectCounts[project.id] ?? null}
                menuOpen={projectMenu?.id === project.id}
                flash={flash === project.id}
                projectId={project.id}
                query={sidebarSearching ? sidebarFind : ""}
                onSelect={() => setViewKey(`project:${project.id}`)}
                onMenu={(x, y, anchor) => openProjectMenu(project.id, x, y, anchor)}
                onDropPrs={(ids) => void linkPrs(project.id, ids)}
              />
            ))}
            {!sidebarSearching && archivedList.length > 0 && (
              <div className="mt-1 border-t border-slate-800/80 pt-1">
                <button
                  type="button"
                  aria-expanded={showArchivedProjects}
                  className="flex w-full items-center gap-1.5 rounded-md px-2 py-1 text-left text-xs text-slate-500 hover:bg-slate-900 hover:text-slate-300"
                  onClick={() => setShowArchivedProjects((current) => !current)}
                >
                  <span aria-hidden="true" className="text-[10px]">
                    {showArchivedProjects ? "▾" : "▸"}
                  </span>
                  <span>Archived ({archivedList.length})</span>
                </button>
                {showArchivedProjects && (
                  <div className="mt-0.5 flex flex-col gap-0.5">
                    {archivedList.map((project) => (
                      <ProjectRow
                        key={project.id}
                        name={project.name}
                        color={project.color}
                        archived
                        selected={viewKey === `project:${project.id}`}
                        count={null}
                        menuOpen={projectMenu?.id === project.id}
                        flash={flash === project.id}
                        projectId={project.id}
                        onSelect={() => setViewKey(`project:${project.id}`)}
                        onMenu={(x, y, anchor) => openProjectMenu(project.id, x, y, anchor)}
                        onDropPrs={(ids) => void linkPrs(project.id, ids)}
                      />
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>}
          {projectMenu && menuProject && (
            <ProjectMenu
              name={menuProject.name}
              archived={menuProject.archived}
              x={projectMenu.x}
              y={projectMenu.y}
              onClose={closeProjectMenu}
              onEdit={() => setEditingProject(menuProject.id)}
              onArchive={() => void archiveProject(menuProject.id)}
              onDelete={() => setDeleteProjectId(menuProject.id)}
            />
          )}
          {deletingProject && (
            <DeleteProjectDialog
              name={deletingProject.name}
              onCancel={() => setDeleteProjectId(null)}
              onConfirm={() => {
                const id = deletingProject.id;
                setDeleteProjectId(null);
                void removeProject(id);
              }}
            />
          )}
          {draft ? (
            <form
              className="mt-1 px-1"
              onSubmit={(event) => {
                event.preventDefault();
                void createProject();
              }}
            >
              <input
                {...plainText}
                aria-label="Project name"
                autoFocus
                className="w-full rounded border border-slate-600 bg-slate-900 px-2 py-1 text-sm"
                placeholder="Project name"
                value={draft.name}
                onChange={(event) => setDraft({ ...draft, name: event.target.value, error: null })}
                onKeyDown={(event) => {
                  if (event.key === "Escape") {
                    setDraft(null);
                  }
                }}
              />
              {selection.length > 0 && (
                <label className="mt-1 flex items-center gap-2 text-xs text-slate-300">
                  <input type="checkbox" checked={draft.withSelection} onChange={(event) => setDraft({ ...draft, withSelection: event.target.checked })} />
                  Add {selection.length} selected {selection.length === 1 ? "PR" : "PRs"}
                </label>
              )}
              {draft.error ? (
                <p className="mt-1 text-xs text-rose-300">{draft.error}</p>
              ) : (
                <p className="mt-1 text-xs text-slate-500">Enter to create · Esc to cancel</p>
              )}
            </form>
          ) : (
            !collapse.projects && activeProjects.length === 0 && (
              <div className="mx-1 mt-1 rounded-md border border-dashed border-slate-800 px-3 py-3 text-xs text-slate-500">
                <p>No projects yet. Group related PRs, for example by feature or initiative.</p>
                <button
                  type="button"
                  className="mt-2 flex items-center gap-1 rounded bg-slate-800 px-2 py-1 text-slate-200 hover:bg-slate-700"
                  onClick={() => setDraft({ name: "", error: null, withSelection: selection.length > 0 })}
                >
                  <PlusIcon />
                  Create project
                </button>
              </div>
            )
          )}
        </section>
        )}
        {sidebarSearching && sidebarMatchCount === 0 && (
          <p role="status" className="px-4 py-2 text-xs text-slate-500" data-testid="sidebar-no-matches">
            No matches
          </p>
        )}
        <footer className="relative border-t border-slate-800 px-2 py-2 text-sm">
          <div className={`${FOOTER_ROW} -ml-2`}>
            <div className="min-w-0 flex-1">
              <AccountMenu
                profiles={boot.profiles?.length ? boot.profiles : [{ id: "default", name: "Default", active: true, githubLogin: boot.github_login, isDefault: true }]}
                settingsActive={viewKey === "settings"}
                onSwitch={(id) => onSwitchProfile?.(id)}
                onAdd={() => onAddProfile?.()}
                attention={setupProblemsList.length > 0}
                onSettings={() => setViewKey("settings")}
                onAbout={() => {
                  setSettingsTab("app");
                  setViewKey("settings");
                }}
              />
            </div>
          </div>
          <div className={`${FOOTER_ROW} mt-1 justify-between text-xs text-slate-400`}>
            <button
              type="button"
              aria-expanded={detail}
              data-sync-trigger=""
              aria-label={`${syncLabel(sync, now)}, sync details`}
              className="flex items-center gap-2 text-left"
              onClick={() => setDetail((open) => !open)}
            >
              <span aria-hidden="true" className={`h-2 w-2 rounded-full ${syncTone}`} />
              {syncLabel(sync, now)}
            </button>
            <Tooltip label="Sync now" detail="Fetch the latest PRs, reviews and checks from GitHub" side="top" align="end">
              <button type="button" aria-label="Refresh" className={`${FOOTER_ICON_BUTTON} hover:bg-slate-800 hover:text-slate-200`} onClick={() => void refresh()}>
                <RefreshIcon />
              </button>
            </Tooltip>
          </div>
          {detail && (
            <SyncPopover
              sync={sync}
              now={now}
              prCount={openCount}
              onSync={() => void refresh()}
              onFullResync={() => void refresh(true)}
              onClose={() => setDetail(false)}
            />
          )}
        </footer>
      </aside>
      <main className="relative flex min-w-0 flex-1 flex-col">
        <UpdateBanner api={api} />
        {mappingHint && viewKey !== "settings" && (
          <MappingHint
            onOpen={() => {
              setSettingsTab("mappings");
              setViewKey("settings");
            }}
            onDismiss={() => setMappingHint(false)}
          />
        )}
        <SyncErrorBanner sync={sync} now={now} onReconnect={() => onRerunSetup?.()} onRetry={() => void refresh()} />
        {viewKey !== "settings" && (
          <SlackSignInBanner
            workspaces={boot.slack_workspaces}
            onReconnect={() => {
              setSettingsTab("slack");
              setViewKey("settings");
            }}
          />
        )}
        <KeyringBanner api={api} initial={boot.keyring} onReady={() => void api.bootstrap().then(onBoot)}>
          {viewKey !== "settings" && (
            <SetupBanners
              problems={setupProblemsList}
              onOpen={(problem) => {
                if (problem.client) {
                  setMcpFocus(problem.client);
                }
                setSettingsTab(problem.target);
                setViewKey("settings");
              }}
            />
          )}
        </KeyringBanner>
        {viewKey === "settings" ? (
          <section className="flex min-h-0 flex-1 flex-col overflow-hidden px-6 py-6">
            <h1 className="mb-4 shrink-0 text-lg font-semibold">Settings</h1>
            <SettingsScreen
              api={api}
              boot={boot}
              onBoot={(next) => {
                onBoot(next);
                setMappingHint(showMappingHint(next.mapping_count, next.slack_workspaces.length));
              }}
              tab={settingsTab}
              onTabChange={setSettingsTab}
              onRerunSetup={() => onRerunSetup?.()}
              mcpAttention={setupProblemsList.some((problem) => problem.client !== undefined)}
              mcpFocus={mcpFocus}
              onSetupChanged={() => setSetupRevision((value) => value + 1)}
              accounts={
                <AccountsSettings
                  api={api}
                  boot={boot}
                  onOrgsSaved={async (nextOrgs, nextPersonal) => {
                    githubCache.clear();
                    setOrgs(nextOrgs);
                    setPersonal(nextPersonal);
                    await refresh();
                  }}
                  onMentionsChange={(scope) => onBoot({ ...boot, slack_mentions: scope })}
                  onWorkspacesChange={(workspaces) => onBoot({ ...boot, slack_workspaces: workspaces })}
                  onReconnectGithub={
                    onRerunSetup
                      ? () => {
                          githubCache.clear();
                          onRerunSetup();
                        }
                      : undefined
                  }
                  onGithubDisconnected={async () => {
                    githubCache.clear();
                    onBoot(await api.bootstrap());
                    onRerunSetup?.();
                  }}
                />
              }
            />
          </section>
        ) : viewKey === "bumps_due" && isBumpQueueQuery(sidebarQuery) ? (
          <BumpQueue api={api} onOpen={openLink} onNotice={setNotice} onChanged={() => setDueTick((value) => value + 1)} />
        ) : needsOrgs ? (
          <section className="max-w-xl px-6 py-8">{orgPicker()}</section>
        ) : listState.phase === "loading" ? (
          <p role="status" className="px-6 py-8 text-sm text-slate-400">
            Loading pull requests…
          </p>
        ) : listState.phase === "error" ? (
          <div role="alert" className="px-6 py-8 text-sm">
            <p className="font-medium text-rose-200">Could not load your pull requests.</p>
            <p className="mt-1 text-slate-400">{listState.message}</p>
            <button
              type="button"
              className="mt-3 rounded border border-slate-700 px-3 py-1.5 hover:bg-slate-800"
              onClick={() => {
                setListState({ phase: "loading" });
                setAttempt((value) => value + 1);
              }}
            >
              Try again
            </button>
          </div>
        ) : (
          <RereviewContext.Provider value={askRereview}>
          <RereviewGroupContext.Provider value={askRereviewGroup}>
          <div className="flex min-h-0 flex-1">
            <div ref={setListColumn} className="relative flex min-w-0 flex-1 flex-col">
              <PrList
                loadPage={loadPage}
                version={version}
                syncProgress={
                  viewKey === "to_review" ? (reviewsLabel(reviews) ?? (syncing ? syncLabel(sync, now) : null)) : syncing ? syncLabel(sync, now) : null
                }
                remoteMore={githubText === "" && viewKey === "to_review" && moreReviews(reviews) ? loadMore : null}
                onRemoteSearch={githubText === "" && viewKey === "to_review" ? searchReviews : undefined}
                githubIds={githubText === "" ? null : (githubIds ?? [])}
                githubAnyState={githubOpenOnly === false}
                githubError={githubError}
                githubSearching={githubSearching}
                githubCached={githubEntry !== null}
                onRefreshView={viewRefreshable ? refreshView : null}
                refreshingView={viewRefreshing}
                githubMore={
                  githubText !== "" &&
                  githubError === "" &&
                  githubIds !== null &&
                  githubIds.length > 0 &&
                  githubIds.length < githubTotal &&
                  githubLimit < GITHUB_QUERY_CAP &&
                  !githubSearching
                    ? () => setGithubLimit((current) => Math.min(GITHUB_QUERY_CAP, current + GITHUB_QUERY_PAGE))
                    : null
                }
                projects={projects}
                viewKey={viewKey}
                viewRule={sidebarQuery}
                viewerLogin={boot.github_login ?? ""}
                viewParent={sidebarView && !sidebarView.builtin ? parentKey(sidebarView.parent) : null}
                dueIds={dueIds}
                viewTitles={viewTitles}
                view={view}
                now={now}
                onViewChange={(next) => {
                  setViews((current) => ({ ...current, [viewKey]: next }));
                  if (!exactPrLink(searchFieldValue(next.filters))) {
                    endLink();
                  }
                }}
                onShowView={showViewKeepingSearch}
                onOpenSettings={() => {
                  setSettingsTab("github");
                  setViewKey("settings");
                }}
                onOpen={openLink}
                onRename={async (id, name) => {
                  await api.renameProject(id, name);
                  await reload();
                }}
                onArchive={(id) => void archiveProject(id)}
                onDelete={removeProject}
                onEditProject={setEditingProject}
                onLinkPrs={(projectId, ids) => linkPrs(projectId, ids)}
                onLinkCandidates={api.linkCandidates}
                onCreateProjectWithPrs={createProjectWithPrs}
                onSelectionChange={setSelection}
                onShownIds={onShownIds}
                detailId={detailRow?.id ?? null}
                onDetails={openDetail}
                onExactLink={onExactLink}
                linkNote={linkNote}
                onMarkRead={(ids) => void markRead(ids, "Marked as read")}
                onMarkAllRead={(ids) => void markRead(ids, "Marked all as read")}
                onSnooze={(ids, choice) => void snoozeRows(ids, choice)}
                onMute={(ids, muted) => void muteRows(ids, muted)}
                onRequestReview={setReviewRow}
                onToggleStar={(row) => void toggleStar(row)}
                onBulkReview={setBulkIds}
                onClosePullRequests={setCloseTargets}
                onEnqueuePullRequests={setQueueRows}
                onApprovePullRequests={setApproveRows}
                onNotice={setNotice}
                sla={sla}
                warnHours={warnHours}
                wipLimit={wipLimit}
                onCopyStandup={() => void copyStandup()}
                standupMenuInitiallyOpen={openStandupMenu}
                draftPatches={shownDraftPatches}
                removedIds={removedIds}
                actionsRef={listActions}
              />
            </div>
            {detailRow && (
              <DetailPanel
                key={detailRow.id === 0 ? `link-${detailRow.owner}-${detailRow.repo}-${detailRow.number}` : detailRow.id}
                api={api}
                row={detailRow}
                version={version}
                ephemeral={detailRow.id === 0}
                previewOverview={detailRow.id === 0 ? linkOverview : null}
                onClose={closeDetail}
                onOpen={openLink}
                onRequestReview={detailRow.id === 0 ? undefined : () => setReviewRow(detailRow)}
                onNotice={(text) => setNotice({ text })}
                onDraftChange={changeDraft}
                onMerged={() => prMerged(detailRow.id)}
                onQueueChange={() => void reload()}
                onClosed={forgetOpenPrs}
                slack={{ mentions: boot.slack_mentions, workspaces: boot.slack_workspaces }}
                onToggleStar={detailRow.id === 0 ? undefined : () => void toggleStar(detailRow)}
                onOpenPr={(id) => {
                  void api.rowsById([id]).then((found) => {
                    const next = found[0];
                    if (next) {
                      openDetail(next);
                    }
                  });
                }}
                onSnooze={detailRow.id === 0 ? undefined : (choice) => void snoozeRows([detailRow.id], choice)}
                onMute={detailRow.id === 0 ? undefined : (muted) => void muteRows([detailRow.id], muted)}
                onDetail={(next) => {
                  panelDetailRef.current = next;
                  setPanelDetail(next);
                }}
              />
            )}
            {queueRows && queueRows.length > 0 && (
              <MergeQueueDialog
                api={api}
                rows={queueRows}
                onDismiss={() => setQueueRows(null)}
                onDone={() => {
                  setQueueRows(null);
                  void reload();
                }}
                onNotice={(text) => setNotice({ text })}
              />
            )}
            {approveRows && approveRows.length > 0 && (
              <ApproveDialog
                api={api}
                rows={approveRows}
                onDismiss={() => setApproveRows(null)}
                onApproved={() => void reload()}
                onNotice={(text) => setNotice({ text })}
              />
            )}
            {closeTargets && closeTargets.length > 0 && (
              <CloseDialog
                api={api}
                ids={closeTargets.map((target) => target.id)}
                known={closeTargets}
                onDismiss={() => setCloseTargets(null)}
                onClosed={forgetOpenPrs}
                onNotice={(text) => setNotice({ text })}
              />
            )}
          </div>
          </RereviewGroupContext.Provider>
          </RereviewContext.Provider>
        )}
        {notice &&
          placeToast(
          <p
            role="status"
            className={`${toastAbove ? "absolute bottom-20 left-1/2 max-w-[calc(100%-2rem)] -translate-x-1/2" : "fixed bottom-6 right-6"} z-50 flex items-center gap-3 rounded border ${notice.error ? "border-rose-700" : "border-emerald-700"} bg-slate-900 px-4 py-2 text-sm text-slate-100 shadow-lg`}
          >
            {notice.text}
            {notice.link && (
              <button type="button" className="text-violet-300 underline" onClick={() => openLink(notice.link!)}>
                Open ↗
              </button>
            )}
            {notice.undo && (
              <button type="button" className="font-medium text-violet-300 hover:text-violet-200" onClick={notice.undo}>
                Undo
              </button>
            )}
            <Tooltip label="Dismiss" side="top" align="end">
              <button
                type="button"
                aria-label="Dismiss"
                className="rounded p-0.5 text-slate-500 hover:bg-slate-800 hover:text-slate-200"
                onClick={() => setNotice(null)}
              >
                <CloseIcon />
              </button>
            </Tooltip>
          </p>
          )}
        {error && <p className="px-4 py-2 text-sm text-rose-300">{error}</p>}
        {reviewRow && (
          <ReviewDialog
            key={reviewRow.id}
            api={api}
            row={reviewRow}
            detail={panelDetail && panelDetail.id === reviewRow.id ? panelDetail : null}
            onNotice={setNotice}
            onClose={() => setReviewRow(null)}
            onReady={(id) => {
              changeDraft(id, false);
              changeDraft(id, "saved");
            }}
            onOpen={openLink}
            onSent={(slack) => {
              setReviewRow(null);
              setVersion((value) => value + 1);
              setNotice(sentToast(slack));
            }}
          />
        )}
        {rereview && (
          <RereviewDialog
            key={`${rereview.row.id}:${rereview.review.login}`}
            api={api}
            row={rereview.row}
            review={rereview.review}
            workspaces={boot.slack_workspaces}
            onClose={() => setRereview(null)}
            onOpen={openLink}
            onSent={(sent) => {
              setRereview(null);
              setVersion((value) => value + 1);
              setNotice({ text: rereviewToast(sent) });
            }}
            onTeamSent={(_slack, toast) => {
              setRereview(null);
              setVersion((value) => value + 1);
              setNotice(toast);
            }}
          />
        )}
        {bulkRereview && (
          <BulkRereviewDialog
            key={`${bulkRereview.row.id}:${bulkRereview.reviews.map((review) => review.login).join(",")}`}
            api={api}
            row={bulkRereview.row}
            reviews={bulkRereview.reviews}
            workspaces={boot.slack_workspaces}
            onClose={() => setBulkRereview(null)}
            onOpen={openLink}
            onChanged={() => setVersion((value) => value + 1)}
            onSent={(toast) => {
              setBulkRereview(null);
              setVersion((value) => value + 1);
              setNotice(toast);
            }}
            onTeamSent={(_slack, toast) => {
              setBulkRereview(null);
              setVersion((value) => value + 1);
              setNotice(toast);
            }}
          />
        )}
        {bulkIds && (
          <BulkDialog
            api={api}
            prIds={bulkIds}
            onNotice={setNotice}
            onReady={(id) => {
              changeDraft(id, false);
              changeDraft(id, "saved");
            }}
            onClose={() => {
              setBulkIds(null);
              if (bulkSummary) {
                setNotice({ text: bulkSummary });
                setBulkSummary(null);
              }
            }}
            onOpen={openLink}
            onSent={(done) => {
              setBulkSummary(bulkToast(done));
              setVersion((value) => value + 1);
            }}
          />
        )}
        <WhatsNew
          api={api}
          onFullChangelog={() => {
            setSettingsTab("changelog");
            setViewKey("settings");
          }}
        />
        <GlobalCommands
          api={api}
          projects={projects}
          views={catalog}
          actions={listActions}
          listShown={viewKey !== "settings"}
          onView={setViewKey}
          onDetails={openDetail}
          onSync={(full) => void refresh(full)}
          syncing={syncing}
        />
        {dialogProject && <ProjectDialog api={api} project={dialogProject} onClose={() => setEditingProject(null)} onChanged={reload} />}
      </main>
    </div>
  );
}

function snoozeNotice(choice: SnoozeChoice): string {
  switch (choice) {
    case "day":
      return "Snoozed for 1 day";
    case "week":
      return "Snoozed for 1 week";
    case "activity":
      return "Snoozed until the next update";
    case "off":
      return "Unsnoozed";
    default: {
      const unexpected: never = choice;
      return unexpected;
    }
  }
}

function prCount(count: number): string {
  return `${count} ${count === 1 ? "PR" : "PRs"}`;
}

function linkKey(link: PrLink | null): string {
  return link ? `${link.owner.toLowerCase()}/${link.name.toLowerCase()}#${link.number}` : "";
}

function sameLink(left: PrLink, right: PrLink): boolean {
  return linkKey(left) === linkKey(right);
}
