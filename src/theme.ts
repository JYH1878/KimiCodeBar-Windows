// 主题系统：AppSettings.theme（"system"/"dark"/"light"）解析为实际明暗，
// 写到根节点 data-theme 属性，styles.css 的 CSS 变量据此切换。
// 三个入口（panel/settings/widget）挂载时各调用一次 useTheme：
// 读设置应用一次 → 跟随 settings-changed 广播即时切换 →
// "system" 模式下监听系统 prefers-color-scheme 变化。

import { useEffect } from "react";
import type { ThemeMode } from "./types";
import { getInitialSettings, onSettingsChanged } from "./ipc";

/** 系统明暗查询（媒体查询对象复用，避免重复创建） */
const LIGHT_MQ = window.matchMedia("(prefers-color-scheme: light)");

/** 当前生效的主题设置（模块级记忆，系统主题变化时按它重算） */
let currentMode: ThemeMode | null = null;
/** 实时设置与主动预览的代次；首屏读取只接受发起时的同代次结果。 */
let themeRevision = 0;

/** 解析主题设置为实际明暗：显式 dark/light 直取，其余（system/null/未知值）跟随系统 */
export function resolveTheme(mode: ThemeMode | null | undefined): "dark" | "light" {
  if (mode === "dark" || mode === "light") return mode;
  return LIGHT_MQ.matches ? "light" : "dark";
}

/** 更新模块记忆并写根节点；系统明暗复算不推进代次。 */
function renderTheme(mode: ThemeMode | null | undefined): void {
  currentMode = mode ?? null;
  document.documentElement.dataset.theme = resolveTheme(mode);
}

/** 实时设置或用户主动预览：使仍在途的首屏结果失效后应用主题。 */
export function applyTheme(mode: ThemeMode | null | undefined): void {
  themeRevision++;
  renderTheme(mode);
}

/**
 * 入口共用主题钩子：挂载时读设置应用主题，之后订阅 settings-changed 即时切换；
 * 同时监听系统明暗变化（仅当设置为 "system" 时重算才会改变结果）。
 */
export function useTheme(): void {
  useEffect(() => {
    let alive = true;
    const initialRevision = themeRevision;
    const applyInitialTheme = (mode: ThemeMode | null | undefined) => {
      if (alive && themeRevision === initialRevision) renderTheme(mode);
    };
    getInitialSettings()
      .then((s) => applyInitialTheme(s.theme))
      .catch(() => applyInitialTheme(null));
    const unlisten = onSettingsChanged((s) => {
      if (alive) applyTheme(s.theme);
    });
    // 系统明暗只重算当前模式，不让尚未返回的持久化首屏失效。
    const onSystemChange = () => {
      if (alive) renderTheme(currentMode);
    };
    LIGHT_MQ.addEventListener("change", onSystemChange);
    return () => {
      alive = false;
      unlisten();
      LIGHT_MQ.removeEventListener("change", onSystemChange);
    };
  }, []);
}
