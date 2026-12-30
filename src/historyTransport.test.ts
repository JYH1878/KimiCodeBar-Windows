import { expect, it } from "vitest";
import { decodeHistory } from "./historyBuffer";

it("does not turn a hole in the byte-list response into a reported zero", () => {
  const incomplete = Array<number>(32).fill(0);
  delete incomplete[7];
  expect(() => decodeHistory(incomplete)).toThrow("Invalid history bytes");
  delete incomplete[0];
  expect(() => decodeHistory(incomplete)).toThrow("Invalid history bytes");
  for (const invalid of [256, 1.5, -1, NaN, Infinity, "1", null]) {
    const data = Array<number>(32).fill(0);
    data[31] = invalid as number;
    expect(() => decodeHistory(data)).toThrow("Invalid history bytes");
  }
});

it("validates every byte of a full-size fallback and preserves signed zero, nulls and the caller's array", () => {
  const numbers = new Float64Array(4000 * 4);
  for (let i = 0; i < 4000; i++) numbers.set([1_800_000_000 + i, -0, NaN, i / 97], i * 4);
  const bytes = [...new Uint8Array(numbers.buffer)];
  const reply = decodeHistory(bytes);
  expect(reply).toBeInstanceOf(Float64Array);
  expect(Object.is(reply[1], -0)).toBe(true);
  expect(Number.isNaN(reply[2])).toBe(true);
  expect(new Uint8Array((reply as Float64Array).buffer)).toEqual(new Uint8Array(numbers.buffer));
  expect(bytes.length).toBe(4000 * 32);
  bytes[bytes.length - 1] = 300;
  expect(() => decodeHistory(bytes)).toThrow();
  expect(() => decodeHistory(bytes.slice(0, -1))).toThrow("Incomplete history row");
});
