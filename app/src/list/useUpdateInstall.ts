import { useCallback, useState } from "react";
import type { Api, UpdateProgress } from "../api";
import { errorMessage } from "../api";

export type InstallPhase =
  | { phase: "idle" }
  | { phase: "downloading"; downloaded: number; total: number | null }
  | { phase: "installing" }
  | { phase: "error"; message: string };

/** Whole percent downloaded, or null when the size is unknown. */
export function downloadPercent(downloaded: number, total: number | null): number | null {
  if (!total || total <= 0) {
    return null;
  }
  return Math.min(100, Math.max(0, Math.floor((downloaded / total) * 100)));
}

/** "Update & restart": download with progress, install, restart (Rust side). */
export function useUpdateInstall(api: Api) {
  const [state, setState] = useState<InstallPhase>({ phase: "idle" });
  const start = useCallback(() => {
    const install = api.installUpdate;
    if (!install) {
      setState({ phase: "error", message: "In-app updates are not available in this build." });
      return;
    }
    setState({ phase: "downloading", downloaded: 0, total: null });
    install((progress: UpdateProgress) =>
      setState(progress.phase === "installing" ? { phase: "installing" } : { phase: "downloading", downloaded: progress.downloaded, total: progress.total }),
    )
      // Windows closes the app from the installer; elsewhere the app restarts
      // before this resolves. Stay on "Installing" either way.
      .then(() => setState({ phase: "installing" }))
      .catch((err: unknown) => setState({ phase: "error", message: errorMessage(err) }));
  }, [api]);
  return { state, start };
}
