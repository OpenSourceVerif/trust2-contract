import React, { useState } from "react";

interface TooltipProps {
  label: string;
  children: React.ReactElement;
}

export default function Tooltip({ label, children }: TooltipProps) {
  const [coords, setCoords] = useState<{ x: number; y: number } | null>(null);

  if (!label) return children;

  return (
    <>
      {React.cloneElement(children, {
        onPointerEnter: (e: React.PointerEvent) => {
          if (e.pointerType === "mouse") {
            setCoords({ x: e.clientX + 12, y: e.clientY + 14 });
          }
        },
        onPointerMove: (e: React.PointerEvent) => {
          if (e.pointerType === "mouse" && coords) {
            setCoords({
              x: Math.min(window.innerWidth - 350, e.clientX + 12),
              y: Math.min(window.innerHeight - 60, e.clientY + 14),
            });
          }
        },
        onPointerLeave: () => setCoords(null),
      })}
      {coords && (
        <div className="custom-tooltip" style={{ left: coords.x, top: coords.y }}>
          {label}
        </div>
      )}
    </>
  );
}
