//! 深模块：审计日志与告警。
//!
//! 日志字段：序列 / 时间 / 动作 / 输入 / 输出；
//! 告警字段：序列 / 时间 / 命中的规则id / 告警内容。
//! 隐藏时间格式化、序号分配、注册表读写与裁剪，对外只暴露记录与查询动作。

use crate::registry;
use serde_json::{json, Value};

/// 纪元秒 → UTC+8 可读时间 `YYYY-MM-DD HH:MM:SS`（无外部依赖）。
pub fn now_text() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_time(secs)
}

fn format_time(epoch_sec: u64) -> String {
    // UTC+8
    let shifted = epoch_sec + 8 * 3600;
    let days = (shifted / 86400) as i64;
    let rem = shifted % 86400;
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        year, m, d, rem / 3600, (rem % 3600) / 60, rem % 60
    )
}

/// 写一条审计日志；失败仅返回诊断，不中断宿主。
pub fn record(action: &str, input: &str, output: &str) -> Result<Value, String> {
    let mut reg = registry::load()?;
    let entry = json!({
        "seq": reg.next_log_seq(),
        "time": now_text(),
        "action": action,
        "input": input,
        "output": output,
    });
    reg.append_log(entry.clone());
    registry::save(&reg)?;
    Ok(entry)
}

/// 写一条告警（规则命中或执行异常）；失败仅返回诊断，不中断宿主。
pub fn alert(rule_id: &str, content: &str) -> Result<Value, String> {
    let mut reg = registry::load()?;
    let entry = json!({
        "seq": reg.next_alert_seq(),
        "time": now_text(),
        "rule_id": rule_id,
        "content": content,
    });
    reg.append_alert(entry.clone());
    registry::save(&reg)?;
    Ok(entry)
}

/// 已落盘审计日志（只读取）。
pub fn logs() -> Vec<Value> {
    registry::load().map(|r| r.logs).unwrap_or_default()
}

/// 已落盘告警（只读取）。
pub fn alerts() -> Vec<Value> {
    registry::load().map(|r| r.alerts).unwrap_or_default()
}
