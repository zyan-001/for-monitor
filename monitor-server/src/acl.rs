//! 防腐层（Anti-Corruption Layer）：隔离领域模型与 HTTP 传输契约。
//!
//! 纪律：
//! - `monitor-core` 不依赖 serde / HTTP，领域模型保持纯净；
//! - handler 不直接序列化领域类型，一律经本模块转换为 DTO；
//! - 前端展示协议（如节点 kind 的字符串标签）在本模块完成映射，
//!   领域枚举名、算子内部类型不会泄漏到接口；
//! - 未来接入真实外部数据源的协议翻译，也只落在这一层。

use crate::{audit, plugins, runtime, service};
use monitor_core::trace::{EvaluationTrace, TraceNodeKind, TraceTable};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct TableDto {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl From<&TraceTable> for TableDto {
    fn from(table: &TraceTable) -> Self {
        Self {
            columns: table.columns.clone(),
            rows: table
                .rows
                .iter()
                .map(|row| table.columns.iter().map(|col| row.get(col).cloned().unwrap_or_default()).collect())
                .collect(),
        }
    }
}

impl From<&[monitor_core::Row]> for TableDto {
    fn from(rows: &[monitor_core::Row]) -> Self {
        Self::from(&TraceTable::from_rows(rows))
    }
}

#[derive(Debug, Serialize)]
pub struct ViewSummaryDto {
    pub id: String,
    pub name: String,
    pub description: String,
}

#[derive(Debug, Serialize)]
pub struct ViewListDto {
    pub views: Vec<ViewSummaryDto>,
}

#[derive(Debug, Serialize)]
pub struct ViewDataDto {
    pub view_id: String,
    pub name: String,
    pub description: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct TraceNodeDto {
    pub id: String,
    pub kind: &'static str,
    pub title: String,
    pub fields: Vec<String>,
    pub input: Option<TableDto>,
    pub output: TableDto,
}

#[derive(Debug, Serialize)]
pub struct TraceEdgeDto {
    pub from: String,
    pub to: String,
    pub label: String,
    pub alternative: bool,
}

#[derive(Debug, Serialize)]
pub struct ViewTraceDto {
    pub view_id: String,
    pub name: String,
    pub description: String,
    pub nodes: Vec<TraceNodeDto>,
    pub edges: Vec<TraceEdgeDto>,
    pub result: TableDto,
}

fn kind_label(kind: TraceNodeKind) -> &'static str {
    match kind {
        TraceNodeKind::Source => "source",
        TraceNodeKind::Adapter => "adapt",
        TraceNodeKind::Operator => "op",
        TraceNodeKind::Output => "out",
    }
}

fn trace_dto_from(view_id: &str, name: &str, description: &str, trace: &EvaluationTrace) -> ViewTraceDto {
    ViewTraceDto {
        view_id: view_id.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        nodes: trace
            .nodes
            .iter()
            .map(|node| TraceNodeDto {
                id: node.id.clone(),
                kind: kind_label(node.kind),
                title: node.title.clone(),
                fields: node.fields.clone(),
                input: node.input.as_ref().map(TableDto::from),
                output: TableDto::from(&node.output),
            })
            .collect(),
        edges: trace
            .edges
            .iter()
            .map(|edge| TraceEdgeDto {
                from: edge.from.clone(),
                to: edge.to.clone(),
                label: edge.label.clone(),
                alternative: edge.alternative,
            })
            .collect(),
        result: TableDto::from(trace.result.as_slice()),
    }
}

pub fn list_dto() -> ViewListDto {
    ViewListDto {
        views: service::overviews()
            .into_iter()
            .map(|v| ViewSummaryDto {
                id: v.id,
                name: v.name,
                description: v.description,
            })
            .collect(),
    }
}

pub fn data_dto(id: &str) -> Option<ViewDataDto> {
    let data = service::data(id)?;
    Some(ViewDataDto {
        view_id: data.id,
        name: data.name,
        description: data.description,
        columns: data.columns,
        rows: data.rows,
    })
}

pub fn trace_dto(id: &str) -> Option<ViewTraceDto> {
    let evaluated = service::trace(id)?;
    Some(trace_dto_from(
        &evaluated.id,
        &evaluated.name,
        &evaluated.description,
        &evaluated.trace,
    ))
}

// ============================================================================
// 插件登记、审计日志与告警 DTO（前端只消费最小字段，不泄漏领域/文件细节）
// ============================================================================

#[derive(Debug, Serialize)]
pub struct PluginDto {
    pub name: String,
    pub loaded: bool,
}

#[derive(Debug, Serialize)]
pub struct ActionDto {
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct LogListDto {
    pub logs: Vec<serde_json::Value>,
}

#[derive(Debug, Serialize)]
pub struct AlertListDto {
    pub alerts: Vec<serde_json::Value>,
}

pub fn plugins_dto(kind: plugins::PluginKind) -> serde_json::Value {
    let items: Vec<PluginDto> = plugins::entries(kind)
        .into_iter()
        .map(|e| PluginDto { name: e.name, loaded: e.loaded })
        .collect();
    serde_json::json!({ kind.dir(): items })
}

pub fn check_plugin_dto(kind: plugins::PluginKind, name: &str) -> ActionDto {
    match plugins::check(kind, name) {
        Ok(report) => {
            let _ = audit::record(
                &format!("{}.check", kind.as_str()),
                name,
                &format!("{}：{}", report.ok, report.detail),
            );
            ActionDto { ok: report.ok, detail: report.detail }
        }
        Err(err) => {
            let _ = audit::record(&format!("{}.check", kind.as_str()), name, &err);
            ActionDto { ok: false, detail: err }
        }
    }
}

pub fn load_plugin_dto(kind: plugins::PluginKind, name: &str) -> ActionDto {
    match plugins::set_loaded(kind, name, true) {
        Ok(_) => {
            let _ = audit::record(&format!("{}.load", kind.as_str()), name, "已加载");
            ActionDto { ok: true, detail: "已加载".into() }
        }
        Err(err) => {
            let _ = audit::record(&format!("{}.load", kind.as_str()), name, &err);
            ActionDto { ok: false, detail: err }
        }
    }
}

pub fn remove_plugin_dto(kind: plugins::PluginKind, name: &str) -> ActionDto {
    match plugins::remove(kind, name) {
        Ok(()) => {
            let _ = audit::record(&format!("{}.remove", kind.as_str()), name, "已移除");
            ActionDto { ok: true, detail: "已移除".into() }
        }
        Err(err) => {
            let _ = audit::record(&format!("{}.remove", kind.as_str()), name, &err);
            ActionDto { ok: false, detail: err }
        }
    }
}

pub fn logs_dto() -> LogListDto {
    LogListDto { logs: audit::logs() }
}

pub fn alerts_dto() -> AlertListDto {
    AlertListDto { alerts: audit::alerts() }
}

pub fn scheduler_dto() -> serde_json::Value {
    let cfg = runtime::config();
    serde_json::json!({
        "enabled": cfg.enabled,
        "interval_sec": cfg.interval_sec,
        "records": runtime::tick_records(),
    })
}

pub fn update_scheduler_dto(body: &serde_json::Value) -> ActionDto {
    let Some(enabled) = body.get("enabled").and_then(serde_json::Value::as_bool) else {
        return ActionDto { ok: false, detail: "enabled 必须为布尔值".into() };
    };
    let Some(interval_sec) = body.get("interval_sec").and_then(serde_json::Value::as_u64) else {
        return ActionDto { ok: false, detail: "interval_sec 必须为 1..=86400 的整数（秒）".into() };
    };
    match runtime::update_config(enabled, interval_sec) {
        Ok(cfg) => {
            let _ = audit::record(
                "scheduler.config",
                &format!("enabled={}, interval_sec={}", enabled, interval_sec),
                "配置已保存",
            );
            ActionDto {
                ok: true,
                detail: format!(
                    "已保存：{}，周期 {} 秒",
                    if cfg.enabled { "启用" } else { "停用" },
                    cfg.interval_sec
                ),
            }
        }
        Err(err) => {
            let _ = audit::record("scheduler.config", &body.to_string(), &err);
            ActionDto { ok: false, detail: err }
        }
    }
}

pub fn run_scheduler_dto() -> ActionDto {
    match runtime::execute_once("manual") {
        Ok(record) => ActionDto {
            ok: record["ok"] == true,
            detail: record["detail"].as_str().unwrap_or("已执行").to_string(),
        },
        Err(err) => {
            let _ = audit::alert("scheduler", &err);
            ActionDto { ok: false, detail: err }
        }
    }
}

// ============================================================================
// Python 扩展点协议翻译（D15）：外部协议 ↔ core 领域模型，只在本层完成。
// ============================================================================

/// 与 Python 扩展点交换数据的协议。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// 零依赖标准库 JSON 行协议。
    Json,
    /// Arrow IPC 列式协议（需 PyArrow）。
    ArrowIpc,
}

/// 协议契约错误（充足诊断的最小单元）。
#[derive(Debug, Clone)]
pub struct AclError {
    pub code: &'static str,
    pub message: String,
}

fn bad_payload(message: impl Into<String>) -> AclError {
    AclError { code: "PY_BAD_PAYLOAD", message: message.into() }
}

fn require_str<'a>(
    obj: &'a serde_json::Map<String, serde_json::Value>,
    field: &str,
    idx: usize,
) -> Result<&'a str, AclError> {
    let value = obj.get(field).ok_or_else(|| {
        bad_payload(format!(
            "events[{}].{} 缺失：期望非空字符串，实际字段为 [{}]",
            idx,
            field,
            obj.keys().cloned().collect::<Vec<_>>().join(", ")
        ))
    })?;
    value.as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| {
        bad_payload(format!("events[{}].{} 必须为非空字符串，实际 {}", idx, field, value))
    })
}

fn require_u64(
    obj: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    idx: usize,
    positive: bool,
) -> Result<u64, AclError> {
    let value = obj.get(field).ok_or_else(|| {
        bad_payload(format!(
            "events[{}].{} 缺失：期望{}整数，实际字段为 [{}]",
            idx,
            field,
            if positive { "正" } else { "非负" },
            obj.keys().cloned().collect::<Vec<_>>().join(", ")
        ))
    })?;
    let n = value.as_u64().ok_or_else(|| {
        bad_payload(format!("events[{}].{} 必须为{}整数，实际 {}", idx, field,
            if positive { "正" } else { "非负" }, value))
    })?;
    if positive && n == 0 {
        return Err(bad_payload(format!("events[{}].{} 必须为正整数，实际 0", idx, field)));
    }
    Ok(n)
}

fn parse_payload(
    value: Option<&serde_json::Value>,
    idx: usize,
    field: &str,
) -> Result<Option<monitor_core::Row>, AclError> {
    let Some(value) = value else { return Ok(None) };
    if value.is_null() {
        return Ok(None);
    }
    let obj = value.as_object().ok_or_else(|| {
        bad_payload(format!("events[{}].{} 必须为字符串键值对对象，实际 {}", idx, field, value))
    })?;
    let mut row = monitor_core::Row::new();
    for (k, v) in obj {
        let text = v.as_str().ok_or_else(|| {
            bad_payload(format!("events[{}].{}.{} 必须为字符串，实际 {}", idx, field, k, v))
        })?;
        row.insert(k.clone(), text.to_string());
    }
    Ok(Some(row))
}

/// 将 Python adapter 输出的 JSON 翻译并严格校验为统一变更事件。
pub fn events_from_json(text: &str) -> Result<Vec<monitor_core::event::ChangeEvent>, AclError> {
    use monitor_core::event::{ChangeEvent, EventType};

    let value: serde_json::Value = serde_json::from_str(text.trim())
        .map_err(|e| bad_payload(format!("adapter 输出不是合法 JSON：{}", e)))?;
    let array = value.as_array().ok_or_else(|| {
        bad_payload("adapter 输出必须是统一变更事件的 JSON 数组")
    })?;
    let mut events = Vec::with_capacity(array.len());
    for (idx, item) in array.iter().enumerate() {
        let obj = item.as_object().ok_or_else(|| {
            bad_payload(format!("events[{}] 必须为 JSON 对象，实际 {}", idx, item))
        })?;
        let entity_id = require_str(obj, "entity_id", idx)?.to_string();
        let seq = require_u64(obj, "seq", idx, true)?;
        let event_time = require_u64(obj, "event_time", idx, false)?;
        let source = require_str(obj, "source", idx)?.to_string();
        let entity = obj.get("entity").and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .unwrap_or_else(|| source.clone());
        let event_type = match require_str(obj, "event_type", idx)?.to_ascii_lowercase().as_str() {
            "create" => EventType::Create,
            "update" => EventType::Update,
            "delete" => EventType::Delete,
            other => return Err(bad_payload(format!(
                "events[{}].event_type 必须为 create / update / delete，实际 {}", idx, other
            ))),
        };
        let before = parse_payload(obj.get("before"), idx, "before")?;
        let after = parse_payload(obj.get("after"), idx, "after")?;
        events.push(ChangeEvent {
            entity,
            entity_id,
            event_type,
            before,
            after,
            event_time,
            source,
            seq,
        });
    }
    Ok(events)
}

/// 将 Python 判定器输出的 JSON 翻译为 Verdict。
pub fn verdict_from_json(text: &str) -> Result<monitor_core::evaluator::Verdict, AclError> {
    use monitor_core::evaluator::Verdict;

    let value: serde_json::Value = serde_json::from_str(text.trim())
        .map_err(|e| bad_payload(format!("判定器输出不是合法 JSON：{}", e)))?;
    let obj = value.as_object().ok_or_else(|| {
        bad_payload("判定器输出必须是含 hit 字段的 JSON 对象")
    })?;
    let hit = obj.get("hit").and_then(|v| v.as_bool()).ok_or_else(|| {
        bad_payload("判定器输出缺少布尔字段 hit")
    })?;
    let reason = obj.get("reason").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let evidence = obj.get("evidence")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    Ok(Verdict { hit, reason, evidence })
}

/// 将结果集按协议编码为 Python 侧输入字节流。
pub fn rows_to_payload(rows: &[monitor_core::Row], protocol: Protocol) -> Result<Vec<u8>, AclError> {
    match protocol {
        Protocol::Json => serde_json::to_vec(rows)
            .map_err(|e| bad_payload(format!("结果集 JSON 编码失败：{}", e))),
        Protocol::ArrowIpc => monitor_core::evaluator::encode_arrow_ipc(rows)
            .map_err(|e| bad_payload(format!("结果集 Arrow IPC 编码失败：{}", e))),
    }
}

// ============================================================================
// 视图算子链协议翻译（S4）：外部 JSON ↔ core 静态算子，只在本层完成。
// ============================================================================

use monitor_core::view::Operator;
use serde_json::{json, Value};

/// 算子类型标签（供门禁与展示使用，避免外部泄漏 core 内部枚举名）。
pub fn operator_kind(op: &Operator) -> &'static str {
    match op {
        Operator::FoldLatest => "FoldLatest",
        Operator::Filter { .. } => "Filter",
        Operator::WindowAgg { .. } => "WindowAgg",
        Operator::Compare { .. } => "Compare",
        Operator::Join { .. } => "Join",
    }
}

/// 算子链 → JSON 协议表达。
pub fn operators_to_json(ops: &[Operator]) -> Vec<Value> {
    ops.iter()
        .map(|op| match op {
            Operator::FoldLatest => json!({ "type": "FoldLatest" }),
            Operator::Filter { field, equals } => {
                json!({ "type": "Filter", "field": field, "equals": equals })
            }
            Operator::WindowAgg { window_sec, metric } => {
                json!({ "type": "WindowAgg", "window_sec": window_sec, "metric": metric })
            }
            Operator::Compare { source_a, source_b, field } => {
                json!({ "type": "Compare", "source_a": source_a, "source_b": source_b, "field": field })
            }
            Operator::Join { right_source, entity_field } => {
                json!({ "type": "Join", "right_source": right_source, "entity_field": entity_field })
            }
        })
        .collect()
}

fn require_field<'a>(obj: &'a serde_json::Map<String, Value>, key: &str, idx: usize, op: &str) -> Result<&'a str, AclError> {
    obj.get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| bad_payload(format!("operators[{}] ({}) 缺少字符串字段 {}", idx, op, key)))
}

/// JSON 协议表达 → 静态算子链（未知算子在此处即拒绝，保证白名单边界）。
pub fn operators_from_json(value: &Value) -> Result<Vec<Operator>, AclError> {
    let array = value.as_array().ok_or_else(|| {
        bad_payload("operators 必须是 JSON 数组")
    })?;
    let mut ops = Vec::with_capacity(array.len());
    for (idx, item) in array.iter().enumerate() {
        let obj = item.as_object().ok_or_else(|| {
            bad_payload(format!("operators[{}] 必须是 JSON 对象", idx))
        })?;
        let kind = require_field(obj, "type", idx, "<unknown>")?;
        let op = match kind {
            "FoldLatest" => Operator::FoldLatest,
            "Filter" => Operator::Filter {
                field: require_field(obj, "field", idx, kind)?.into(),
                equals: require_field(obj, "equals", idx, kind)?.into(),
            },
            "WindowAgg" => Operator::WindowAgg {
                window_sec: obj.get("window_sec").and_then(|v| v.as_u64()).ok_or_else(|| {
                    bad_payload(format!("operators[{}] (WindowAgg) 缺少非负整数字段 window_sec", idx))
                })?,
                metric: require_field(obj, "metric", idx, kind)?.into(),
            },
            "Compare" => Operator::Compare {
                source_a: require_field(obj, "source_a", idx, kind)?.into(),
                source_b: require_field(obj, "source_b", idx, kind)?.into(),
                field: require_field(obj, "field", idx, kind)?.into(),
            },
            "Join" => Operator::Join {
                right_source: require_field(obj, "right_source", idx, kind)?.into(),
                entity_field: require_field(obj, "entity_field", idx, kind)?.into(),
            },
            other => return Err(bad_payload(format!(
                "operators[{}] 算子 {} 不在静态算子白名单内（FoldLatest / Filter / WindowAgg / Compare / Join）",
                idx, other
            ))),
        };
        ops.push(op);
    }
    Ok(ops)
}
