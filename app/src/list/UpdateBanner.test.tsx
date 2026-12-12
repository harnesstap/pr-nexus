import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Api, InAppUpdate, UpdateInfo, UpdateProgress } from "../api";
import { pickOffer, UPDATE_CHECK_INTERVAL_MS, UPDATE_START_DELAY_MS, UpdateBanner } from "./UpdateBanner";
import { downloadPercent } from "./useUpdateInstall";

const release: UpdateInfo = {
  kind: "release",
  current: "0.7.1",
  version: "0.8.0",
  url: "https://github.com/acme/widgets/releases/tag/v0.8.0",
  command: "gh release download v0.8.0 -R acme/widgets -p '*.dmg'",
  behind_by: null,
};
const dev: UpdateInfo = {
  kind: "dev",
  current: "1111111",
  version: "2222222",
  url: "https://github.com/acme/widgets/compare/1111111...2222222",
  command: "git pull && bun install --cwd app && bun run tauri dev",
  behind_by: 3,
};
const signed: InAppUpdate = {
  status: "available",
  current: "0.7.1",
  version: "0.8.0",
  notes: "### Added\n- Faster sync",
  url: "https://github.com/acme/widgets/releases/tag/v0.8.0",
  reason: null,
};
const unavailable = (reason: string): InAppUpdate => ({ status: "unavailable", current: "0.7.1", version: null, notes: null, url: null, reason });

interface Fake {
  api: Api;
  opened: string[];
  progress: (value: UpdateProgress) => void;
  finish: { resolve: () => void; reject: (err: unknown) => void };
  installUpdate: ReturnType<typeof vi.fn>;
  checkUpdate: ReturnType<typeof vi.fn>;
}

function fake(inApp: InAppUpdate | null, gh: UpdateInfo | null): Fake {
  const self = { opened: [] as string[] } as Fake;
  self.installUpdate = vi.fn(
    (onProgress: (value: UpdateProgress) => void) =>
      new Promise<void>((resolve, reject) => {
        self.progress = (value) => act(() => onProgress(value));
        self.finish = { resolve, reject };
      }),
  );
  self.checkUpdate = vi.fn(() => Promise.resolve(gh));
  self.api = {
    checkUpdate: self.checkUpdate,
    inAppUpdateCheck: inApp ? () => Promise.resolve(inApp) : undefined,
    installUpdate: self.installUpdate,
    openExternal: (url: string) => {
      self.opened.push(url);
      return Promise.resolve();
    },
  } as unknown as Api;
  return self;
}

async function launch(api: Api) {
  const view = render(<UpdateBanner api={api} />);
  await act(async () => {
    await vi.advanceTimersByTimeAsync(UPDATE_START_DELAY_MS);
  });
  return view;
}

beforeEach(() => {
  window.localStorage.clear();
  vi.useFakeTimers({ shouldAdvanceTime: true });
});
afterEach(() => vi.useRealTimers());

test("nothing shows when the app is up to date, and the check waits for startup", async () => {
  const f = fake({ status: "none", current: "0.7.1", version: null, notes: null, url: null, reason: null }, null);
  render(<UpdateBanner api={f.api} />);
  expect(f.checkUpdate).not.toHaveBeenCalled();
  await act(async () => {
    await vi.advanceTimersByTimeAsync(UPDATE_START_DELAY_MS);
  });
  expect(f.checkUpdate).toHaveBeenCalledTimes(1);
  expect(screen.queryByRole("region", { name: "Update" })).toBeNull();
  await act(async () => {
    await vi.advanceTimersByTimeAsync(UPDATE_CHECK_INTERVAL_MS);
  });
  expect(f.checkUpdate).toHaveBeenCalledTimes(2);
});

test("a signed update shows a banner with What's new and Update & restart", async () => {
  const f = fake(signed, release);
  await launch(f.api);
  const banner = screen.getByRole("region", { name: "Update" });
  expect(banner).toHaveTextContent("PR Nexus v0.8.0 is available");
  expect(banner).toHaveTextContent("You have v0.7.1");
  fireEvent.click(within(banner).getByRole("button", { name: "What's new" }));
  const notes = screen.getByRole("dialog", { name: "What's new" });
  expect(notes).toHaveTextContent("Faster sync");
  fireEvent.click(within(notes).getByRole("button", { name: /Open release/ }));
  expect(f.opened).toEqual([release.url]);
  expect(within(banner).getByRole("button", { name: "Update & restart" })).toBeInTheDocument();
});

test("Update & restart shows download progress, then installing", async () => {
  const f = fake(signed, release);
  await launch(f.api);
  fireEvent.click(screen.getByRole("button", { name: "Update & restart" }));
  expect(f.installUpdate).toHaveBeenCalledTimes(1);
  const banner = screen.getByRole("region", { name: "Update" });
  expect(within(banner).getByRole("status")).toHaveTextContent("Downloading v0.8.0…");
  f.progress({ phase: "downloading", downloaded: 48, total: 100 });
  expect(within(banner).getByRole("status")).toHaveTextContent("Downloading v0.8.0… 48%");
  expect(within(banner).getByRole("progressbar", { name: "Download progress" })).toHaveAttribute("aria-valuenow", "48");
  // No dismiss or second click while it runs.
  expect(within(banner).queryByRole("button")).toBeNull();
  f.progress({ phase: "installing" });
  expect(within(banner).getByRole("status")).toHaveTextContent("Installing & restarting…");
  expect(within(banner).queryByRole("progressbar")).toBeNull();
});

test("a failed install shows the error with Retry and Open release", async () => {
  const f = fake(signed, release);
  await launch(f.api);
  fireEvent.click(screen.getByRole("button", { name: "Update & restart" }));
  await act(async () => f.finish.reject({ kind: "update_failed", message: "Download failed: connection reset" }));
  const banner = screen.getByRole("region", { name: "Update" });
  expect(within(banner).getByRole("alert")).toHaveTextContent("Update failed: Download failed: connection reset");
  fireEvent.click(within(banner).getByRole("button", { name: /Open release/ }));
  expect(f.opened).toEqual([release.url]);
  fireEvent.click(within(banner).getByRole("button", { name: "Retry" }));
  expect(f.installUpdate).toHaveBeenCalledTimes(2);
  expect(within(banner).getByRole("status")).toHaveTextContent("Downloading v0.8.0…");
});

test("a build that cannot update in place falls back to Open release", async () => {
  const f = fake(unavailable("Could not fetch a valid release JSON from the remote"), release);
  await launch(f.api);
  const banner = screen.getByRole("region", { name: "Update" });
  expect(banner).toHaveTextContent("PR Nexus v0.8.0 is available");
  expect(within(banner).queryByRole("button", { name: "Update & restart" })).toBeNull();
  fireEvent.click(within(banner).getByRole("button", { name: /Open release/ }));
  expect(f.opened).toEqual([release.url]);
  expect(f.installUpdate).not.toHaveBeenCalled();
});

test("a dev build shows how far behind main it is, with the rebuild command", async () => {
  const f = fake(unavailable("This is a development build. Pull and rebuild to update."), dev);
  await launch(f.api);
  const banner = screen.getByRole("region", { name: "Update" });
  expect(banner).toHaveTextContent("This build is 3 commits behind main");
  expect(within(banner).getByRole("button", { name: /View changes/ })).toBeInTheDocument();
  fireEvent.click(within(banner).getByRole("button", { name: "Details" }));
  expect(screen.getByRole("dialog", { name: "Update details" })).toHaveTextContent(dev.command);
});

test("× hides the banner until the next launch; Skip this version hides it for good", async () => {
  const f = fake(signed, release);
  const first = await launch(f.api);
  fireEvent.click(screen.getByRole("button", { name: "Hide until next launch" }));
  expect(screen.queryByRole("region", { name: "Update" })).toBeNull();
  first.unmount();

  const second = await launch(fake(signed, release).api);
  expect(screen.getByRole("region", { name: "Update" })).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "What's new" }));
  fireEvent.click(screen.getByRole("button", { name: "Skip this version" }));
  expect(screen.queryByRole("region", { name: "Update" })).toBeNull();
  second.unmount();

  await launch(fake(signed, release).api);
  expect(screen.queryByRole("region", { name: "Update" })).toBeNull();
});

test("the signed update wins over the release check, and percent needs a size", () => {
  expect(pickOffer(signed, release)?.inApp).toBe(true);
  expect(pickOffer(unavailable("offline"), release)).toMatchObject({ inApp: false, url: release.url });
  expect(pickOffer(null, null)).toBeNull();
  expect(downloadPercent(5, 10)).toBe(50);
  expect(downloadPercent(5, null)).toBeNull();
  expect(downloadPercent(20, 10)).toBe(100);
});
