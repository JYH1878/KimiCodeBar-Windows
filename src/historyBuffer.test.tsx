import { fireEvent, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { getUsageHistory } from "./ipc";
import { tauriMocks } from "./test/tauri";
import { todayWeeklyQuotaPct } from "./components/LocalUsageCard";
import { TrendCard } from "./components/TrendCard";
import type { HistoryPoint } from "./types";
import "./i18n";

const end = new Date(2026, 11, 15, 15).getTime() / 1000;
const midnight = new Date(2026, 11, 15).getTime() / 1000;
const rows: HistoryPoint[] = [
  { t: end - 170000, weekly: 14 },
  { t: end - 86400, weekly: 10, monthly: 0 },
  { t: midnight - 1, weekly: 21 },
  { t: midnight, weekly: 23, five_hour: 10.125 },
  { t: midnight, monthly: 15 },
  { t: end - 1801, five_hour: 0 },
  { t: end, weekly: 0.125, monthly: 13.125 },
];

function encode(points: HistoryPoint[]) {
  const numbers = new Float64Array(points.length * 4);
  points.forEach(({ t, weekly, five_hour, monthly }, i) =>
    numbers.set([t, weekly ?? NaN, five_hour ?? NaN, monthly ?? NaN], i * 4));
  return numbers.buffer;
}

afterEach(() => vi.restoreAllMocks());

it("uses the compact IPC reply in place and keeps the JSON fallback readable", async () => {
  const bytes = encode(rows);
  const { invoke } = tauriMocks();
  invoke.mockResolvedValueOnce(bytes).mockResolvedValueOnce(rows);
  const history = await getUsageHistory("test");
  expect(invoke).toHaveBeenCalledWith("get_usage_history", { accountId: "test", format: "f64le-v1" });
  expect(history).toBeInstanceOf(Float64Array);
  expect((history as Float64Array).buffer).toBe(bytes);
  expect(await getUsageHistory("old")).toBe(rows);
});

it("rejects partial rows and preserves the byte-list transport, including an empty reply", async () => {
  const bytes = encode(rows);
  tauriMocks().invoke.mockResolvedValueOnce(bytes.slice(8))
    .mockResolvedValueOnce([...new Uint8Array(bytes)]).mockResolvedValueOnce(new ArrayBuffer(0));
  await expect(getUsageHistory("truncated")).rejects.toThrow();
  expect(await getUsageHistory("list")).toEqual(new Float64Array(bytes));
  expect(await getUsageHistory("empty")).toHaveLength(0);
});

it("retains the full curve through a clock rollback and equal-time imports", async () => {
  const clock = vi.spyOn(Date, "now").mockReturnValue(end * 1000);
  const points = Array.from({ length: 4000 }, (_, i) => ({
    t: end - (3999 - i) * 60, weekly: i % 101, five_hour: (i % 19) / 19,
  }));
  tauriMocks().invoke.mockResolvedValueOnce(encode(points));
  const history = await getUsageHistory("dense");
  const view = render(<TrendCard points={history} />);
  const coords = () => view.container.querySelector("polyline")?.getAttribute("points")?.split(" ");
  expect(coords()).toHaveLength(1441);
  clock.mockReturnValue((end - 2400 * 60) * 1000);
  view.rerender(<TrendCard points={history} />);
  expect(coords()).toHaveLength(1441);
  expect(coords()?.[0]).toBe("30.00," + (60 - 56 * ((159 % 101) / 100)).toFixed(2));
});

it("matches all series, gaps, keyboard positions and daily baselines in both representations", async () => {
  vi.spyOn(Date, "now").mockReturnValue(end * 1000);
  for (const points of [rows, [...rows].reverse(), [...rows, { t: end + 600 }]]) {
    tauriMocks().invoke.mockResolvedValueOnce(encode(points));
    const history = await getUsageHistory("samples");
    for (const seconds of [end - 86400, midnight, end, end + 86400]) {
      const day = new Date(seconds * 1000);
      expect(todayWeeklyQuotaPct(history, day)).toBe(todayWeeklyQuotaPct(points, day));
    }
    for (const monthly of [false, true]) {
      const view = render(<TrendCard points={points} monthly={monthly} />);
      const slider = view.getByRole("slider");
      const states = () => {
        const result = [];
        for (const key of ["Home", "ArrowRight", "ArrowRight", "End", "ArrowLeft", "Escape"]) {
          fireEvent.keyDown(slider, { key });
          result.push(view.container.innerHTML);
        }
        return result;
      };
      const expected = states();
      view.rerender(<TrendCard points={history} monthly={monthly} />);
      expect(states()).toEqual(expected);
      view.unmount();
    }
  }
});
