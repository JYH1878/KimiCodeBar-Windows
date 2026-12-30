import { fireEvent, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import "../i18n";
import { TrendCard } from "./TrendCard";

const end = 1_798_000_000;
const start = end - 86400;

afterEach(() => vi.restoreAllMocks());

it("does not walk the entire series on each pointer move or key press", () => {
  vi.spyOn(Date, "now").mockReturnValue(end * 1000);
  let reads = 0;
  const points = Array.from({ length: 4000 }, (_, i) => ({
    get t() { reads++; return end - (3999 - i) * 21; },
    weekly: i % 100,
  }));
  const view = render(<TrendCard points={points} />);
  const slider = view.getByRole("slider");
  vi.spyOn(slider, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 320, 64));
  reads = 0;
  fireEvent.pointerMove(slider, { clientX: 316, buttons: 0, pointerType: "mouse" });
  expect(slider.getAttribute("aria-valuetext")).toContain("99%");
  fireEvent.keyDown(slider, { key: "ArrowLeft" });
  expect(slider.getAttribute("aria-valuetext")).toContain("98%");
  console.info("time reads for two dense selections", reads);
  expect(reads).toBeLessThan(100);
});

it("keeps leading and trailing gaps, sorted ties and the one-pixel endpoint target", () => {
  vi.spyOn(Date, "now").mockReturnValue(end * 1000);
  const points = [
    {t: end - 3600, weekly: 23}, {t: start + 3600, weekly: 17},
    {t: start + 3600, weekly: 55}, {t: start + 4200, weekly: 42},
  ];
  const view = render(<TrendCard points={points} />);
  const slider = view.getByRole("slider");
  vi.spyOn(slider, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 320, 64));
  const move = (x: number) => fireEvent.pointerMove(slider, { clientX: x, buttons: 0, pointerType: "mouse" });
  const x = (t: number) => 30 + t * 286 / 86400;
  for (const [where, ordinal] of [[0, 1], [x(3600)-0.9, 2], [x(3600), 2],
    [x(4200), 4], [x(4200)+1.2, 5], [x(82000), 5], [x(82800)+0.9, 6], [320, 7]]) {
    move(where);
    expect(slider.getAttribute("aria-valuenow")).toBe(String(ordinal));
    if (ordinal === 2) expect(slider.getAttribute("aria-valuetext")).toContain("17%");
  }
});
