import {
  flexRender,
  getCoreRowModel,
  getExpandedRowModel,
  getPaginationRowModel,
  useReactTable,
  type ColumnDef,
  type ExpandedState,
  type Row,
} from "@tanstack/react-table";
import { ArrowDown, ArrowUp, ArrowUpDown, ChevronDown, ChevronLeft, ChevronRight, ChevronsLeft, ChevronsRight } from "lucide-react";
import { useEffect, useMemo, useState, type KeyboardEvent } from "react";
import { useQuery } from "@tanstack/react-query";
import { ColumnsMenu } from "@/components/ColumnsMenu";
import { AttachmentCount } from "@/components/AttachmentCount";
import { NotAvailable } from "@/components/CostSection";
import { TokenBreakdownTooltip } from "@/components/TokenBreakdownTooltip";
import { IssueLink } from "@/components/IssueLink";
import { KindIcon } from "@/components/KindIcon";
import { PointsCell } from "@/components/PointsCell";
import { RelativeTime } from "@/components/RelativeTime";
import { StatusBadge } from "@/components/StatusBadge";
import { DeliveryStateMarker, PausedMarker, StalledNote, WaitingForAnswerMarker, WaitingReasonMarker, BlockedQuestionMarker } from "@/components/WorkNotes";
import { cardView } from "@/lib/card";
import { TaskLink } from "@/components/TaskLink";
import { Button } from "@/components/ui/button";
import { fetchSessions, type SearchHit, type Session, type Task } from "@/lib/api";
import { tokenVolume } from "@/lib/cost";
import { exactTokens, formatTokens } from "@/lib/format";
import { providerTokenBreakdown, taskSegments } from "@/lib/providerTokens";
import { matchLine } from "@/lib/search";
import { Select } from "@/components/ui/input";
import { COLUMN_OPTIONS } from "@/lib/columns";
import { announceSort, flattenTree, nextSort, parseSort, sortParams, sortTree, type Direction, type SortState } from "@/lib/sort";
import { useColumns } from "@/lib/useColumns";
import { clampPage, pageCount, pageForRow, PAGE_SIZES, pageRange, pagingParams, parsePage, parsePageSize } from "@/lib/paging";
import { isContainer, parentIds, visibleRowCount, type TreeNode } from "@/lib/tree";
import { useFilters } from "@/lib/useFilters";
import { cn } from "@/lib/utils";

interface ColumnMeta {
  label: string;
  /** Show the label in front of the value in the stacked mobile layout. */
  prefix?: boolean;
  /** An empty cell takes no room in the stacked mobile layout. */
  empty?: (item: Task) => boolean;
  /** Classes of the cell; they also decide the order and visibility in the stacked mobile layout. */
  cell: string;
}

/** What the table passes to its cells. */
interface TableMeta {
  /** When each stalled item was pinged. */
  pings: Record<string, string>;
  /** The server's text search: the field that matched, for the items whose match is not in the title. */
  matches?: ReadonlyMap<string, SearchHit> | null;
  /** For every item, its parents from the top, as `T-1 Title`: said in the tooltip of its title (also in a flat list, which has no indentation). */
  chains: ReadonlyMap<string, string[]>;
  /** Provider identity/account details for cost segments. */
  sessions: Session[];
  /** All descendants, so container rows can group their children's segments. */
  allItems: Task[];
}

const dash = <span aria-hidden="true" className="text-muted-foreground">–</span>;

const columns: ColumnDef<TreeNode>[] = [
  {
    id: "id",
    header: "ID",
    meta: { label: "ID", cell: "order-1" } satisfies ColumnMeta,
    cell: ({ row }) => (
      <TaskLink
        id={row.original.item.id}
        className="whitespace-nowrap rounded-sm font-mono text-xs underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        {row.original.item.id}
      </TaskLink>
    ),
  },
  {
    id: "project",
    header: "Project",
    meta: { label: "Project", prefix: true, empty: (i) => !i.project, cell: "order-2 max-w-[12rem] text-xs md:text-sm" } satisfies ColumnMeta,
    cell: ({ row }) => <span title={row.original.item.project} className="block max-w-[12rem] truncate">{row.original.item.project}</span>,
  },
  {
    id: "kind",
    header: "Kind",
    meta: { label: "Kind", cell: "order-3" } satisfies ColumnMeta,
    cell: ({ row }) => <KindIcon kind={row.original.item.kind} />,
  },
  {
    id: "title",
    header: "Title",
    meta: { label: "Title", cell: "order-6 basis-full md:basis-auto" } satisfies ColumnMeta,
    cell: ({ row, table }) => {
      const { item } = row.original;
      const { matches } = table.options.meta as TableMeta;
      const matched = matchLine(matches?.get(item.id));
      // A page can start in the middle of a subtree: the parents are named in a tooltip
      // (and so for assistive technology, which reads `title` as the description).
      const { chains } = table.options.meta as TableMeta;
      const chain = chains.get(item.id) ?? [];
      return (
        <div className="flex items-center gap-1" style={{ paddingLeft: `${row.depth * 1.25}rem` }}>
          {row.getCanExpand() ? (
            // The row itself is the keyboard target (Enter/Space); this button is for the mouse and for screen readers.
            <Button
              variant="ghost"
              size="icon"
              tabIndex={-1}
              className="h-6 w-6 shrink-0"
              aria-label={`${row.getIsExpanded() ? "Collapse" : "Expand"} ${item.id}`}
              onClick={(e) => {
                e.stopPropagation();
                row.toggleExpanded();
              }}
            >
              {row.getIsExpanded() ? <ChevronDown aria-hidden="true" className="h-4 w-4" /> : <ChevronRight aria-hidden="true" className="h-4 w-4" />}
            </Button>
          ) : (
            <span className="inline-block h-6 w-6 shrink-0" aria-hidden="true" />
          )}
          <div className="min-w-0">
            <span
              title={chain.length > 0 ? `In: ${chain.join(" › ")}` : undefined}
              className={cn("break-words", row.getCanExpand() && "font-medium", item.status === "cancelled" && "text-muted-foreground line-through")}
            >
              {item.title}
            </span>
            <AttachmentCount item={item} className="ml-1.5 align-middle" />
            {matched && (
              <p data-testid="search-match" className="mt-0.5 break-words text-xs text-muted-foreground">
                {matched}
              </p>
            )}
          </div>
        </div>
      );
    },
  },
  {
    id: "status",
    header: "Status",
    meta: { label: "Status", cell: "order-4" } satisfies ColumnMeta,
    cell: ({ row, table }) => {
      const { item } = row.original;
      const view = cardView(item);
      const { pings } = table.options.meta as TableMeta;
      return (
        <div className="flex flex-col items-start gap-1">
          <StatusBadge status={item.status} />
          {view.deliveryState && <DeliveryStateMarker state={view.deliveryState} />}
          {view.waitingForAnswer && <WaitingForAnswerMarker />}
          {view.blockedQuestion && <BlockedQuestionMarker />}
          {view.stalled && <StalledNote pingedAt={pings[item.id]} />}
          {view.pausedUntil && <PausedMarker until={view.pausedUntil} />}
          {view.waiting && <WaitingReasonMarker waiting={view.waiting} />}
        </div>
      );
    },
  },
  {
    id: "points",
    header: "Points",
    meta: { label: "Points", cell: "order-5 md:min-w-[9rem]" } satisfies ColumnMeta,
    cell: ({ row }) => <PointsCell item={row.original.item} />,
  },
  {
    id: "rating",
    header: "Rating",
    meta: { label: "Rating", prefix: true, empty: (i) => i.rating == null, cell: "order-6 text-xs md:text-sm tabular-nums" } satisfies ColumnMeta,
    cell: ({ row }) => {
      const { item } = row.original;
      if (item.rating == null) return null;
      const score = Number.isInteger(item.rating) ? item.rating.toFixed(0) : item.rating.toFixed(1);
      return <span>{`${score}/10`}</span>;
    },
  },
  {
    id: "role",
    header: "Role",
    meta: { label: "Role", prefix: true, empty: (i) => !i.assignee_role, cell: "order-7 text-xs md:text-sm" } satisfies ColumnMeta,
    cell: ({ row }) => row.original.item.assignee_role || dash,
  },
  {
    id: "agent",
    header: "Agent",
    meta: { label: "Agent (pinned)", prefix: true, empty: (i) => !i.agent, cell: "order-7 text-xs md:text-sm" } satisfies ColumnMeta,
    cell: ({ row }) => row.original.item.agent ?? dash,
  },
  {
    id: "holder",
    header: "Holder",
    meta: { label: "Holder", prefix: true, empty: (i) => !i.holder, cell: "order-7 text-xs md:text-sm" } satisfies ColumnMeta,
    cell: ({ row }) => row.original.item.holder ?? dash,
  },
  {
    id: "priority",
    header: "Priority",
    meta: { label: "Priority", prefix: true, empty: (i) => isContainer(i), cell: "order-7 text-xs md:text-sm tabular-nums" } satisfies ColumnMeta,
    cell: ({ row }) => {
      const { item } = row.original;
      return item.priority === 0 && item.kind !== "task" && item.kind !== "bug" ? dash : <span className={item.priority === 0 ? "text-muted-foreground" : "font-medium"}>{item.priority}</span>;
    },
  },
  {
    id: "tags",
    header: "Tags",
    meta: { label: "Tags", empty: (i) => i.tags.length === 0, cell: "order-8 basis-full md:basis-auto" } satisfies ColumnMeta,
    cell: ({ row }) =>
      row.original.item.tags.length === 0 ? (
        dash
      ) : (
        <ul className="flex flex-wrap gap-1" aria-label="Tags">
          {row.original.item.tags.map((tag) => (
            <li key={tag} className="rounded-full border bg-secondary px-2 py-0.5 text-xs text-secondary-foreground">
              {tag}
            </li>
          ))}
        </ul>
      ),
  },
];

/** A time that may be missing: relative, with the exact time as the tooltip; a dash when there is none. */
const when = (iso: string | null | undefined) => (iso ? <RelativeTime iso={iso} /> : dash);

// The columns that are off by default (see lib/columns.ts). They use fields that are in the payload.
columns.push(
  {
    id: "branch",
    header: "Branch",
    meta: { label: "Branch", prefix: true, empty: (i) => !i.branch, cell: "order-9 text-xs md:text-sm break-all" } satisfies ColumnMeta,
    cell: ({ row }) => row.original.item.branch ?? dash,
  },
  {
    id: "reviewer",
    header: "Reviewer",
    // who reviews it: the session that holds the review, else the one the review is pinned to, else the role
    meta: { label: "Reviewer", prefix: true, empty: (i) => !(i.reviewer || i.reviewer_agent || i.reviewer_role), cell: "order-9 text-xs md:text-sm" } satisfies ColumnMeta,
    cell: ({ row }) => {
      const { item } = row.original;
      return item.reviewer ?? item.reviewer_agent ?? (item.reviewer_role ? `${item.reviewer_role} (role)` : dash);
    },
  },
  {
    id: "owner",
    header: "Owner",
    // the owner role; an owner inherited from an ancestor says so in the tooltip
    meta: { label: "Owner", prefix: true, empty: (i) => !i.owner_role, cell: "order-9 text-xs md:text-sm" } satisfies ColumnMeta,
    cell: ({ row }) => {
      const { item } = row.original;
      if (!item.owner_role) return dash;
      return <span title={item.owner_from ? `inherited from ${item.owner_from}` : undefined}>{item.owner_role}</span>;
    },
  },
  {
    id: "dependencies",
    header: "Dependencies",
    meta: { label: "Depends on", prefix: true, empty: (i) => i.depends_on.length === 0, cell: "order-9 text-xs md:text-sm" } satisfies ColumnMeta,
    cell: ({ row }) =>
      row.original.item.depends_on.length === 0 ? (
        dash
      ) : (
        <ul className="flex flex-wrap gap-x-2 gap-y-0.5" aria-label="Depends on">
          {row.original.item.depends_on.map((id) => (
            <li key={id}>
              <TaskLink id={id} className="whitespace-nowrap rounded-sm font-mono text-xs underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                {id}
              </TaskLink>
            </li>
          ))}
        </ul>
      ),
  },
  {
    id: "review_rounds",
    header: "Review rounds",
    meta: { label: "Review rounds", prefix: true, empty: (i) => isContainer(i), cell: "order-9 text-xs md:text-sm tabular-nums" } satisfies ColumnMeta,
    cell: ({ row }) => {
      const { item } = row.original;
      if (isContainer(item)) return dash;
      const rounds = item.review_rounds ?? 0;
      return <span className={rounds === 0 ? "text-muted-foreground" : "font-medium"}>{rounds}</span>;
    },
  },
  {
    id: "created",
    header: "Created",
    meta: { label: "Created", prefix: true, empty: (i) => !i.created_at, cell: "order-10 text-xs md:text-sm whitespace-nowrap" } satisfies ColumnMeta,
    cell: ({ row }) => when(row.original.item.created_at),
  },
  {
    id: "updated",
    header: "Updated",
    meta: { label: "Updated", prefix: true, empty: (i) => !i.updated_at, cell: "order-10 text-xs md:text-sm whitespace-nowrap" } satisfies ColumnMeta,
    cell: ({ row }) => when(row.original.item.updated_at),
  },
  {
    id: "first_started",
    header: "First started",
    meta: { label: "First started", prefix: true, empty: (i) => !i.first_started_at, cell: "order-10 text-xs md:text-sm whitespace-nowrap" } satisfies ColumnMeta,
    cell: ({ row }) => when(row.original.item.first_started_at),
  },
  {
    id: "finished",
    header: "Finished",
    meta: { label: "Finished", prefix: true, empty: (i) => !i.finished_at, cell: "order-10 text-xs md:text-sm whitespace-nowrap" } satisfies ColumnMeta,
    cell: ({ row }) => when(row.original.item.finished_at),
  },
  {
    id: "issue",
    header: "Issue",
    // a link to the outside tracker: it opens the issue, not the task
    meta: { label: "Issue", prefix: true, empty: (i) => !i.issue, cell: "order-9 text-xs md:text-sm" } satisfies ColumnMeta,
    cell: ({ row }) => (row.original.item.issue ? <IssueLink item={row.original.item} /> : dash),
  },
  {
    id: "tokens",
    header: "Tokens",
    // output + cache writes + fresh input (cache reads would drown the real work); a container: the sum below it
    meta: {
      label: "Tokens",
      prefix: true,
      // Keep n/a visible on phones when there is segment or partial-cost data to explain in the popup.
      empty: (i) => tokenVolume(i.cost?.total) === null && !(i.cost?.segments.length || i.cost?.uncounted_work || i.cost?.uncounted_review || i.cost?.partial),
      cell: "order-9 text-xs md:text-sm whitespace-nowrap",
    } satisfies ColumnMeta,
    cell: ({ row, table }) => {
      const { sessions, allItems } = table.options.meta as TableMeta;
      const { item } = row.original;
      const segments = taskSegments(item, allItems);
      const unknownRemainder = !!(item.cost?.uncounted_work || item.cost?.uncounted_review) || (!!item.cost?.partial && item.cost.segments.length === 0);
      return <TokensCell item={item} breakdown={providerTokenBreakdown(segments, sessions, unknownRemainder)} />;
    },
  },
);

/** The tokens of an item as one short figure (output + cache writes + fresh input), with the four exact counts in the title; `n/a` while unknown, `at least` while a segment is. */
function TokensCell({ item, breakdown }: { item: Task; breakdown: ReturnType<typeof providerTokenBreakdown> }) {
  const total = item.cost?.total;
  const volume = tokenVolume(total);
  const label = volume === null ? "Tokens not available" : `Tokens ${item.cost?.partial ? "at least " : ""}${formatTokens(volume)}`;
  if (volume === null || !total) {
    return (
      <TokenBreakdownTooltip breakdown={breakdown} accessibleName={label}>
        <span data-testid="tokens">
          <NotAvailable />
        </span>
      </TokenBreakdownTooltip>
    );
  }
  const exact = (v: number | null) => (v === null ? "n/a" : exactTokens(v));
  const title = `Output ${exact(total.output)} · Input ${exact(total.input)} · Cache writes ${exact(total.cache_write)} · Cache reads ${exact(total.cache_read)}`;
  const partial = !!item.cost?.partial;
  return (
    <TokenBreakdownTooltip breakdown={breakdown} accessibleName={label}>
      <span data-testid="tokens" title={title} className="tabular-nums">
        {partial && <span aria-hidden="true">≥ </span>}
        {formatTokens(volume)}
        {partial && <span className="sr-only"> (at least)</span>}
      </span>
    </TokenBreakdownTooltip>
  );
}

const metaOf = (c: { columnDef: { meta?: unknown } }) => c.columnDef.meta as ColumnMeta;

/** The arrow of a sortable header: up or down for the sorted column, a faint double arrow for the others. An icon only: the state is in `aria-sort`. */
function SortArrow({ dir }: { dir: Direction | null }) {
  const Icon = dir === "asc" ? ArrowUp : dir === "desc" ? ArrowDown : ArrowUpDown;
  return <Icon aria-hidden="true" data-direction={dir ?? "none"} className={cn("h-3.5 w-3.5 shrink-0", dir === null && "opacity-40")} />;
}

/** Space and Enter on the row itself (not on a link or button inside it) toggle it. */
function onRowKey(e: KeyboardEvent<HTMLTableRowElement>, row: Row<TreeNode>) {
  if (e.target !== e.currentTarget || !row.getCanExpand()) return;
  if (e.key === "Enter" || e.key === " ") {
    e.preventDefault();
    row.toggleExpanded();
  }
}

/**
 * The tree as a table (TanStack Table with expandable rows). Which rows the person collapsed is
 * kept here by item id, outside the data, so a refresh keeps them; rows that are new are open.
 * Below 768px the rows become a stacked list (see the cell classes).
 */
export function BacklogTable({ roots, total, pings = {}, matches = null }: { roots: TreeNode[]; total: number; pings?: Record<string, string>; matches?: ReadonlyMap<string, SearchHit> | null }) {
  const [overrides, setOverrides] = useState<Record<string, boolean>>({});
  const parents = useMemo(() => parentIds(roots), [roots]);
  const expanded = useMemo(() => Object.fromEntries(parents.map((id) => [id, overrides[id] ?? true])), [parents, overrides]);
  const chains = useMemo(() => {
    const map = new Map<string, string[]>();
    const walk = (nodes: TreeNode[], above: string[]) => {
      for (const n of nodes) {
        map.set(n.item.id, above);
        walk(n.children, [...above, `${n.item.id} ${n.item.title}`]);
      }
    };
    walk(roots, []);
    return map;
  }, [roots]);
  const sessionsQuery = useQuery({ queryKey: ["sessions"], queryFn: ({ signal }) => fetchSessions(signal) });
  const allItems = useMemo(() => flattenTree(roots).map((node) => node.item), [roots]);

  // Paging: the page and the size are in the URL. The rows that count are the visible ones (an
  // open parent's children, not a closed one's), so a page can start or end inside a subtree.
  const { params, setParams } = useFilters();
  const { visible, toggle, reset } = useColumns(params.get("project") === null || params.get("project") === "");
  const columnVisibility = useMemo(() => Object.fromEntries(COLUMN_OPTIONS.map((c) => [c.id, visible.has(c.id)])), [visible]);

  // Sorting: in the URL. By default it orders the siblings under each parent (the tree stays a
  // tree); the flat list sorts all rows together. A sort by a column that is not shown is no sort.
  const parsedSort = parseSort(params.get("sort"), params.get("dir"), params.get("flat"));
  const sort: SortState | null = parsedSort && visible.has(parsedSort.column) ? parsedSort : null;
  const data = useMemo(() => {
    if (!sort) return roots;
    return sortTree(sort.flat ? flattenTree(roots) : roots, sort.column, sort.dir);
  }, [roots, sort?.column, sort?.dir, sort?.flat]); // eslint-disable-line react-hooks/exhaustive-deps
  const [announcement, setAnnouncement] = useState("");
  const labelOf = (id: string) => COLUMN_OPTIONS.find((c) => c.id === id)?.label ?? id;
  /** Write a sort; every change of the sort starts again at page 1. */
  const applySort = (next: SortState | null, message: string) => {
    setParams({ ...sortParams(next), page: null });
    setAnnouncement(message);
  };

  const size = parsePageSize(params.get("size"));
  const rowTotal = useMemo(() => visibleRowCount(data, expanded), [data, expanded]);
  const pages = pageCount(rowTotal, size);
  const page = clampPage(parsePage(params.get("page")), pages); // a page that is gone: the nearest one
  const range = pageRange(page, size, rowTotal);
  // An invalid or out-of-range value is replaced in the address by what is shown (no history entry).
  const wanted = { ...pagingParams(page, size), ...sortParams(sort) };
  useEffect(() => {
    if (Object.entries(wanted).some(([key, value]) => params.get(key) !== value)) setParams(wanted, true);
  }, [params, wanted.page, wanted.size, wanted.sort, wanted.dir, wanted.flat, setParams]); // eslint-disable-line react-hooks/exhaustive-deps

  const table = useReactTable<TreeNode>({
    data,
    columns,
    state: { expanded, columnVisibility, pagination: { pageIndex: page - 1, pageSize: size } },
    autoResetPageIndex: false,
    meta: { pings, matches, chains, sessions: sessionsQuery.data ?? [], allItems } satisfies TableMeta,
    onExpandedChange: (updater) => {
      // TanStack drops a collapsed row from the map, so record every current parent explicitly:
      // a row that is not in the map is collapsed; parents that appear later are open by default.
      const next: ExpandedState = typeof updater === "function" ? updater(expanded) : updater;
      setOverrides(Object.fromEntries(parents.map((id) => [id, next === true || !!next[id]])));
    },
    getSubRows: (node) => node.children,
    getRowId: (node) => node.item.id,
    getCoreRowModel: getCoreRowModel(),
    getExpandedRowModel: getExpandedRowModel(),
    getPaginationRowModel: getPaginationRowModel(),
  });

  const setAll = (open: boolean) => setOverrides(Object.fromEntries(parents.map((id) => [id, open])));
  const go = (next: number) => setParams(pagingParams(clampPage(next, pages), size));
  const changeSize = (next: number) => setParams(pagingParams(pageForRow(range.from, next), next)); // the first row on the page stays in view
  const clickHeader = (id: string) => {
    const next = nextSort(sort, id);
    applySort(next, announceSort(next, labelOf(id)));
  };
  const toggleFlat = () => {
    if (!sort) return;
    const next = { ...sort, flat: !sort.flat };
    applySort(next, next.flat ? "Showing a flat list" : "Showing the tree");
  };
  const chooseSort = (value: string) => {
    if (!value) return applySort(null, announceSort(null, ""));
    const [column, dir] = value.split(":");
    const next: SortState = { column, dir: dir as Direction, flat: sort?.flat ?? false };
    applySort(next, announceSort(next, labelOf(column)));
  };
  const ariaSort = (id: string) => (sort?.column !== id ? "none" : sort.dir === "asc" ? "ascending" : "descending");

  return (
    <section aria-label="Backlog">
      {/* what the sort did, said politely */}
      <p data-testid="sort-status" aria-live="polite" className="sr-only">
        {announcement}
      </p>
      <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
        <p className="text-sm text-muted-foreground" aria-live="polite">{`Showing ${table.getCoreRowModel().flatRows.length} of ${total} items`}</p>
        <div className="flex flex-wrap items-center gap-2">
          {/* the stacked layout of a phone has no header to click: the same choices as a select */}
          <label className="flex items-center gap-2 text-sm md:hidden">
            <span className="text-muted-foreground">Sort by</span>
            <Select value={sort ? `${sort.column}:${sort.dir}` : ""} onChange={(e) => chooseSort(e.target.value)} className="h-8 w-auto py-0 text-sm">
              <option value="">Default order</option>
              {COLUMN_OPTIONS.filter((c) => visible.has(c.id)).flatMap((c) => [
                <option key={`${c.id}:asc`} value={`${c.id}:asc`}>{`${c.label}, ascending`}</option>,
                <option key={`${c.id}:desc`} value={`${c.id}:desc`}>{`${c.label}, descending`}</option>,
              ])}
            </Select>
          </label>
          {sort && (
            <label className="flex h-8 items-center gap-2 text-sm">
              <input type="checkbox" checked={sort.flat} onChange={toggleFlat} className="h-4 w-4 rounded border-input accent-[hsl(var(--primary))]" />
              Flat list
            </label>
          )}
          {parents.length > 0 && !sort?.flat && (
            <>
              <Button variant="outline" size="sm" onClick={() => setAll(true)}>
                Expand all
              </Button>
              <Button variant="outline" size="sm" onClick={() => setAll(false)}>
                Collapse all
              </Button>
            </>
          )}
          <ColumnsMenu visible={visible} onToggle={toggle} onReset={reset} />
        </div>
      </div>

      <div className="overflow-x-auto rounded-lg border bg-card">
        <table role="treegrid" aria-label="Backlog" aria-rowcount={rowTotal} className="block w-full text-left text-sm md:table">
          <thead className="hidden border-b bg-muted/50 text-xs uppercase tracking-wide text-muted-foreground md:table-header-group">
            {table.getHeaderGroups().map((group) => (
              <tr key={group.id}>
                {group.headers.map((header) => (
                  <th key={header.id} scope="col" aria-sort={ariaSort(header.column.id)} className="px-3 py-2 font-medium">
                    <button
                      type="button"
                      onClick={() => clickHeader(header.column.id)}
                      className="inline-flex items-center gap-1 rounded-sm uppercase tracking-wide hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      {String(header.column.columnDef.header)}
                      <SortArrow dir={sort?.column === header.column.id ? sort.dir : null} />
                    </button>
                  </th>
                ))}
              </tr>
            ))}
          </thead>
          <tbody className="block md:table-row-group">
            {table.getRowModel().rows.map((row) => {
              const canExpand = row.getCanExpand();
              return (
                <tr
                  key={row.id}
                  aria-level={row.depth + 1}
                  data-cancelled={row.original.item.status === "cancelled" ? "true" : undefined}
                  aria-expanded={canExpand ? row.getIsExpanded() : undefined}
                  tabIndex={canExpand ? 0 : undefined}
                  onKeyDown={(e) => onRowKey(e, row)}
                  className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b px-3 py-2 last:border-b-0 hover:bg-accent/40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring md:table-row md:p-0"
                >
                  {row.getVisibleCells().map((cell) => {
                    const meta = metaOf(cell.column);
                    return (
                      <td
                        key={cell.id}
                        data-label={`${meta.label}:`}
                        className={cn(
                          "md:table-cell md:px-3 md:py-2 md:align-middle",
                          meta.cell,
                          meta.prefix && "before:mr-1 before:text-muted-foreground before:content-[attr(data-label)] md:before:content-none",
                          meta.empty?.(row.original.item) && "max-md:hidden",
                        )}
                      >
                        {flexRender(cell.column.columnDef.cell, cell.getContext())}
                      </td>
                    );
                  })}
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>

      <nav aria-label="Backlog pages" className="mt-2 flex flex-wrap items-center justify-between gap-x-4 gap-y-2 text-sm">
        <div className="flex items-center gap-2">
          <label htmlFor="backlog-page-size" className="text-muted-foreground">
            Rows per page
          </label>
          <Select id="backlog-page-size" value={size} onChange={(e) => changeSize(Number(e.target.value))} className="h-8 w-auto py-0 text-sm">
            {PAGE_SIZES.map((n) => (
              <option key={n} value={n}>
                {n}
              </option>
            ))}
          </Select>
        </div>
        {/* said politely when it changes: "Rows 51 to 100 of 230" */}
        <p data-testid="row-count" aria-live="polite" className="tabular-nums text-muted-foreground">{`Rows ${range.from} to ${range.to} of ${rowTotal}`}</p>
        {pages > 1 && (
          <div className="flex items-center gap-1">
            <Button variant="outline" size="icon" className="h-8 w-8" aria-label="First page" disabled={page === 1} onClick={() => go(1)}>
              <ChevronsLeft aria-hidden="true" className="h-4 w-4" />
            </Button>
            <Button variant="outline" size="icon" className="h-8 w-8" aria-label="Previous page" disabled={page === 1} onClick={() => go(page - 1)}>
              <ChevronLeft aria-hidden="true" className="h-4 w-4" />
            </Button>
            <span className="px-2 tabular-nums">{`Page ${page} of ${pages}`}</span>
            <Button variant="outline" size="icon" className="h-8 w-8" aria-label="Next page" disabled={page === pages} onClick={() => go(page + 1)}>
              <ChevronRight aria-hidden="true" className="h-4 w-4" />
            </Button>
            <Button variant="outline" size="icon" className="h-8 w-8" aria-label="Last page" disabled={page === pages} onClick={() => go(pages)}>
              <ChevronsRight aria-hidden="true" className="h-4 w-4" />
            </Button>
          </div>
        )}
      </nav>
    </section>
  );
}
