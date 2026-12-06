import {
  Children,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { AnimatePresence, motion } from "framer-motion";
import { ArrowDownWideNarrow, Check, ChevronDown, ListX } from "lucide-react";
import { JellyGlassButton } from "./components/JellyGlassButton";

const options = {recent: "Recent activity", newest: "Newest first", oldest: "Oldest first", name: "Name (A–Z)", size: "Largest first"};
export type QueueSort = keyof typeof options;
export function readQueueSort(): QueueSort {
  try {
    const value = localStorage.getItem("swiftfetch.queue-sort");
    if (value && Object.hasOwn(options, value)) return value as QueueSort;
  } catch { /* defaults also work with storage disabled */ }
  return "recent";
}

function QueueSortMenu({ sort, onSort }: { sort: QueueSort; onSort: (sort: QueueSort) => void }) {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const keys = Object.keys(options) as QueueSort[];

  useEffect(() => {
    if (!open) return;
    menu.current?.querySelector<HTMLButtonElement>('[aria-checked="true"]')?.focus();
    const dismiss = (e: PointerEvent) => {
      if (!root.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", dismiss);
    return () => document.removeEventListener("pointerdown", dismiss);
  }, [open]);

  function close() {
    setOpen(false);
    trigger.current?.focus();
  }

  return <div ref={root} className="queue-sort" onBlur={e => {
    if (!e.currentTarget.contains(e.relatedTarget)) setOpen(false);
  }}>
    <JellyGlassButton ref={trigger} aria-label={`Sort queue by: ${options[sort]}`} aria-haspopup="menu" aria-expanded={open}
      onClick={() => setOpen(!open)} onKeyDown={e => {
        if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); setOpen(true); }
      }}>
      <ArrowDownWideNarrow size={14}/>{options[sort]}<ChevronDown size={12}/>
    </JellyGlassButton>
    {open && <div ref={menu} role="menu" aria-label="Sort queue by" className="queue-sort-menu" onKeyDown={e => {
      const buttons = Array.from(e.currentTarget.querySelectorAll("button"));
      const i = buttons.indexOf(document.activeElement as HTMLButtonElement);
      if (e.key === "Escape") { e.preventDefault(); close(); return; }
      const n = e.key === "ArrowDown" ? i + 1 : e.key === "ArrowUp" ? i - 1 :
        e.key === "Home" ? 0 : e.key === "End" ? buttons.length - 1 : null;
      if (n !== null) { e.preventDefault(); buttons[(n + buttons.length) % buttons.length].focus(); }
    }}>
      {keys.map(key => <button key={key} role="menuitemradio" aria-checked={sort === key} tabIndex={-1}
        onClick={() => { onSort(key); close(); }}>
        <span>{options[key]}</span>{sort === key && <Check size={14}/>}
      </button>)}
    </div>}
  </div>;
}

export function QueuePages({
  ids,
  children,
  empty,
  filter,
  onClear,
  sort, onSort,
  clearDisabled,
  settingsSlot,
  collapsedMax,
}: {
  ids: number[];
  children: ReactNode;
  empty: ReactNode;
  filter: string;
  onClear: () => void;
  sort: QueueSort;
  onSort: (order: QueueSort) => void;
  clearDisabled: boolean;
  settingsSlot?: ReactNode;
  expanded?: number | null;
  collapsedMax?: number;
}) {
  const [showAll, setShowAll] = useState(false);
  const [compactHeight, setCompactHeight] = useState(() =>
    typeof window !== "undefined" ? window.matchMedia("(max-height: 650px)").matches : false,
  );
  const items = Children.toArray(children);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const mq = window.matchMedia("(max-height: 650px)");
    const sync = () => setCompactHeight(mq.matches);
    mq.addEventListener("change", sync);
    return () => mq.removeEventListener("change", sync);
  }, []);

  useEffect(() => {
    setShowAll(false);
  }, [filter]);

  const collapsedLimit = collapsedMax ?? (compactHeight ? 3 : 4);
  const hasMore = ids.length > collapsedLimit;
  const visibleCount = hasMore && !showAll ? collapsedLimit : ids.length;
  const displayed = items.slice(0, visibleCount);
  const hiddenCount = Math.max(0, ids.length - collapsedLimit);

  return (
    <>
      <div className="listtitle">
        <h2>
          Queue <code>{String(ids.length).padStart(2, "0")}</code>
        </h2>
        <div className="queue-header-actions">
        <QueueSortMenu sort={sort} onSort={onSort} />
        {settingsSlot}
        <JellyGlassButton type="button" disabled={clearDisabled} onClick={onClear}>
          <ListX size={14} aria-hidden="true" /> Clear all
        </JellyGlassButton>
        </div>
      </div>
      <div
        className="fit-queue"
        data-collapsed={!showAll && hasMore ? "true" : undefined}
      >
        <AnimatePresence initial={false}>
          {displayed.map((item, i) => (
            <motion.div
              key={ids[i]}
              layout="position"
              initial={{ opacity: 0, y: -10, scale: 0.985 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              exit={{ opacity: 0, y: -8, scale: 0.975 }}
              transition={{ type: "spring", stiffness: 360, damping: 29 }}
              className="queue-entry"
            >
              {item}
            </motion.div>
          ))}
        </AnimatePresence>
        {!ids.length && empty}
        {hasMore && (
          <div className="show-more-wrap">
            <JellyGlassButton
              type="button"
              className="show-more-pill"
              aria-expanded={showAll}
              onClick={() => setShowAll((v) => !v)}
            >
              <span>{showAll ? "Show less" : `Show more (${hiddenCount})`}</span>
              <motion.span
                className="show-more-chevron"
                animate={{ rotate: showAll ? 180 : 0 }}
                transition={{ type: "spring", stiffness: 380, damping: 26 }}
              >
                <ChevronDown size={13} />
              </motion.span>
            </JellyGlassButton>
          </div>
        )}
      </div>
    </>
  );
}
