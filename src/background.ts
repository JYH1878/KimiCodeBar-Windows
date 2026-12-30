import { useCallback, useRef, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { BACKGROUND_PRESETS, isTauri } from "./ipc";
import type { AppSettings } from "./types";

type BackgroundSettings = Pick<AppSettings, "background_image" | "background_preset"> & {
  /** Only present on a completed image upload. Never saved in settings. */
  background_replaced?: boolean;
};

type Background = { preset: string | null; name: string | null; url: string | null };

/** One current local URL per page, shared by the settings thumbnail and CSS. */
export function useBackground() {
  const [current, setCurrent] = useState<Background>({ preset: null, name: null, url: null });
  const latest = useRef(current);
  const version = useRef(0);
  const syncBackground = useCallback((settings: BackgroundSettings) => {
    const id = settings.background_preset;
    const preset = id && BACKGROUND_PRESETS.includes(id) ? id : null;
    const name = settings.background_image ?? null;
    const previous = latest.current;
    const sameImage = previous.name === name && !settings.background_replaced;
    if (sameImage && previous.preset === preset) return;
    const url = sameImage ? previous.url : !isTauri || name === null ? null
      : `${convertFileSrc("bg", "kimibg")}?v=${Date.now()}-${++version.current}`;
    latest.current = { preset, name, url };
    setCurrent(latest.current);
  }, []);
  return { bgPreset: current.preset, bgImage: current.url, imageSet: current.name !== null, syncBackground };
}
