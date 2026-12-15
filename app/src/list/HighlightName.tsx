import { matchRange } from "./sidebarSearchFilter";

/** A sidebar name with the searched text marked. */
export function HighlightName({ name, query }: { name: string; query: string }) {
  const range = matchRange(name, query);
  if (!range) {
    return <>{name}</>;
  }
  return (
    <>
      {name.slice(0, range[0])}
      <mark className="rounded-sm bg-violet-500/30 text-inherit">{name.slice(range[0], range[1])}</mark>
      {name.slice(range[1])}
    </>
  );
}
