//! 深模块：视图目录与数据源接入。
//!
//! 对外只暴露 `all()` / `events_for(id)` / `events_for_source(name)` / `source_names()`，
//! 隐藏「内置表如何构造、CDC 与日志重建两条路径如何分流、Python adapter 如何接入、
//! 跨源事件如何汇合」等全部复杂度。内置样例与 S4 持久化定义在此统一合并。

use crate::{acl, plugins, python, registry};
use monitor_core::adapter::{InMemoryTable, TableAdapter};
use monitor_core::event::ChangeEvent;
use monitor_core::view::{Operator, View};
use std::collections::{BTreeMap, BTreeSet};

/// 视图规格：业务标识 + 惰性视图定义 + 实际依赖的数据来源集合。
#[derive(Debug, Clone)]
pub struct ViewSpec {
    pub id: String,
    pub name: String,
    pub description: String,
    pub view: View,
    pub sources: BTreeSet<String>,
}

/// 统一的评估基准时间（业务秒），保证结果可重复、可对账。
pub fn now_sec() -> u64 {
    3600
}

fn payload(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// 判责引擎业务事实：L-1 改判、L-3 撤销、L-4 有责。
fn verdict_table(supports_cdc: bool) -> InMemoryTable {
    let mut t = InMemoryTable::new("判责引擎", supports_cdc);
    t.create("L-1", payload(&[("verdict", "有责"), ("amount", "5000")]), 100);
    t.update("L-1", payload(&[("verdict", "无责"), ("amount", "5000")]), 200);
    t.create("L-2", payload(&[("verdict", "无责"), ("amount", "3200")]), 110);
    t.create("L-3", payload(&[("verdict", "有责"), ("amount", "8000")]), 120);
    t.delete("L-3", 250);
    t.create("L-4", payload(&[("verdict", "有责"), ("amount", "12000")]), 300);
    t
}

fn human_table() -> InMemoryTable {
    let mut t = InMemoryTable::new("人工认定", true);
    t.create("L-1", payload(&[("verdict", "有责")]), 210);
    t.create("L-2", payload(&[("verdict", "无责")]), 220);
    t.create("L-4", payload(&[("verdict", "有责")]), 310);
    t
}

fn order_table() -> InMemoryTable {
    let mut t = InMemoryTable::new("订单", true);
    t.create("L-1", payload(&[("order_id", "O-101"), ("amount", "5000")]), 100);
    t.create("L-2", payload(&[("order_id", "O-102"), ("amount", "3200")]), 110);
    t.create("L-4", payload(&[("order_id", "O-103"), ("amount", "12000")]), 300);
    t
}

fn poll(table: InMemoryTable) -> Vec<ChangeEvent> {
    TableAdapter::new(table).poll()
}

/// 内置来源 → 真实变更事件（CDC 或日志重建两条路径）。
fn builtin_source_events(name: &str) -> Option<Vec<ChangeEvent>> {
    match name {
        "判责引擎CDC" => Some(poll(verdict_table(true))),
        "判责引擎日志" => Some(poll(verdict_table(false))),
        "人工认定CDC" => Some(poll(human_table())),
        "订单CDC" => Some(poll(order_table())),
        _ => None,
    }
}

/// 已注册的全部来源名称（内置 + 已加载 adapter + 命令行注册来源），不触发脚本执行。
pub fn source_names() -> BTreeSet<String> {
    let mut names: BTreeSet<String> = registry::BUILTIN_SOURCES.iter().map(|s| s.to_string()).collect();
    names.extend(plugins::loaded_sources());
    if let Ok(reg) = registry::load() {
        for src in &reg.sources {
            names.insert(src.name.clone());
        }
    }
    names
}

/// 取某个已注册来源的真实变更事件流。
/// 已加载 adapter 优先；其余内置来源由内置表构造；命令行注册来源走 Python adapter。
pub fn events_for_source(name: &str) -> Option<Vec<ChangeEvent>> {
    if let Some(entry) = plugins::adapter_for_source(name) {
        let context = serde_json::json!({ "source": name }).to_string();
        return plugins::run_adapter(&entry, &context).ok();
    }
    if let Some(events) = builtin_source_events(name) {
        return Some(events);
    }
    let reg = registry::load().ok()?;
    let def = reg.sources.iter().find(|s| s.name == name)?;
    let spec = python::registered().into_iter().find(|e| e.name == def.adapter)?;
    python::run_adapter(&spec, &def.context).ok()
}

fn source_set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

/// 内置样例视图定义（sources 显式声明实际依赖的数据来源）。
fn builtin_views() -> Vec<ViewSpec> {
    vec![
        ViewSpec {
            id: "current-verdict".into(),
            name: "当前判责状态".into(),
            description: "每个责任单的最新判责结论".into(),
            view: View::new("当前判责状态", "判责结果", vec![Operator::FoldLatest]),
            sources: source_set(&["判责引擎CDC"]),
        },
        ViewSpec {
            id: "verdict-trend".into(),
            name: "最近一小时判责量".into(),
            description: "按业务时间统计窗口内判责量".into(),
            view: View::new(
                "最近一小时判责量",
                "判责结果",
                vec![Operator::WindowAgg { window_sec: 3600, metric: "判责量".into() }],
            ),
            sources: source_set(&["判责引擎日志"]),
        },
        ViewSpec {
            id: "inconsistency".into(),
            name: "引擎与人工不一致率".into(),
            description: "跨源对账：验证判责引擎结论".into(),
            view: View::new(
                "引擎与人工不一致率",
                "判责结果",
                vec![Operator::Compare {
                    source_a: "判责引擎CDC".into(),
                    source_b: "人工认定CDC".into(),
                    field: "verdict".into(),
                }],
            ),
            sources: source_set(&["判责引擎CDC", "人工认定CDC"]),
        },
        ViewSpec {
            id: "fine-detail".into(),
            name: "罚款明细".into(),
            description: "有责责任单对应的订单金额与罚款依据".into(),
            view: View::new(
                "罚款明细",
                "判责结果",
                vec![
                    Operator::Filter { field: "source".into(), equals: "判责引擎CDC".into() },
                    Operator::FoldLatest,
                    Operator::Filter { field: "verdict".into(), equals: "有责".into() },
                    Operator::Join { right_source: "订单CDC".into(), entity_field: "entity_id".into() },
                ],
            ),
            sources: source_set(&["判责引擎CDC", "订单CDC"]),
        },
    ]
}

/// 视图算子链中显式引用的全部来源。
fn operator_sources(operators: &[Operator]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for op in operators {
        match op {
            Operator::Compare { source_a, source_b, .. } => {
                names.insert(source_a.clone());
                names.insert(source_b.clone());
            }
            Operator::Join { right_source, .. } => {
                names.insert(right_source.clone());
            }
            Operator::Filter { field, equals } if field == "source" => {
                names.insert(equals.clone());
            }
            _ => {}
        }
    }
    names
}

/// 已注册的全部视图清单：内置 + 持久化自定义（只读定义，不触发求值）。
pub fn all() -> Vec<ViewSpec> {
    let mut specs = builtin_views();
    if let Ok(reg) = registry::load() {
        for def in &reg.views {
            let Ok(operators) = acl::operators_from_json(&serde_json::Value::Array(def.operators.clone())) else {
                continue;
            };
            let mut sources = operator_sources(&operators);
            sources.insert(def.source.clone());
            specs.push(ViewSpec {
                id: def.id.clone(),
                name: def.name.clone(),
                description: def.description.clone(),
                view: View::new(&def.name, &def.source, operators),
                sources,
            });
        }
    }
    specs
}

/// 视图实际依赖的数据来源集合（主来源 + 算子内显式来源）。
pub fn referenced_sources(spec: &ViewSpec) -> BTreeSet<String> {
    spec.sources.clone()
}

/// 视图的主数据来源（用于门禁 G5 的来源边界校验）。
pub fn primary_source(spec: &ViewSpec) -> &str {
    spec.sources.iter().next().map(String::as_str).unwrap_or("")
}

/// 取某视图对应的真实变更事件流（每次重新采集，保证无状态快照重算）。
pub fn events_for(id: &str) -> Option<Vec<ChangeEvent>> {
    let spec = all().into_iter().find(|s| s.id == id)?;
    let mut events = Vec::new();
    for name in &spec.sources {
        events.extend(events_for_source(name)?);
    }
    Some(events)
}

/// 供 runtime 使用的「来源 → 事件」快照，不重复采集同一来源。
pub fn collect_sources(names: &BTreeSet<String>) -> BTreeMap<String, Vec<ChangeEvent>> {
    let mut collected = BTreeMap::new();
    for name in names {
        if let Some(events) = events_for_source(name) {
            collected.insert(name.clone(), events);
        }
    }
    collected
}

/// 从已采集快照组装视图事件流，缺失来源再按需回退采集。
pub fn events_for_from(id: &str, snapshot: &BTreeMap<String, Vec<ChangeEvent>>) -> Option<Vec<ChangeEvent>> {
    let spec = all().into_iter().find(|s| s.id == id)?;
    let mut events = Vec::new();
    for name in &spec.sources {
        if let Some(part) = snapshot.get(name) {
            events.extend(part.iter().cloned());
        } else {
            events.extend(events_for_source(name)?);
        }
    }
    Some(events)
}
