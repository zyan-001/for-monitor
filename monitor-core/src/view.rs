//! 视图层（D1 / D12）：惰性求值的静态算子链，即「统一查询语言」。
//!
//! 视图只存查询定义，不预计算；不允许 agent 自定义新算子，
//! 定制逻辑下沉到 Python 判定器层。

use crate::event::{fold_latest_all, ChangeEvent, EventType, Payload};
use crate::trace::{EvaluationTrace, TraceEdge, TraceNode, TraceNodeKind, TraceTable};
use crate::Row;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// 静态算子集（可组合、可回放、可下沉）。
#[derive(Debug, Clone, PartialEq)]
pub enum Operator {
    /// 把混合事件流折叠为每个实体当前状态。
    FoldLatest,
    /// 只保留满足业务条件的行。
    Filter { field: String, equals: String },
    /// 按业务时间窗口统计事件数量。
    WindowAgg { window_sec: u64, metric: String },
    /// 跨源对账：计算两个来源同一实体的不一致率。
    Compare { source_a: String, source_b: String, field: String },
    /// 按稳定主键把当前行与右侧来源的最新状态关联。
    Join { right_source: String, entity_field: String },
}

/// 视图定义（惰性：构造时不触发计算）。
#[derive(Debug, Clone)]
pub struct View {
    pub name: String,
    pub source: String,
    pub operators: Vec<Operator>,
    read_counter: Arc<AtomicUsize>,
}

/// 把一条事件的状态负载展开为结果行，并附加稳定主键。
fn event_to_row(event: &ChangeEvent) -> Row {
    let mut row = event.after.clone().unwrap_or_default();
    row.insert("entity_id".to_string(), event.entity_id.clone());
    row
}

/// 读取事件在指定字段上的值（优先状态负载，其次事件自带元数据）。
fn event_field(event: &ChangeEvent, field: &str) -> Option<String> {
    if let Some(value) = event.after.as_ref().and_then(|p| p.get(field)) {
        return Some(value.clone());
    }
    match field {
        "entity_id" => Some(event.entity_id.clone()),
        "source" => Some(event.source.clone()),
        "event_time" => Some(event.event_time.to_string()),
        _ => None,
    }
}

/// 跨源对账：每个来源各自折叠到最新状态，再按 entity_id 配对计算不一致率。
fn compare_events(
    events: &[ChangeEvent],
    source_a: &str,
    source_b: &str,
    field: &str,
) -> Row {
    let mut latest: BTreeMap<(String, String), &ChangeEvent> = BTreeMap::new();
    for event in events {
        if event.source != source_a && event.source != source_b {
            continue;
        }
        latest
            .entry((event.entity_id.clone(), event.source.clone()))
            .and_modify(|current| {
                if (event.seq, event.event_time) > (current.seq, current.event_time) {
                    *current = event;
                }
            })
            .or_insert(event);
    }

    let mut by_entity: BTreeMap<&str, Vec<&ChangeEvent>> = BTreeMap::new();
    for (_, event) in latest {
        if event.event_type == EventType::Delete {
            continue;
        }
        by_entity.entry(event.entity_id.as_str()).or_default().push(event);
    }

    let mut paired = 0usize;
    let mut mismatched = 0usize;
    for group in by_entity.values() {
        let x = group.iter().copied().find(|e| e.source == source_a);
        let y = group.iter().copied().find(|e| e.source == source_b);
        if let (Some(x), Some(y)) = (x, y) {
            paired += 1;
            if event_field(x, field) != event_field(y, field) {
                mismatched += 1;
            }
        }
    }

    let rate = if paired == 0 {
        "0".to_string()
    } else {
        format!("{}", mismatched as f64 / paired as f64)
    };
    let mut row = Row::new();
    row.insert("inconsistency_rate".to_string(), rate);
    row
}

/// 把负载展开为可读的 `k=v · k=v` 形式，用于原始事件表展示。
fn payload_display(payload: Option<&Payload>) -> String {
    match payload {
        Some(map) if !map.is_empty() => map
            .iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect::<Vec<_>>()
            .join(" · "),
        _ => "—".to_string(),
    }
}

/// 原始事件表：保留统一变更事件契约的完整字段。
fn event_table(events: &[&ChangeEvent]) -> TraceTable {
    let rows: Vec<Row> = events
        .iter()
        .map(|e| {
            let mut row = Row::new();
            row.insert("entity_id".into(), e.entity_id.clone());
            row.insert("seq".into(), e.seq.to_string());
            row.insert("event_time".into(), e.event_time.to_string());
            row.insert("event_type".into(), format!("{:?}", e.event_type));
            row.insert("before".into(), payload_display(e.before.as_ref()));
            row.insert("after".into(), payload_display(e.after.as_ref()));
            row.insert("source".into(), e.source.clone());
            row
        })
        .collect();
    TraceTable::from_rows(&rows)
}

/// adapter 清洗赋值后的统一行表：把 after 负载展开为业务列，并附带事件元数据。
fn normalized_table(events: &[ChangeEvent]) -> TraceTable {
    let rows: Vec<Row> = events
        .iter()
        .map(|e| {
            let mut row = e.after.clone().unwrap_or_default();
            row.insert("entity_id".into(), e.entity_id.clone());
            row.insert("seq".into(), e.seq.to_string());
            row.insert("event_time".into(), e.event_time.to_string());
            row.insert("event_type".into(), format!("{:?}", e.event_type));
            row.insert("source".into(), e.source.clone());
            row
        })
        .collect();
    TraceTable::from_rows(&rows)
}

/// 按稳定主键把当前行与右侧来源的最新状态关联；不引入未匹配的幽灵行。
fn join_rows(
    events: &[ChangeEvent],
    rows: Vec<Row>,
    right_source: &str,
    entity_field: &str,
) -> Vec<Row> {
    let right_events: Vec<ChangeEvent> = events
        .iter()
        .filter(|e| e.source == right_source)
        .cloned()
        .collect();
    let latest = fold_latest_all(&right_events);
    let mut right_by_id: BTreeMap<String, Row> = BTreeMap::new();
    for (id, event) in latest {
        if event.event_type == EventType::Delete {
            continue;
        }
        let mut right_row = event.after.clone().unwrap_or_default();
        right_row.insert("entity_id".to_string(), id.to_string());
        right_by_id.insert(id.to_string(), right_row);
    }

    rows.into_iter()
        .map(|mut row| {
            if let Some(key) = row.get(entity_field).cloned() {
                if let Some(right_row) = right_by_id.get(&key) {
                    for (field, value) in right_row {
                        if field != "entity_id" {
                            row.insert(field.clone(), value.clone());
                        }
                    }
                }
            }
            row
        })
        .collect()
}

fn operator_label(operator: &Operator, now: u64) -> (String, Vec<String>, String) {
    match operator {
        Operator::FoldLatest => (
            "FoldLatest 折叠".into(),
            vec!["按 entity_id 取 max(seq)".into(), "Delete 不产出状态行".into()],
            "状态行".into(),
        ),
        Operator::Filter { field, equals } => (
            format!("Filter {}", field),
            vec![format!("{} = {}", field, equals)],
            "过滤结果".into(),
        ),
        Operator::WindowAgg { window_sec, metric } => (
            format!("WindowAgg {}s", window_sec),
            vec![
                format!("({},{}]", now.saturating_sub(*window_sec), now),
                format!("metric = {}", metric),
            ],
            "单行指标".into(),
        ),
        Operator::Compare { source_a, source_b, field } => (
            "Compare 跨源对账".into(),
            vec![format!("{} vs {}", source_a, source_b), format!("field = {}", field)],
            "对账指标".into(),
        ),
        Operator::Join { right_source, entity_field } => (
            "Join 关联明细".into(),
            vec![format!("right = {}", right_source), format!("on {} = entity_id", entity_field)],
            "关联明细行".into(),
        ),
    }
}

impl View {
    pub fn new(name: &str, source: &str, operators: Vec<Operator>) -> Self {
        Self {
            name: name.to_string(),
            source: source.to_string(),
            operators,
            read_counter: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// 求值时才读取事件并依次执行算子链。
    pub fn evaluate(&self, events: &[ChangeEvent], now: u64) -> Vec<Row> {
        self.evaluate_with_trace(events, now).result
    }

    /// 求值并产出完整执行轨迹（每一步真实的输入/输出与数据流转）。
    pub fn evaluate_with_trace(&self, events: &[ChangeEvent], now: u64) -> EvaluationTrace {
        self.read_counter.fetch_add(1, Ordering::SeqCst);

        let mut nodes: Vec<TraceNode> = Vec::new();
        let mut edges: Vec<TraceEdge> = Vec::new();
        let mut source_names: Vec<String> = Vec::new();

        // 1) 来源节点 + adapter 节点：按事件真实来源分组，合并后做清洗赋值。
        let mut by_source: BTreeMap<&str, Vec<&ChangeEvent>> = BTreeMap::new();
        for event in events {
            by_source.entry(event.source.as_str()).or_default().push(event);
        }
        let all_refs: Vec<&ChangeEvent> = events.iter().collect();
        let raw_table = event_table(&all_refs);

        for (idx, (source, group)) in by_source.iter().enumerate() {
            let id = format!("source_{}", idx);
            source_names.push((*source).to_string());
            let alternative = source.contains("日志");
            nodes.push(TraceNode {
                id: id.clone(),
                kind: TraceNodeKind::Source,
                title: (*source).to_string(),
                fields: vec![
                    format!("{} 条变更事件", group.len()),
                    "entity_id · seq · event_time".into(),
                ],
                input: None,
                output: event_table(group),
            });
            edges.push(TraceEdge {
                from: id.clone(),
                to: "adapter".into(),
                label: if alternative { "日志重建" } else { "变更事件" }.into(),
                alternative,
            });
        }
        if by_source.is_empty() {
            source_names.push(self.source.clone());
            nodes.push(TraceNode {
                id: "source_0".into(),
                kind: TraceNodeKind::Source,
                title: self.source.clone(),
                fields: vec!["0 条变更事件".into()],
                input: None,
                output: TraceTable::from_rows(&[]),
            });
            edges.push(TraceEdge {
                from: "source_0".into(),
                to: "adapter".into(),
                label: "变更事件".into(),
                alternative: false,
            });
        }

        let mut biz_fields: BTreeSet<String> = BTreeSet::new();
        for event in events {
            if let Some(after) = &event.after {
                for key in after.keys() {
                    biz_fields.insert(key.clone());
                }
            }
        }
        let adapter_output = normalized_table(events);
        let adapter_fields = vec![
            "entity_id · seq · event_time · event_type".into(),
            if biz_fields.is_empty() {
                "无业务负载".into()
            } else {
                format!("after → {}", biz_fields.into_iter().collect::<Vec<_>>().join(" · "))
            },
        ];
        nodes.push(TraceNode {
            id: "adapter".into(),
            kind: TraceNodeKind::Adapter,
            title: format!("{} adapter", self.source),
            fields: adapter_fields,
            input: Some(raw_table),
            output: adapter_output.clone(),
        });

        // 2) 依次执行算子并捕获每一步真实输入/输出。
        let mut stream: Vec<ChangeEvent> = events.to_vec();
        let mut rows: Vec<Row> = Vec::new();
        let mut rows_are_events = true;
        let mut current_table = adapter_output;
        let mut prev_id = "adapter".into();

        for (idx, operator) in self.operators.iter().enumerate() {
            let (title, fields, _out_label) = operator_label(operator, now);
            let edge_label = if idx == 0 {
                "统一变更事件".to_string()
            } else {
                operator_label(&self.operators[idx - 1], now).2
            };
            let input = current_table.clone();

            match operator {
                Operator::FoldLatest => {
                    let latest = fold_latest_all(&stream);
                    stream = latest
                        .into_values()
                        .filter(|e| e.event_type != EventType::Delete)
                        .cloned()
                        .collect();
                    rows = stream.iter().map(event_to_row).collect();
                    rows_are_events = true;
                    current_table = normalized_table(&stream);
                }
                Operator::Filter { field, equals } => {
                    if rows_are_events {
                        stream.retain(|e| event_field(e, field).as_deref() == Some(equals.as_str()));
                        rows = stream.iter().map(event_to_row).collect();
                        current_table = normalized_table(&stream);
                    } else {
                        rows.retain(|row| row.get(field).map(String::as_str) == Some(equals.as_str()));
                        current_table = TraceTable::from_rows(&rows);
                    }
                }
                Operator::WindowAgg { window_sec, metric } => {
                    // 业务时间 event_time / now / window_sec 统一为秒，窗口为左开右闭 (now - window_sec, now]。
                    let start = now.saturating_sub(*window_sec);
                    let count = stream
                        .iter()
                        .filter(|e| e.event_time > start && e.event_time <= now)
                        .count();
                    let mut row = Row::new();
                    row.insert("count".to_string(), count.to_string());
                    row.insert("metric".to_string(), metric.clone());
                    rows = vec![row];
                    rows_are_events = false;
                    current_table = TraceTable::from_rows(&rows);
                }
                Operator::Compare { source_a, source_b, field } => {
                    rows = vec![compare_events(&stream, source_a, source_b, field)];
                    rows_are_events = false;
                    current_table = TraceTable::from_rows(&rows);
                }
                Operator::Join { right_source, entity_field } => {
                    rows = join_rows(events, rows, right_source, entity_field);
                    rows_are_events = false;
                    current_table = TraceTable::from_rows(&rows);
                }
            }

            let id = format!("op_{}", idx);
            nodes.push(TraceNode {
                id: id.clone(),
                kind: TraceNodeKind::Operator,
                title,
                fields,
                input: Some(input),
                output: current_table.clone(),
            });
            edges.push(TraceEdge {
                from: prev_id,
                to: id.clone(),
                label: edge_label,
                alternative: false,
            });
            prev_id = id;
        }

        let last_label = if self.operators.is_empty() {
            "统一变更事件".into()
        } else {
            operator_label(self.operators.last().unwrap(), now).2
        };
        edges.push(TraceEdge {
            from: prev_id,
            to: "output".into(),
            label: last_label,
            alternative: false,
        });
        nodes.push(TraceNode {
            id: "output".into(),
            kind: TraceNodeKind::Output,
            title: self.name.clone(),
            fields: current_table.columns.clone(),
            input: Some(current_table.clone()),
            output: current_table,
        });

        EvaluationTrace {
            view_name: self.name.clone(),
            source_names,
            nodes,
            edges,
            result: rows,
        }
    }

    /// 数据源被读取的次数（用于验证「定义不触发计算」）。
    pub fn read_count(&self) -> usize {
        self.read_counter.load(Ordering::SeqCst)
    }
}
