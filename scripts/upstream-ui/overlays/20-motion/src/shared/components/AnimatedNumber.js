"use client";

// Adapted from https://beui.dev/components/motion/number.
import { animate, useReducedMotion } from "motion/react";
import { useEffect, useRef, useState } from "react";

export default function AnimatedNumber({ value, format }) {
  const target = Number.isFinite(value) ? value : 0;
  const [display, setDisplay] = useState(target);
  const current = useRef(target);
  const reduceMotion = useReducedMotion();

  useEffect(() => {
    if (reduceMotion) {
      current.current = target;
      setDisplay(target);
      return;
    }
    const controls = animate(current.current, target, {
      duration: 0.6,
      ease: [0.16, 1, 0.3, 1],
      onUpdate: (next) => {
        current.current = next;
        setDisplay(next);
      },
    });
    return () => controls.stop();
  }, [target, reduceMotion]);

  return <span className="tabular-nums" aria-label={format(target)}>{format(reduceMotion ? target : display)}</span>;
}
