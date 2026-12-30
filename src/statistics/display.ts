import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import i18n from "../i18n";
import type { Account, StatisticsCounter, StatisticsDimension, StatisticsFilter, UsageHistorySource } from "../types";
import zh from "./zh.json";
import en from "./en.json";

i18n.addResourceBundle("zh", "statistics", zh);
i18n.addResourceBundle("en", "statistics", en satisfies Record<keyof typeof zh, string>);

export const tools: Record<UsageHistorySource, string> = {
  kimi: "Kimi Code", claude: "Claude Code", codex: "Codex", opencode: "OpenCode", zcode: "ZCode",
};

export const dimensions: StatisticsDimension[] = ["project", "agent", "model", "account", "source"];
export const counters: StatisticsCounter[] = ["input", "output", "cache_read", "cache_write", "reasoning"];
export const initialFilter: StatisticsFilter = {
  days: 7, day: null, project: null, agent: null, model: null, account: null, source: null,
};

// Use a short prefix normally, a suffix for collisions and the full key if
// both ends coincide. A newly loaded page participates in the same check.
function identifiers(ids: ReadonlySet<string | null> | null) {
  const repeats = new Set<string>();
  const seen = new Set<string>();
  const short = (id: string) => id.startsWith("account:") ? id.slice(8, 16) : id.slice(0, 8);
  const extended = (id: string) => id.length > 12 ? short(id) + "…" + id.slice(-4) : id;
  function mark(key: string) {
    if (seen.has(key)) repeats.add(key);
    seen.add(key);
  }
  for (const id of ids ?? []) {
    if (!id) continue;
    const prefix = short(id);
    const longer = extended(id);
    mark(prefix);
    if (longer !== prefix) mark(longer);
  }
  return (id: string) => !repeats.has(short(id)) ? short(id) : repeats.has(extended(id)) ? id : extended(id);
}

export function useDisplay(accounts: Account[], ids: ReadonlySet<string | null> | null) {
  const { t, i18n } = useTranslation("statistics");
  const lang = i18n.language;
  const calendar = useMemo(() => {
    const numbers = new Intl.NumberFormat(lang);
    const date = new Intl.DateTimeFormat(lang, { month: "short", day: "numeric", timeZone: "UTC" });
    const weekday = new Intl.DateTimeFormat(lang, { weekday: "short", timeZone: "UTC" });
    return {
      number: (value: number | null) => value === null ? "—" : numbers.format(value),
      shortDay: (day: string) => date.format(new Date(day + "T00:00:00Z")),
      weekdays: Array.from({ length: 7 }, (_, i) => weekday.format(Date.UTC(2024, 0, 1 + i))),
    };
  }, [lang]);
  const owners = useMemo(() => {
    const reserved = [t("unassigned"), t("unknown"), t("all"), t("allOwners"), t("selectOwner")];
    return new Map(accounts.map(({ id, name }) => {
      const same = accounts.filter((a) => a.name === name);
      // Keep the account distinguishable in destructive confirmations even
      // when two display names and their first few ID characters coincide.
      let length = 8;
      while (same.some((a) => a.id !== id && a.id.slice(0, length) === id.slice(0, length))) length += 4;
      return [id, same.length > 1 || reserved.includes(name) ? name + " · " + id.slice(0, length) : name];
    }));
  }, [accounts, t]);
  return useMemo(() => {
    // Reacquire the local time zone on a new result. Do not construct
    // a timestamp formatter while the report is still loading.
    let dates: Intl.DateTimeFormat | undefined;
    function timestamp(ms: number) {
      dates ??= new Intl.DateTimeFormat(lang, { dateStyle: "short", timeStyle: "medium" });
      return dates.format(ms);
    }
    const identifier = identifiers(ids);
    const unknown = t("unknown"), all = t("all");
    const project = t("project"), account = t("account"), unassigned = t("unassigned");
    const main = t("main"), subagent = t("subagent");
    const reservedAgents = [main, subagent, all, unknown];
    function name(kind: StatisticsDimension, id: string | null, label?: string | null) {
      if (!id || id === "unknown") return unknown;
      switch (kind) {
        case "source": return tools[id as UsageHistorySource] ?? unknown;
        case "project": return (label ?? project) + " · " + identifier(id);
        case "account": return id === "unassigned" ? unassigned : owners.get(id) ?? account + " · " + identifier(id);
        case "agent":
          if (id === "main" || id === "subagent") return id === "main" ? main : subagent;
          if (/^agent-[0-9a-f]{16}$/.test(id)) return "Agent · " + id.slice(6);
          return reservedAgents.includes(id) ? "Agent · " + id : id;
        case "model":
          if (id === "__secondary__") return t("secondaryModel");
          return id === unknown || id === all ? t("model") + " · " + id : id;
      }
    }
    function problem(error: unknown, fallback = "error") {
      switch (error) {
        case "invalid": return t("invalid");
        case "too_large": return t("tooLarge");
        case "stale": return t("stale");
        case "cache_failed": return t("cacheFailed");
        case "export_failed": return t("exportError");
        default: return t(fallback);
      }
    }
    return { t, lang, name, problem, timestamp, ...calendar };
  }, [calendar, owners, ids, lang, t]);
}

export type Display = ReturnType<typeof useDisplay>;
export type ChangeFilter = (patch: Partial<StatisticsFilter>) => void;
