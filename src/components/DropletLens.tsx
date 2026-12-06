import { motion } from "framer-motion";

const DROPLET_SPRING = {
  type: "spring",
  stiffness: 360,
  damping: 22,
  mass: 0.85,
} as const;

/**
 * Floating crystal magnifying droplet lens shared via Framer Motion layoutId
 * across segmented tabs, sidebar filters, speed presets, and wave pickers.
 */
export function DropletLens({
  layoutId,
  className = "",
}: {
  layoutId: string;
  className?: string;
}) {
  return (
    <motion.span
      layoutId={layoutId}
      aria-hidden="true"
      className={
        "droplet-lens lg-refract-droplet" + (className ? " " + className : "")
      }
      initial={false}
      whileHover={{ scale: 1.015 }}
      transition={DROPLET_SPRING}
    />
  );
}

export interface DropletTabItem<T extends string = string> {
  id: T;
  label: string;
}

/**
 * Unified Liquid Glass segmented control where an elevated magnifying droplet
 * glides elastically between tabs with prismatic rim dispersion.
 */
export function DropletTabs<T extends string>({
  items,
  active,
  onChange,
  layoutId,
  ariaLabel,
  className = "",
}: {
  items: readonly DropletTabItem<T>[];
  active: T;
  onChange: (id: T) => void;
  layoutId: string;
  ariaLabel?: string;
  className?: string;
}) {
  return (
    <div
      role="tablist"
      aria-label={ariaLabel}
      className={
        "droplet-tabs droplet-group lg-refract-pill" +
        (className ? " " + className : "")
      }
    >
      {items.map((item) => {
        const selected = item.id === active;
        return (
          <button
            key={item.id}
            type="button"
            role="tab"
            aria-selected={selected}
            className={"droplet-tab-btn" + (selected ? " is-selected" : "")}
            onClick={() => onChange(item.id)}
          >
            {selected && <DropletLens layoutId={layoutId} />}
            <span>{item.label}</span>
          </button>
        );
      })}
    </div>
  );
}
