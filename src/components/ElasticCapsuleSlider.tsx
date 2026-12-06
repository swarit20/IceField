import {
  useEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { motion, useReducedMotion, useSpring } from "framer-motion";

const SNAP_SPRING = { stiffness: 460, damping: 20, mass: 0.65 } as const;

export interface ElasticCapsuleSliderProps {
  label: string;
  valueText: string;
  min: number;
  max: number;
  step?: number;
  value: number;
  ariaLabel?: string;
  disabled?: boolean;
  onPreview?: (val: number) => void;
  onCommit: (val: number) => void;
}

/**
 * Apple iOS 26 Control Center capsule slider featuring a glowing liquid fill
 * interior and rubber-band overscroll stretching past 0% or 100% bounds.
 */
export function ElasticCapsuleSlider({
  label,
  valueText,
  min,
  max,
  step = 0.5,
  value,
  ariaLabel,
  disabled = false,
  onPreview,
  onCommit,
}: ElasticCapsuleSliderProps) {
  const reduced = useReducedMotion();
  const trackRef = useRef<HTMLDivElement>(null);
  const [dragging, setDragging] = useState(false);
  const [draftValue, setDraftValue] = useState(value);

  useEffect(() => {
    if (!dragging) setDraftValue(value);
  }, [value, dragging]);

  const springShiftX = useSpring(0, SNAP_SPRING);
  const springScaleX = useSpring(1, SNAP_SPRING);
  const springScaleY = useSpring(1, SNAP_SPRING);

  const shownValue = dragging ? draftValue : value;
  const span = Math.max(0.0001, max - min);
  const fillPct = Math.max(
    4,
    Math.min(100, ((shownValue - min) / span) * 100),
  );

  function snapStep(raw: number) {
    const clamped = Math.max(min, Math.min(max, raw));
    return Math.round(clamped / step) * step;
  }

  function applyPointer(clientX: number): number {
    const el = trackRef.current;
    if (!el) return shownValue;
    const rect = el.getBoundingClientRect();
    const rawRatio = (clientX - rect.left) / Math.max(1, rect.width);

    // Rubber-band overscroll deformation past 0% / 100%
    if (!reduced) {
      if (rawRatio < 0) {
        const pull = Math.min(0.24, Math.abs(rawRatio) * 0.45);
        springShiftX.set(-pull * 28);
        springScaleX.set(1 + pull * 0.34);
        springScaleY.set(1 - pull * 0.14);
      } else if (rawRatio > 1) {
        const pull = Math.min(0.24, (rawRatio - 1) * 0.45);
        springShiftX.set(pull * 28);
        springScaleX.set(1 + pull * 0.34);
        springScaleY.set(1 - pull * 0.14);
      } else {
        springShiftX.set(0);
        springScaleX.set(1.015);
        springScaleY.set(0.985);
      }
    }

    const next = snapStep(min + Math.max(0, Math.min(1, rawRatio)) * span);
    setDraftValue(next);
    onPreview?.(next);
    return next;
  }

  function releaseSpring(finalVal?: number) {
    setDragging(false);
    springShiftX.set(0);
    springScaleX.set(1);
    springScaleY.set(1);
    if (finalVal !== undefined) onCommit(finalVal);
  }

  return (
    <div className="elastic-slider-wrap">
      <div className="elastic-slider-head">
        <span>{label}</span>
        <strong>{valueText}</strong>
      </div>
      <motion.div
        ref={trackRef}
        role="slider"
        tabIndex={disabled ? -1 : 0}
        aria-label={ariaLabel || label}
        aria-valuemin={min}
        aria-valuemax={max}
        aria-valuenow={Number(shownValue.toFixed(2))}
        aria-valuetext={valueText}
        aria-disabled={disabled}
        className="elastic-capsule-track lg-refract-pill"
        style={
          reduced
            ? undefined
            : {
                x: springShiftX,
                scaleX: springScaleX,
                scaleY: springScaleY,
              }
        }
        onPointerDown={(e: ReactPointerEvent<HTMLDivElement>) => {
          if (disabled) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          setDragging(true);
          applyPointer(e.clientX);
        }}
        onPointerMove={(e: ReactPointerEvent<HTMLDivElement>) => {
          if (!dragging || disabled) return;
          applyPointer(e.clientX);
        }}
        onPointerUp={(e: ReactPointerEvent<HTMLDivElement>) => {
          if (!dragging || disabled) return;
          const finalVal = applyPointer(e.clientX);
          releaseSpring(finalVal);
        }}
        onPointerCancel={() => {
          if (dragging) releaseSpring();
        }}
        onKeyDown={(e) => {
          if (disabled) return;
          if (e.key === "ArrowRight" || e.key === "ArrowUp") {
            e.preventDefault();
            const next = snapStep(shownValue + step);
            setDraftValue(next);
            onCommit(next);
          } else if (e.key === "ArrowLeft" || e.key === "ArrowDown") {
            e.preventDefault();
            const next = snapStep(shownValue - step);
            setDraftValue(next);
            onCommit(next);
          }
        }}
      >
        <motion.div
          className="elastic-capsule-fill"
          initial={false}
          animate={{ width: `${fillPct}%` }}
          transition={{ type: "spring", stiffness: 320, damping: 28 }}
        />
        <div className="elastic-capsule-label">
          <span>{min}</span>
          <span>{max}</span>
        </div>
      </motion.div>
    </div>
  );
}
