//! 深模块：视图服务。
//!
//! 对外仅三个业务动作（清单 / 当前数据 / 执行轨迹），隐藏目录查找、
//! 事件采集、惰性求值、轨迹组装等全部复杂度。
//! 数据与轨迹共用同一次 `evaluate_with_trace`，从机制上保证二者同源。

use crate::catalog;
use monitor_core::trace::{EvaluationTrace, TraceTable};

pub struct ViewOverview {
    pub id: String,
    pub name: String,
    pub description: String,
}

pub struct ViewData {
    pub id: String,
    pub name: String,
    pub description: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

pub struct ViewTrace {
    pub id: String,
    pub name: String,
    pub description: String,
    pub trace: EvaluationTrace,
}

fn materialize_rows(rows: &[monitor_core::Row], columns: &[String]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|row| columns.iter().map(|col| row.get(col).cloned().unwrap_or_default()).collect())
        .collect()
}

/// 视图清单：只读定义，不触发任何求值（惰性）。
pub fn overviews() -> Vec<ViewOverview> {
    catalog::all()
        .into_iter()
        .map(|spec| ViewOverview {
            id: spec.id.to_string(),
            name: spec.name.to_string(),
            description: spec.description.to_string(),
        })
        .collect()
}

fn evaluate(id: &str) -> Option<ViewTrace> {
    let spec = catalog::all().into_iter().find(|s| s.id == id)?;
    let events = catalog::events_for(id)?;
    let trace = spec.view.evaluate_with_trace(&events, catalog::now_sec());
    Some(ViewTrace {
        id: spec.id.to_string(),
        name: spec.name.to_string(),
        description: spec.description.to_string(),
        trace,
    })
}

/// 视图当前数据（与轨迹结果严格同源）。
pub fn data(id: &str) -> Option<ViewData> {
    let evaluated = evaluate(id)?;
    let table = TraceTable::from_rows(&evaluated.trace.result);
    Some(ViewData {
        id: evaluated.id,
        name: evaluated.name,
        description: evaluated.description,
        rows: materialize_rows(&evaluated.trace.result, &table.columns),
        columns: table.columns,
    })
}

/// 视图完整执行轨迹。
pub fn trace(id: &str) -> Option<ViewTrace> {
    evaluate(id)
}
