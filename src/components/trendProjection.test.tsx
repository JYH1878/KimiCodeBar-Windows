import { fireEvent, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import "../i18n";
import { TrendCard } from "./TrendCard";

const end = 1_798_000_000;
const start = end - 86400;

afterEach(() => vi.restoreAllMocks());

it.each([60, 600])("formats each shared abscissa once per plot at a %i second cadence", step => {
  const clock = vi.spyOn(Date, "now").mockReturnValue(end * 1000);
  const rows = Array.from({ length: 86400 / step + 1 }, (_, i) => ({
    t: start + i * step, weekly: i % 101, monthly: i % 37, five_hour: i % 51,
  }));
  const format = vi.spyOn(Number.prototype, "toFixed");
  const view = render(<TrendCard points={rows} weekly monthly />);
  const lines = view.container.querySelectorAll("polyline");
  expect(lines).toHaveLength(3);
  const calls = format.mock.calls.filter(([places]) => places === 2).length;
  console.info("points", rows.length, "coordinate conversions", calls);
  expect(calls).toBeLessThanOrEqual(rows.length * 4);
  for (const [index, field] of (["weekly", "monthly", "five_hour"] as const).entries()) {
    const coords = rows.map((row) => {
      const x = 30 + (row.t - start) / 86400 * 286;
      return x.toFixed(2) + "," + (60 - 56 * row[field] / 100).toFixed(2);
    });
    expect(lines[index].getAttribute("points")).toBe(coords.join(" "));
  }
  clock.mockReturnValue((end + step) * 1000);
  view.rerender(<TrendCard points={rows} monthly />);
  expect(lines[0].getAttribute("points")!.split(" ")).toHaveLength(rows.length - 1);
});

it("keeps ties stable, hits real endpoints and retains the intervening gap", () => {
  vi.spyOn(Date, "now").mockReturnValue(end * 1000);
  const rows = [
    { t: end, weekly: 81 },
    { t: start, weekly: 13 },
    { t: start, weekly: 31 },
    { t: end - 60, five_hour: 0 },
  ];
  const view = render(<TrendCard points={rows} />);
  const slider = view.getByRole("slider");
  vi.spyOn(slider, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 320, 64));
  fireEvent.pointerMove(slider, { clientX: 30.5, buttons: 0, pointerType: "mouse" });
  expect(slider.getAttribute("aria-valuetext")).toContain("13%");
  expect(slider.getAttribute("aria-valuenow")).toBe("1");
  fireEvent.pointerMove(slider, { clientX: 155, buttons: 0, pointerType: "mouse" });
  expect(slider.getAttribute("aria-valuenow")).toBe("3");
  expect(slider.querySelector(".trend-cursor")).toBeNull();
  fireEvent.pointerMove(slider, { clientX: 316, buttons: 0, pointerType: "mouse" });
  expect(slider.getAttribute("aria-valuetext")).toContain("81%");
  fireEvent.keyDown(slider, { key: "ArrowLeft" });
  expect(slider.getAttribute("aria-valuetext")).toContain("0%");
});
