import { fireEvent, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import "../i18n";
import type { HistoryPoint } from "../types";
import { todayWeeklyQuotaPct } from "./LocalUsageCard";
import { TrendCard } from "./TrendCard";

const end = new Date(2026, 11, 9, 14, 0).getTime() / 1000;
const start = end - 86400;
afterEach(() => { vi.restoreAllMocks(); });

it("matches stable chronological baseline selection on unordered points, ties, resets and missing windows", () => {
  const now = new Date(end * 1000);
  const midnight = new Date(2026, 11, 9).getTime() / 1000;
  const samples: HistoryPoint[] = [
    { t: midnight - 3600, weekly: 1 },
    { t: midnight - 1, weekly: 12 },
    { t: midnight - 1, weekly: 14 },
    { t: midnight, weekly: 17 },
    { t: midnight, weekly: 15 },
    { t: midnight + 120, weekly: 0 },
    { t: midnight + 120, weekly: null },
    { t: end, weekly: 2 },
    { t: end, weekly: 22 },
    { t: end, five_hour: 0 },
  ];
  for (let bits = 0; bits < 1 << samples.length; bits++) {
    const input = samples.filter((_, i) => (bits & (1 << i)) !== 0).reverse();
    const ordered = [...input].sort((a,b) => a.t - b.t);
    const latest = ordered[ordered.length - 1]?.weekly;
    const valid = ordered.filter(p => p.weekly != null);
    const first = valid.findIndex(p => p.t >= midnight);
    const reference = valid[Math.max(0, first - 1)]?.weekly;
    const expected = latest == null || first < 0 || reference == null ? null :
      (latest < reference ? latest : latest - reference);
    expect(todayWeeklyQuotaPct(input, now)).toBe(expected);
  }
});

it("renders every dense point and advances the exact 24-hour boundary", () => {
  const clock = vi.spyOn(Date, "now").mockReturnValue(end * 1000);
  const points = Array.from({length: 4000}, (_, i) => ({t: end - i * 60, weekly: (i * 17) % 101}));
  const view = render(<TrendCard points={points} />);
  const coords = () => view.container.querySelector("polyline")!.getAttribute("points")!.split(" ");
  const expected = points.slice(0, 1441).reverse().map(({t,weekly}) => {
    const x = 30 + ((t - start) / 86400) * 286;
    const y = 60 - 56 * (weekly / 100);
    return x.toFixed(2) + "," + y.toFixed(2);
  });
  expect(coords()).toEqual(expected);
  clock.mockReturnValue((end + 60) * 1000);
  view.rerender(<TrendCard points={points} />);
  expect(coords()).toHaveLength(1440);
  expect(points[0].t).toBe(end);
});

it("keeps gaps over 30 minutes, missing values, isolated circles and keyboard positions", () => {
  vi.spyOn(Date, "now").mockReturnValue(end * 1000);
  const points = [
    { t: start, weekly: 100 }, { t: start + 1800, weekly: 50, monthly: 12 },
    { t: end - 1801, weekly: 20 }, { t: end - 1, monthly: 0 }, { t: end, weekly: 0 },
  ];
  const view = render(<TrendCard points={points} monthly />);
  const slider = view.getByRole("slider");
  expect(slider.getAttribute("aria-valuemax")).toBe("6");
  const gapCenter = (start + 1800 + end - 1801) / 2;
  expect(Number(slider.querySelector(".trend-gap-label")!.getAttribute("x")))
    .toBe(30 + ((gapCenter - start) / 86400) * 286);
  expect(slider.querySelectorAll("polyline")).toHaveLength(1);
  expect(slider.querySelector("polyline")?.getAttribute("points")).toBe("30.00,4.00 35.96,32.00");
  expect(slider.querySelectorAll("circle")).toHaveLength(6);
  fireEvent.keyDown(slider, { key: "Home" });
  expect(slider.getAttribute("aria-valuetext")).toContain("100%");
  fireEvent.keyDown(slider, { key: "ArrowRight" });
  expect(slider.getAttribute("aria-valuetext")).toContain("12%");
  fireEvent.keyDown(slider, { key: "ArrowRight" });
  expect(slider.getAttribute("aria-valuenow")).toBe("3");
  expect(slider.querySelector(".trend-cursor")).toBeNull();
  fireEvent.keyDown(slider, { key: "End" });
  expect(slider.getAttribute("aria-valuetext")).toContain("0%");
  fireEvent.keyDown(slider, { key: "Escape" });
  expect(slider.querySelector(".trend-readout")).toBeNull();
});
