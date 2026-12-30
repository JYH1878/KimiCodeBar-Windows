import { useCallback, useEffect, useRef, useState } from "react";
import type { PanelUsage } from "./components/LocalUsageCard";
import { getLocalUsage, getLocalUsagePreview, getUsageHistory, onLocalUsageUpdated } from "./ipc";
import type { AccountPanel, PanelState } from "./types";
import type { History } from "./historyBuffer";

// IPC delivers fresh JSON objects, including unchanged accounts in every
// progress message. Compare the complete value, including optional fields.
// Only the last accepted snapshot participates. No cache of older revisions.
function sameSnapshot(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (!a || !b || typeof a !== "object" || typeof b !== "object") return false;
  if (Array.isArray(a)) {
    return Array.isArray(b) && a.length === b.length && a.every((v, i) => sameSnapshot(v, b[i]));
  }
  if (Array.isArray(b)) return false;
  const left = a as Record<string, unknown>, right = b as Record<string, unknown>;
  const keys = Object.keys(left);
  return keys.length === Object.keys(right).length && keys.every(key =>
    Object.prototype.hasOwnProperty.call(right, key) && sameSnapshot(left[key], right[key]));
}

function shareAccounts(previous: AccountPanel[], incoming: AccountPanel[]) {
  let unchanged = previous.length === incoming.length;
  const next = incoming.map((account, index) => {
    const old = previous[index];
    if (old?.account.id === account.account.id && sameSnapshot(old, account)) return old;
    unchanged = false;
    return account;
  });
  return unchanged ? previous : next;
}

function sameHistory(previous: History | null | undefined, incoming: History) {
  if (previous === incoming) return true;
  if (!previous || previous.length !== incoming.length) return false;
  if (!incoming.length) return true;
  if (Array.isArray(previous) || Array.isArray(incoming)) return false;
  // Usually the newest sample changed. A tie still requires checking every
  // earlier field for edits, missing values, signed zeros and corrections.
  for (let i = incoming.length - 1; i >= 0; i--) {
    if (!Object.is(previous[i], incoming[i])) return false;
  }
  return true;
}

// A later reply also advances the chart's 24-hour axis and reset labels, even
// when the values are identical. Coalesce only within the same display second.
function useResultMap<T>() {
  type Rows = Record<string, T>;
  const [snapshot, publish] = useState<{ rows: Rows; second: number }>({ rows: {}, second: 0 });
  const update = useCallback((apply: (rows: Rows) => Rows, received = false) => {
    const time = Math.floor(Date.now() / 1000);
    publish(previous => {
      const rows = apply(previous.rows);
      const second = received ? time : previous.second;
      return rows === previous.rows && second === previous.second ? previous : { rows, second };
    });
  }, []);
  return [snapshot.rows, update] as const;
}

function sameIdentity(a: AccountPanel, b: AccountPanel) {
  const x = a.account, y = b.account;
  return a.credential === b.credential && x.provider === y.provider &&
    x.login_method === y.login_method && x.glm_team === y.glm_team &&
    x.glm_org === y.glm_org && x.glm_project === y.glm_project;
}

function withoutAccount<T>(current: Record<string, T>, id: string) {
  if (!(id in current)) return current;
  const next = { ...current };
  delete next[id];
  return next;
}

// A page fallback joins its current request. A distinct refresh, scan or
// identity takes ownership immediately, even when the old reply is delayed.
function readOnce<T>(pending: Map<string, Promise<void>>, id: string, force: boolean,
  read: (id: string) => Promise<T>, commit: (data: T) => void, fail?: () => void) {
  const previous = pending.get(id);
  if (previous && !force) return previous;
  const request = read(id).then(
    data => { if (pending.get(id) === request) commit(data); },
    () => { if (pending.get(id) === request) fail?.(); },
  ).finally(() => {
    if (pending.get(id) === request) pending.delete(id);
  });
  pending.set(id, request);
  return request;
}

/** One panel owns its outstanding requests, account data and publication order. */
export function usePanelUsage() {
  const [state, setState] = useState<PanelState | null>(null);
  const [historyMap, setHistoryMap] = useResultMap<History | null>();
  const [localUsageMap, setLocalUsageMap] = useResultMap<PanelUsage | undefined>();
  const history = useRef(new Map<string, Promise<void>>());
  const usage = useRef(new Map<string, Promise<void>>());
  const latest = useRef<PanelState | null>(null);
  const usageRevision = useRef<number>();
  const warming = useRef(false);
  const session = useRef(0);
  const previewIds = useRef(new Set<string>());

  const fetchHistory = useCallback((id: string, force = false) =>
    readOnce(history.current, id, force, getUsageHistory,
      h => setHistoryMap(m => sameHistory(m[id], h) ? m : { ...m, [id]: h }, true),
      () => setHistoryMap(m => id in m ? m : { ...m, [id]: null })), [setHistoryMap]);

  const fetchLocalUsage = useCallback((id: string, force = false) =>
    readOnce(usage.current, id, force, getLocalUsage,
      u => setLocalUsageMap(m => sameSnapshot(m[id], u) ? m : { ...m, [id]: u }, true),
      () => setLocalUsageMap(m => m[id] && !m[id]?.preview ? m : { ...m, [id]: undefined })), [setLocalUsageMap]);

  // Display all progress. Only a new settled revision invalidates usage.
  // Old development mocks don't carry stamps, so keep their event semantics.
  const accept = useCallback((s: PanelState, initial: boolean) => {
    const previous = latest.current;
    if (previous?.revision !== undefined && s.revision !== undefined && s.revision <= previous.revision) {
      return false;
    }
    const accepted = previous ? { ...s, accounts: shareAccounts(previous.accounts, s.accounts) } : s;
    latest.current = accepted;
    setState(accepted);
    if (previous) {
      for (const old of previous.accounts) {
        const id = old.account.id;
        const next = s.accounts.find(a => a.account.id === id);
        if (next && sameIdentity(old, next)) continue;
        history.current.delete(id);
        usage.current.delete(id);
        previewIds.current.delete(id);
        if (!next) {
          setHistoryMap(m => withoutAccount(m, id));
          setLocalUsageMap(m => withoutAccount(m, id));
        }
      }
    }
    // A newer poll can overtake a lost or delayed final delivery. Its
    // explicit usage stamp still identifies the preceding completed round.
    if (!s.loading || s.usage_revision !== undefined) {
      const revision = s.usage_revision ?? s.revision;
      if (previous && (revision === undefined || revision !== usageRevision.current)) {
        // Startup preheats all accounts and immediately starts the first
        // remote refresh. Join a still-running preheat scan on this handoff
        // only. Identity changes and scan/cleanup signals invalidate it.
        const forceLocal = revision !== undefined && !warming.current;
        warming.current = false;
        for (const { account } of s.accounts) {
          void fetchHistory(account.id, true);
          void fetchLocalUsage(account.id, forceLocal);
        }
      }
      usageRevision.current = revision;
    }
    // The first accepted snapshot owns preheating, including when a
    // broadcast beats the initial cache read.
    if (previous) return false;
    warming.current = initial;
    const ids = previewIds.current;
    for (const a of s.accounts) ids.add(a.account.id);
    const mounted = session.current;
    void getLocalUsagePreview([...ids]).then(rows => {
      if (session.current !== mounted) return;
      const preview = Object.fromEntries(Object.entries(rows)
        .filter(([id]) => ids.has(id)).map(([id, row]) => [id, { ...row, preview: true }]));
      if (Object.keys(preview).length) setLocalUsageMap(current => ({ ...preview, ...current }));
    }).catch(() => { /* Optional preview. The live scan still runs. */ });
    return true;
  }, [fetchHistory, fetchLocalUsage, setHistoryMap, setLocalUsageMap]);

  useEffect(() => {
    const curves = history.current;
    const local = usage.current;
    const ids = previewIds.current;
    const unlisten = onLocalUsageUpdated(() => {
      latest.current?.accounts.forEach(a => void fetchLocalUsage(a.account.id, true));
    }, () => {
      ids.clear();
      setLocalUsageMap(() => ({}));
    });
    return () => {
      unlisten();
      session.current += 1;
      latest.current = null;
      usageRevision.current = undefined;
      warming.current = false;
      curves.clear();
      local.clear();
      ids.clear();
    };
  }, [fetchLocalUsage, setLocalUsageMap]);

  function firstLoadPending(id: string) {
    return (!historyMap[id] && history.current.has(id)) ||
      (!(id in localUsageMap) && usage.current.has(id));
  }

  return { state, setState, accept, session, historyMap, localUsageMap, fetchHistory, fetchLocalUsage, firstLoadPending };
}
