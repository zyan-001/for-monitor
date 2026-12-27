#![allow(non_snake_case)]
//! 执行轨迹业务功能测试：流程图必须来自真实求值过程，而非手工定制。

use monitor_core::event::{ChangeEvent, EventType, Payload};
use monitor_core::trace::{TraceNodeKind, TraceTable};
use monitor_core::view::{Operator, View};
use std::collections::BTreeMap;

fn event(entity_id: &str, event_type: EventType, after: Option<Payload>, event_time: u64, seq: u64, source: &str) -> ChangeEvent {
    ChangeEvent {
        entity: "判责结果".into(),
        entity_id: entity_id.into(),
        event_type,
        before: None,
        after,
        event_time,
        source: source.into(),
        seq,
    }
}

fn payload(pairs: &[(&str, &str)]) -> Payload {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>()
}

fn row_of(table: &TraceTable, column: &str, value: &str) -> Option<usize> {
    table.rows.iter().position(|r| r.get(column).map(String::as_str) == Some(value))
}

#[test]
fn 改判轨迹中折叠步骤的输出应反映最新结论且排除已撤销实体() {
    let events = vec![
        event("L-1", EventType::Create, Some(payload(&[("verdict", "有责")])), 100, 1, "判责引擎CDC"),
        event("L-1", EventType::Update, Some(payload(&[("verdict", "无责")])), 200, 2, "判责引擎CDC"),
        event("L-3", EventType::Create, Some(payload(&[("verdict", "有责")])), 150, 1, "判责引擎CDC"),
        event("L-3", EventType::Delete, None, 250, 2, "判责引擎CDC"),
    ];
    let view = View::new("当前判责状态", "判责结果", vec![Operator::FoldLatest]);

    let trace = view.evaluate_with_trace(&events, 300);

    let fold = trace.nodes.iter().find(|n| n.kind == TraceNodeKind::Operator).expect("应存在折叠算子节点");
    assert_eq!(fold.output.rows.len(), 1, "撤销后只剩一个实体");
    assert_eq!(row_of(&fold.output, "entity_id", "L-1"), Some(0));
    assert_eq!(fold.output.rows[0].get("verdict").map(String::as_str), Some("无责"), "改判后应为无责");
    assert_eq!(row_of(&fold.output, "entity_id", "L-3"), None, "已撤销实体不应出现在当前状态");
}

#[test]
fn 轨迹中每一步的输出必须等于下一步的输入() {
    let events = vec![
        event("L-1", EventType::Create, Some(payload(&[("verdict", "有责")])), 100, 1, "判责引擎CDC"),
        event("L-2", EventType::Create, Some(payload(&[("verdict", "无责")])), 110, 1, "判责引擎CDC"),
        event("L-3", EventType::Create, Some(payload(&[("verdict", "有责")])), 120, 1, "判责引擎CDC"),
    ];
    let view = View::new(
        "有责判责清单",
        "判责结果",
        vec![
            Operator::FoldLatest,
            Operator::Filter { field: "verdict".into(), equals: "有责".into() },
        ],
    );

    let trace = view.evaluate_with_trace(&events, 300);

    assert!(trace.nodes.len() >= 5, "应包含来源、adapter、两个算子与输出");
    for pair in trace.nodes.windows(2) {
        assert_eq!(Some(&pair[0].output), pair[1].input.as_ref(), "节点 {} → {} 的数据流必须连续", pair[0].id, pair[1].id);
    }
}

#[test]
fn 轨迹的最终结果必须与直接求值完全一致() {
    let events = vec![
        event("L-1", EventType::Create, Some(payload(&[("verdict", "有责")])), 100, 1, "判责引擎CDC"),
        event("L-1", EventType::Update, Some(payload(&[("verdict", "无责")])), 200, 2, "判责引擎CDC"),
    ];
    let view = View::new(
        "有责判责清单",
        "判责结果",
        vec![
            Operator::FoldLatest,
            Operator::Filter { field: "verdict".into(), equals: "有责".into() },
        ],
    );

    let trace = view.evaluate_with_trace(&events, 300);
    let direct = view.evaluate(&events, 300);

    assert_eq!(trace.result, direct);
    assert_eq!(view.read_count(), 2, "两次求值各读取一次数据源");
}

#[test]
fn 窗口统计轨迹记录窗口前后的真实行数与计数值() {
    let events = vec![
        event("L-1", EventType::Create, Some(payload(&[("verdict", "有责")])), 100, 1, "判责结果日志"),
        event("L-2", EventType::Create, Some(payload(&[("verdict", "无责")])), 200, 1, "判责结果日志"),
        event("L-3", EventType::Create, Some(payload(&[("verdict", "有责")])), 4000, 1, "判责结果日志"),
    ];
    let view = View::new(
        "最近一小时判责量",
        "判责结果",
        vec![Operator::WindowAgg { window_sec: 3600, metric: "判责量".into() }],
    );

    let trace = view.evaluate_with_trace(&events, 3600);
    let agg = trace.nodes.iter().find(|n| n.kind == TraceNodeKind::Operator).expect("应存在窗口算子节点");

    assert_eq!(agg.input.as_ref().expect("应有输入表").rows.len(), 3, "输入为窗口前的全部事件行");
    assert_eq!(agg.output.rows.len(), 1);
    assert_eq!(agg.output.rows[0].get("count").map(String::as_str), Some("2"), "窗口 (0,3600] 内只有两条");
    assert_eq!(agg.output.rows[0].get("metric").map(String::as_str), Some("判责量"));
}

#[test]
fn 多来源事件在轨迹中产生多个来源节点并汇入同一个adapter() {
    let events = vec![
        event("L-1", EventType::Create, Some(payload(&[("verdict", "无责")])), 100, 1, "判责引擎CDC"),
        event("L-1", EventType::Create, Some(payload(&[("verdict", "有责")])), 110, 1, "人工认定ODS"),
    ];
    let view = View::new(
        "引擎与人工不一致率",
        "判责结果",
        vec![Operator::Compare {
            source_a: "判责引擎CDC".into(),
            source_b: "人工认定ODS".into(),
            field: "verdict".into(),
        }],
    );

    let trace = view.evaluate_with_trace(&events, 300);
    let sources: Vec<_> = trace.nodes.iter().filter(|n| n.kind == TraceNodeKind::Source).collect();
    let adapter = trace.nodes.iter().find(|n| n.kind == TraceNodeKind::Adapter).expect("应存在 adapter 节点");

    assert_eq!(sources.len(), 2, "每个真实来源产出一个来源节点");
    assert_eq!(trace.edges.iter().filter(|e| e.to == adapter.id).count(), 2, "两个来源都汇入 adapter");
    assert!(adapter.output.columns.contains(&"entity_id".to_string()));
    assert!(adapter.output.columns.contains(&"seq".to_string()));
    assert!(adapter.output.columns.contains(&"event_time".to_string()));
    assert_eq!(trace.result[0].get("inconsistency_rate").map(String::as_str), Some("1"));
}
