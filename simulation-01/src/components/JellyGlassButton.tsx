import {
  forwardRef,
  useRef,
  useState,
  type ButtonHTMLAttributes,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from "react";
import {
  AnimatePresence,
  motion,
  useMotionValue,
  useReducedMotion,
  useSpring,
  useTransform,
} from "framer-motion";

export type JellyVariant = "clear" | "primary" | "circle";
export type JellyRefract = "pill" | "circle" | "none";

export interface JellyGlassButtonProps
  extends Omit<
    ButtonHTMLAttributes<HTMLButtonElement>,
    | "onAnimationStart"
    | "onDragStart"
    | "onDragEnd"
    | "onDrag"
    | "style"
  > {
  variant?: JellyVariant;
  refract?: JellyRefract;
  children: ReactNode;
}

const JELLY_SPRING = { stiffness: 420, damping: 18, mass: 0.7 } as const;

/**
 * Tactile iOS 26 "Transparent Jelly" capsule / circular button with
 * volume-preserving squash-and-stretch compression, pointer micro-pull
 * elasticity, directional specular rim sheen, and release caustic flash.
 */
export const JellyGlassButton = forwardRef<
  HTMLButtonElement,
  JellyGlassButtonProps
>(function JellyGlassButton(
  {
    variant = "clear",
    refract,
    className = "",
    children,
    disabled,
    type = "button",
    onClick,
    onPointerDown,
    onPointerMove,
    onPointerUp,
    onPointerCancel,
    onPointerLeave,
    ...rest
  },
  forwardedRef,
) {
  const reduced = useReducedMotion();
  const localRef = useRef<HTMLButtonElement | null>(null);
  const [hovered, setHovered] = useState(false);
  const [pressed, setPressed] = useState(false);
  const [flashId, setFlashId] = useState(0);

  const springX = useSpring(0, JELLY_SPRING);
  const springY = useSpring(0, JELLY_SPRING);
  const springScaleX = useSpring(1, JELLY_SPRING);
  const springScaleY = useSpring(1, JELLY_SPRING);

  const spotX = useMotionValue(50);
  const spotY = useMotionValue(30);
  const spotAlpha = useSpring(0, { stiffness: 320, damping: 24 });

  const specularBackground = useTransform([spotX, spotY], ([sx, sy]) => {
    return `radial-gradient(circle at ${Number(sx).toFixed(1)}% ${Number(sy).toFixed(1)}%, rgba(255,255,255,0.72) 0%, rgba(255,255,255,0.22) 32%, rgba(255,255,255,0) 68%)`;
  });

  const resolvedRefract =
    refract ?? (variant === "circle" ? "circle" : "pill");

  function setRefs(el: HTMLButtonElement | null) {
    localRef.current = el;
    if (typeof forwardedRef === "function") forwardedRef(el);
    else if (forwardedRef) forwardedRef.current = el;
  }

  function updatePhysics(
    clientX: number,
    clientY: number,
    isPressed: boolean,
    isHovered: boolean,
  ) {
    const el = localRef.current;
    if (!el || disabled || reduced) return;
    const rect = el.getBoundingClientRect();
    if (!rect.width || !rect.height) return;

    const u = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
    const v = Math.max(0, Math.min(1, (clientY - rect.top) / rect.height));
    const nx = u * 2 - 1; // -1..1
    const ny = v * 2 - 1; // -1..1

    spotX.set(u * 100);
    spotY.set(v * 100);

    if (isPressed) {
      // Volume-preserving squash & stretch + pointer pull (4%-8% directional elasticity)
      springX.set(nx * 5.2);
      springY.set(ny * 4.2);
      springScaleX.set(1.08 + Math.abs(nx) * 0.045 - Math.abs(ny) * 0.015);
      springScaleY.set(0.90 + Math.abs(ny) * 0.04 - Math.abs(nx) * 0.01);
      spotAlpha.set(0.92);
    } else if (isHovered) {
      springX.set(nx * 2.8);
      springY.set(ny * 2.1);
      springScaleX.set(1.03 + Math.abs(nx) * 0.025);
      springScaleY.set(1.03 + Math.abs(ny) * 0.025);
      spotAlpha.set(0.66);
    }
  }

  function resetPhysics() {
    setHovered(false);
    setPressed(false);
    springX.set(0);
    springY.set(0);
    springScaleX.set(1);
    springScaleY.set(1);
    spotAlpha.set(0);
  }

  const refractClass =
    resolvedRefract === "circle"
      ? " lg-refract-circle"
      : resolvedRefract === "pill"
        ? " lg-refract-pill"
        : "";

  const variantClass =
    variant === "primary"
      ? " is-primary"
      : variant === "circle"
        ? " is-circle"
        : "";

  return (
    <motion.button
      ref={setRefs}
      type={type}
      disabled={disabled}
      data-jelly="true"
      className={
        "jelly-glass-btn" +
        variantClass +
        refractClass +
        (className ? " " + className : "")
      }
      style={
        reduced
          ? undefined
          : {
              x: springX,
              y: springY,
              scaleX: springScaleX,
              scaleY: springScaleY,
            }
      }
      onPointerEnter={(e) => {
        if (!disabled) {
          setHovered(true);
          updatePhysics(e.clientX, e.clientY, pressed, true);
        }
      }}
      onPointerMove={(e: ReactPointerEvent<HTMLButtonElement>) => {
        onPointerMove?.(e);
        if (!disabled && (hovered || pressed)) {
          updatePhysics(e.clientX, e.clientY, pressed, true);
        }
      }}
      onPointerDown={(e: ReactPointerEvent<HTMLButtonElement>) => {
        onPointerDown?.(e);
        if (!disabled) {
          setPressed(true);
          setHovered(true);
          updatePhysics(e.clientX, e.clientY, true, true);
        }
      }}
      onPointerUp={(e: ReactPointerEvent<HTMLButtonElement>) => {
        onPointerUp?.(e);
        if (!disabled && pressed) {
          setPressed(false);
          setFlashId((k) => k + 1);
          if (hovered) updatePhysics(e.clientX, e.clientY, false, true);
          else resetPhysics();
        }
      }}
      onPointerCancel={(e: ReactPointerEvent<HTMLButtonElement>) => {
        onPointerCancel?.(e);
        resetPhysics();
      }}
      onPointerLeave={(e: ReactPointerEvent<HTMLButtonElement>) => {
        onPointerLeave?.(e);
        resetPhysics();
      }}
      onClick={onClick}
      {...rest}
    >
      <motion.span
        aria-hidden="true"
        className="jelly-glass-specular"
        style={{
          background: specularBackground,
          opacity: disabled || reduced ? 0 : spotAlpha,
        }}
      />
      <AnimatePresence>
        {flashId > 0 && !reduced && (
          <motion.span
            key={flashId}
            aria-hidden="true"
            className="jelly-glass-flash"
            initial={{ opacity: 0.9, scale: 0.93 }}
            animate={{ opacity: 0, scale: 1.04 }}
            exit={{ opacity: 0 }}
            transition={{ duration: 0.36, ease: "easeOut" }}
          />
        )}
      </AnimatePresence>
      <span className="jelly-glass-btn-content">{children}</span>
    </motion.button>
  );
});
