// Rust 侧 serde 实际序列化的契约样本（src/__fixtures__/，由 cargo test front_end_fixture 生成并比对）。
// 测试不手写这些形状：Rust 的契约变了，样本重新生成，这里的断言跟着变。
import type { DataHealth, LocalUsageStats, PanelState, ScanHealth } from "../types";
import dataHealthJson from "../__fixtures__/data-health.json";
import localScanJson from "../__fixtures__/local-scan.json";
import panelStateJson from "../__fixtures__/panel-state.json";

/** `local-scan.json` 的信封：固定「现在」+ 两次真实扫描各自的健康快照与未归属桶统计 */
export interface LocalScanFixture {
  now: number;
  coverage_ok: {
    health: ScanHealth;
    /** 今日有事件 */
    active_today: LocalUsageStats;
    /** 今日没有事件、昨天有：今日的 0 是实测值 */
    quiet_today: LocalUsageStats;
  };
  partial: {
    health: ScanHealth;
    /** 有来源读不到：数字只是下界 */
    lower_bound: LocalUsageStats;
  };
}

/** `data-health.json` 的信封：同一时刻的两份健康快照（本地来源齐全 / 有来源读不到） */
export interface DataHealthFixture {
  covered: DataHealth;
  partial: DataHealth;
}

/** 经 JSON 往返一次再交给契约类型：与真实 IPC 的序列化边界一致 */
const through = <T>(value: unknown): T => JSON.parse(JSON.stringify(value)) as T;

export const dataHealthFixture = through<DataHealthFixture>(dataHealthJson);
export const localScanFixture = through<LocalScanFixture>(localScanJson);
export const panelStateFixture = through<PanelState>(panelStateJson);
