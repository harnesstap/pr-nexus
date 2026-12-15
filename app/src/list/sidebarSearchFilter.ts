import { orderedViews, parentKey, type SidebarView } from "./viewCatalog";

/** A sidebar entry the search can open: a view or a project. */
export interface SidebarMatch {
  kind: "view" | "project";
  /** View key (`mine`, `custom:…`) or `project:<id>`. */
  key: string;
  name: string;
}

/** Case-insensitive match on the name. A blank query matches everything. */
export function nameMatches(name: string, query: string): boolean {
  const needle = query.trim().toLocaleLowerCase();
  return needle === "" || name.toLocaleLowerCase().includes(needle);
}

/** Where the query occurs in the name, for highlighting, or null. */
export function matchRange(name: string, query: string): [number, number] | null {
  const needle = query.trim().toLocaleLowerCase();
  if (!needle) {
    return null;
  }
  const at = name.toLocaleLowerCase().indexOf(needle);
  return at === -1 ? null : [at, at + needle.length];
}

/**
 * The views the sidebar search shows, in sidebar order. A top-level view
 * stays when it matches or one of its children does, so a matching child
 * keeps its parent. A child stays when it matches, or when its parent does.
 */
export function visibleViewKeys(views: readonly SidebarView[], query: string): Set<string> {
  const visible = new Set<string>();
  for (const view of orderedViews(views)) {
    if (!view.builtin && parentKey(view.parent)) {
      continue;
    }
    const children = views.filter((item) => !item.builtin && parentKey(item.parent) === view.key);
    const self = nameMatches(view.name, query);
    const kids = children.filter((child) => self || nameMatches(child.name, query));
    if (self || kids.length > 0) {
      visible.add(view.key);
      for (const child of kids) {
        visible.add(child.key);
      }
    }
  }
  return visible;
}

/** Every match Enter can open, views in sidebar order first, then projects. */
export function sidebarMatches(views: readonly SidebarView[], projects: readonly { id: number; name: string }[], query: string): SidebarMatch[] {
  const out: SidebarMatch[] = [];
  const ordered = orderedViews(views);
  for (const view of ordered) {
    if (!view.builtin && parentKey(view.parent)) {
      continue;
    }
    if (nameMatches(view.name, query)) {
      out.push({ kind: "view", key: view.key, name: view.name });
    }
    for (const child of views.filter((item) => !item.builtin && parentKey(item.parent) === view.key)) {
      if (nameMatches(child.name, query)) {
        out.push({ kind: "view", key: child.key, name: child.name });
      }
    }
  }
  for (const project of projects) {
    if (nameMatches(project.name, query)) {
      out.push({ kind: "project", key: `project:${project.id}`, name: project.name });
    }
  }
  return out;
}
