import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { ListRow, ProjectDto } from "../api";
import { ProjectAddPrPopover } from "./ProjectAddPrPopover";

const project: ProjectDto = {
  id: 1,
  name: "Billing",
  color: "#7c5cbf",
  archived: false,
  description: "",
  sort_order: 0,
  jira_links: [],
};

function makeRow(id: number, number: number, title: string): ListRow {
  return {
    id,
    number,
    title,
    url: "https://github.com/acme/billing/pull/" + number,
    owner: "acme",
    repo: "acme/billing",
    author_login: "ada",
    head_ref: "feat/item-" + number,
    is_draft: false,
    state: "open",
    checks: "success",
    review_decision: null,
    unresolved_threads: 0,
    total_threads: 0,
    involvement: 1,
    updated_at: "2026-10-02T00:00:00Z",
    created_at: "2026-10-01T00:00:00Z",
    hidden: false,
    project_ids: [],
    readiness: "ready",
    readiness_notes: [],
    conflicts: false,
    reviewers_requested: true,
    pending_reviewers: [],
    slack: null,
    starred: false,
    unread: false,
    muted: false,
    snoozed: false,
  };
}

describe("ProjectAddPrPopover", () => {
  it("loads recent candidates on open, filters on search, and links a chosen PR", async () => {
    const rows = [makeRow(10, 42, "Fix webhook retries"), makeRow(11, 43, "Update invoice export")];
    const loadCandidates = vi.fn(async (_id: number, query: string) =>
      query ? rows.filter((row) => row.title.toLowerCase().includes(query.toLowerCase())) : rows,
    );
    const onLinkPr = vi.fn(async () => undefined);

    render(<ProjectAddPrPopover project={project} loadCandidates={loadCandidates} onLinkPr={onLinkPr} />);

    fireEvent.click(screen.getByRole("button", { name: "Add PR" }));
    expect(await screen.findByText("Fix webhook retries")).toBeInTheDocument();
    expect(screen.getByText("acme/billing#42 · ada")).toBeInTheDocument();

    fireEvent.change(screen.getByRole("textbox", { name: "Search pull requests to add" }), { target: { value: "invoice" } });
    await waitFor(() => expect(loadCandidates).toHaveBeenCalledWith(1, "invoice", 12));
    expect(await screen.findByText("Update invoice export")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Add Update invoice export" }));
    await waitFor(() => expect(onLinkPr).toHaveBeenCalledWith(1, 11));
    await waitFor(() => expect(screen.queryByText("Update invoice export")).not.toBeInTheDocument());
  });

  it("keeps a candidate listed when linking it failed", async () => {
    const rows = [makeRow(10, 42, "Fix webhook retries")];
    const onLinkPr = vi.fn(async () => false);

    render(<ProjectAddPrPopover project={project} loadCandidates={async () => rows} onLinkPr={onLinkPr} />);

    fireEvent.click(screen.getByRole("button", { name: "Add PR" }));
    fireEvent.click(await screen.findByRole("button", { name: "Add Fix webhook retries" }));
    await waitFor(() => expect(onLinkPr).toHaveBeenCalledWith(1, 10));
    expect(await screen.findByRole("button", { name: "Add Fix webhook retries" })).toBeEnabled();
    expect(screen.getByText("Fix webhook retries")).toBeInTheDocument();
  });
});
