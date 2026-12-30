import type { HistoryPoint } from "./types";

// One row per original sample. Keep the entire timeline, including older daily
// baselines and future points which can become visible after a clock change.
export type History = HistoryPoint[] | Float64Array;
type Field = Exclude<keyof HistoryPoint, "t">;
const offset = { weekly: 1, five_hour: 2, monthly: 3 };
const stride = 4;
const rowBytes = stride * Float64Array.BYTES_PER_ELEMENT;

export function decodeHistory(reply: ArrayBuffer | number[] | HistoryPoint[]): History {
  if (Array.isArray(reply)) {
    if (!reply.length || (typeof reply[0] === "object" && reply[0] !== null)) {
      return reply as HistoryPoint[];
    }
    // Validate before allocating the fallback buffer. Array.every skips
    // holes, which would silently become zero bytes on conversion.
    if (reply.length % rowBytes) throw new Error("Incomplete history row");
    // findIndex visits holes. Only integer bytes survive masking unchanged.
    if (reply.findIndex(b => typeof b !== "number" || b !== (b & 0xff)) !== -1) {
      throw new Error("Invalid history bytes");
    }
    reply = Uint8Array.from(reply as number[]).buffer;
  }
  if (!(reply instanceof ArrayBuffer) || reply.byteLength % rowBytes) {
    throw new Error("Incomplete history row");
  }
  // WebView2 on Windows (x86, x64 and ARM64) is little-endian.
  return new Float64Array(reply);
}

export function sampleCount(points: History) {
  return Array.isArray(points) ? points.length : points.length / stride;
}

export function sampleTime(points: History, index: number) {
  return Array.isArray(points) ? points[index].t : points[index * stride];
}

export function sampleValue(points: History, index: number, field: Field) {
  if (Array.isArray(points)) return points[index][field];
  const value = points[index * stride + offset[field]];
  return Number.isNaN(value) ? null : value;
}
