//! 面板历史回复。存盘、追加和 CSV 导出仍用完整的 HistoryPoint。

use super::history::{self, HistoryPoint};
use serde::{Deserialize, Serialize};
use tauri::ipc::InvokeResponseBody;

// 沿用原有字段解析和缺值规则。合法 JSON 不含 NaN，可用它表示缺值，
// 包括真零和负零在内的所有数值仍按原位传递。排序前保留完整的 i64 时间。
#[derive(Deserialize, Serialize)]
#[serde(from = "HistoryPoint")]
pub(super) struct Row {
    t: i64,
    #[serde(skip_serializing_if = "missing")]
    weekly: f64,
    #[serde(skip_serializing_if = "missing")]
    five_hour: f64,
    #[serde(skip_serializing_if = "missing")]
    monthly: f64,
}

fn missing(v: &f64) -> bool {
    v.is_nan()
}

impl From<HistoryPoint> for Row {
    fn from(p: HistoryPoint) -> Self {
        Self {
            t: p.t,
            weekly: p.weekly.unwrap_or(f64::NAN),
            five_hour: p.five_hour.unwrap_or(f64::NAN),
            monthly: p.monthly.unwrap_or(f64::NAN),
        }
    }
}

impl Row {
    // 每行算一个逗号，数组括号抵消末行多算的逗号。只用各字段最短
    // 表示作下界，避免为了选择传输方式先构造一份完整的 JSON。
    fn json_minimum(&self) -> usize {
        let base = if self.t >= 1_000_000_000 {
            br#"{"t":1000000000},"#.len()
        } else {
            br#"{"t":0},"#.len()
        };
        base + usize::from(!self.weekly.is_nan()) * br#","weekly":0.0"#.len()
            + usize::from(!self.five_hour.is_nan()) * br#","five_hour":0.0"#.len()
            + usize::from(!self.monthly.is_nan()) * br#","monthly":0.0"#.len()
    }
}

pub(super) fn load(id: &str, format: Option<&str>) -> tauri::Result<InvokeResponseBody> {
    let (points, buffer) = history::read_sorted(id, |p: &Row| p.t);
    reply(points, format, buffer)
}

pub(super) fn reply(
    points: Vec<Row>,
    format: Option<&str>,
    mut bytes: Vec<u8>,
) -> tauri::Result<InvokeResponseBody> {
    let len = points.len() * 32;
    bytes.clear();
    if format != Some("f64le-v1") || points.iter().map(Row::json_minimum).sum::<usize>() < len {
        serde_json::to_writer(&mut bytes, &points)?;
        bytes.shrink_to_fit();
        let text = String::from_utf8(bytes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        return Ok(InvokeResponseBody::Json(text));
    }

    // 每行四个小端 JS 数值，顺序与 historyBuffer.ts 一致。
    // 短回复若把较大的输入块反复缩小，Windows 堆反而会多留一些页。
    // 小块直接按回复长度申请。大块仍复用文件缓冲，移交前释放多余容量。
    if len <= 16 * 1024 {
        bytes = Vec::new();
    }
    bytes.reserve_exact(len);
    for p in points {
        for value in [p.t as f64, p.weekly, p.five_hour, p.monthly] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    bytes.shrink_to_fit();
    Ok(InvokeResponseBody::Raw(bytes))
}
