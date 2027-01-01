import { useCallback, useEffect, useRef, useState } from "react";

function rgbToHsv([r, g, b]: [number, number, number]): [number, number, number] {
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const d = max - min;
  let h = 0;
  if (d !== 0) {
    if (max === r) h = ((g - b) / d) % 6;
    else if (max === g) h = (b - r) / d + 2;
    else h = (r - g) / d + 4;
    h *= 60;
    if (h < 0) h += 360;
  }
  const s = max === 0 ? 0 : d / max;
  return [h, s, max];
}

function hsvToRgb([h, s, v]: [number, number, number]): [number, number, number] {
  const c = v * s;
  const x = c * (1 - Math.abs(((h / 60) % 2) - 1));
  const m = v - c;
  let r = 0;
  let g = 0;
  let b = 0;
  if (h < 60) [r, g, b] = [c, x, 0];
  else if (h < 120) [r, g, b] = [x, c, 0];
  else if (h < 180) [r, g, b] = [0, c, x];
  else if (h < 240) [r, g, b] = [0, x, c];
  else if (h < 300) [r, g, b] = [x, 0, c];
  else [r, g, b] = [c, 0, x];
  return [r + m, g + m, b + m];
}

function rgbToHex([r, g, b]: [number, number, number]): string {
  const ch = (v: number) =>
    Math.round(Math.max(0, Math.min(1, v)) * 255)
      .toString(16)
      .padStart(2, "0");
  return `#${ch(r)}${ch(g)}${ch(b)}`.toUpperCase();
}

function parseHex(hex: string): [number, number, number] | null {
  const clean = hex.trim().replace(/^#/, "");
  if (!/^[0-9a-fA-F]{6}$/.test(clean)) return null;
  return [
    parseInt(clean.slice(0, 2), 16) / 255,
    parseInt(clean.slice(2, 4), 16) / 255,
    parseInt(clean.slice(4, 6), 16) / 255,
  ];
}

interface ColorPickerProps {
  label: string;
  value: [number, number, number];
  onChange: (rgb: [number, number, number]) => void;
}

/**
 * 100% custom Liquid Glass Color Picker:
 * - Interactive 2D Saturation/Brightness area
 * - Smooth Hue slider bar
 * - Monochrome Hex input
 * Zero native HTML `<input type="color">`.
 */
export function ColorPicker({ label, value, onChange }: ColorPickerProps) {
  const [hsv, setHsv] = useState<[number, number, number]>(() => rgbToHsv(value));
  const [hexDraft, setHexDraft] = useState(() => rgbToHex(value));
  const svRef = useRef<HTMLDivElement | null>(null);
  const draggingSv = useRef(false);

  // Sync external preset changes
  useEffect(() => {
    const incomingHex = rgbToHex(value);
    if (incomingHex !== hexDraft) {
      setHexDraft(incomingHex);
      setHsv(rgbToHsv(value));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [value[0], value[1], value[2]]);

  const updateSv = useCallback(
    (clientX: number, clientY: number) => {
      const el = svRef.current;
      if (!el) return;
      const rect = el.getBoundingClientRect();
      const s = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
      const v = Math.max(0, Math.min(1, 1 - (clientY - rect.top) / rect.height));
      const next: [number, number, number] = [hsv[0], s, v];
      setHsv(next);
      const rgb = hsvToRgb(next);
      setHexDraft(rgbToHex(rgb));
      onChange(rgb);
    },
    [hsv, onChange]
  );

  useEffect(() => {
    const onMove = (e: PointerEvent) => {
      if (draggingSv.current) {
        updateSv(e.clientX, e.clientY);
      }
    };
    const onUp = () => {
      draggingSv.current = false;
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
    };
  }, [updateSv]);

  const handleHueChange = (nextHue: number) => {
    const next: [number, number, number] = [nextHue, hsv[1], hsv[2]];
    setHsv(next);
    const rgb = hsvToRgb(next);
    setHexDraft(rgbToHex(rgb));
    onChange(rgb);
  };

  const handleHexChange = (raw: string) => {
    setHexDraft(raw);
    const parsed = parseHex(raw);
    if (parsed) {
      setHsv(rgbToHsv(parsed));
      onChange(parsed);
    }
  };

  const swatchCss = rgbToHex(value);
  const pureHueCss = `hsl(${hsv[0]}, 100%, 50%)`;

  return (
    <div className="space-y-2.5 rounded-2xl border border-white/10 bg-white/[0.04] p-3">
      <div className="flex items-center justify-between gap-2">
        <span className="text-xs font-medium text-zinc-300">{label}</span>
        <div className="flex items-center gap-2">
          <span
            className="h-4 w-4 rounded-full border border-white/20"
            style={{ backgroundColor: swatchCss }}
          />
          <input
            type="text"
            value={hexDraft}
            onChange={(e) => handleHexChange(e.target.value)}
            maxLength={7}
            spellCheck={false}
            className="w-20 rounded-lg border border-white/10 bg-black/40 px-2 py-0.5 font-mono text-[11px] text-zinc-100 focus:border-white/30 focus:outline-none"
          />
        </div>
      </div>

      {/* 2D Saturation / Brightness area (inset:-1px prevents subpixel edge bleed; thumb sits outside clip) */}
      <div
        ref={svRef}
        onPointerDown={(e) => {
          draggingSv.current = true;
          updateSv(e.clientX, e.clientY);
        }}
        className="relative h-28 w-full cursor-crosshair"
      >
        <div className="pointer-events-none absolute inset-0 overflow-hidden rounded-[10px] border border-white/10 bg-black">
          <div
            className="absolute -inset-px"
            style={{
              backgroundColor: pureHueCss,
              backgroundImage:
                "linear-gradient(to top, #000000, transparent), linear-gradient(to right, #ffffff, transparent)",
            }}
          />
        </div>
        <div
          className="pointer-events-none absolute z-10 h-3.5 w-3.5 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-white shadow-[0_0_0_1px_rgba(0,0,0,0.65)]"
          style={{
            left: `${hsv[1] * 100}%`,
            top: `${(1 - hsv[2]) * 100}%`,
            backgroundColor: swatchCss,
          }}
        />
      </div>

      {/* Smooth Hue Slider */}
      <input
        type="range"
        min={0}
        max={360}
        step={1}
        value={hsv[0]}
        onChange={(e) => handleHueChange(parseFloat(e.target.value))}
        className="luma-hue-slider w-full cursor-pointer"
        aria-label={`${label} hue`}
      />
    </div>
  );
}
