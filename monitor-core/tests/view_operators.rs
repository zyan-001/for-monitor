#![allow(non_snake_case)]
//! M2 业务功能测试：视图层静态算子链（AC-M2-2..6）。

use monitor_core::event::{ChangeEvent, EventType, Payload};
use monitor_core::view::{Operator, View};
use std::collections::BTreeMap;

fn event(entity_id: &str, event_type: EventType, after: Option<Payload>, event_time: u64, seq: u64) -> ChangeEvent {
    ChangeEvent {
        entity: "判责结果".into(),
        entity_id: entity_id.into(),
        event_type,
        before: None,
        after,
        event_time,
        source: "判责引擎".into(),
        seq,
    }
}

fn payload(verdict: &str) -> Payload {
    let mut m = BTreeMap::new();
    m.insert("verdict".into(), verdict.into());
    m
}

#[test]
fn ac_m2_2_过滤算子只保留满足业务条件的实体状态() {
    let events = vec![
        event("L-1", EventType::Create, Some(payload("有责")), 100, 1),
        event("L-2", EventType::Create, Some(payload("无责")), 100, 1),
        event("L-3", EventType::Create, Some(payload("有责")), 100, 1),
    ];
    let view = View::new(
        "有责判责清单",
        "判责结果",
        vec![
            Operator::FoldLatest,
            Operator::Filter { field: "verdict".into(), equals: "有责".into() },
        ],
    );

    let rows = view.evaluate(&events, 1000);

    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.get("verdict").map(String::as_str) == Some("有责")));
}

#[test]
fn ac_m2_3_窗口统计算子能按业务时间算出最近一小时判责量() {
    // 业务时间统一为秒；窗口 (0, 3600] 内两条，4000 秒发生的事件在窗口外。
    let events = vec![
        event("L-1", EventType::Create, Some(payload("有责")), 900, 1),
        event("L-2", EventType::Create, Some(payload("无责")), 1800, 1),
        event("L-3", EventType::Create, Some(payload("有责")), 4000, 1),
    ];
    let view = View::new(
        "最近一小时判责量",
        "判责结果",
        vec![Operator::WindowAgg { window_sec: 3600, metric: "判责量".into() }],
    );

    let rows = view.evaluate(&events, 3600);

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("count").map(String::as_str), Some("2"));
}

#[test]
fn ac_m2_4_跨源对账算子能算出引擎判责与人工认定的不一致率() {
    let mut from_engine = event("L-1", EventType::Create, Some(payload("有责")), 100, 1);
    from_engine.source = "判责引擎".into();
    let mut from_human_l1 = event("L-1", EventType::Create, Some(payload("无责")), 100, 1);
    from_human_l1.source = "人工认定".into();
    let mut from_engine_l2 = event("L-2", EventType::Create, Some(payload("有责")), 100, 1);
    from_engine_l2.source = "判责引擎".into();
    let mut from_human_l2 = event("L-2", EventType::Create, Some(payload("有责")), 100, 1);
    from_human_l2.source = "人工认定".into();
    let events = vec![from_engine, from_human_l1, from_engine_l2, from_human_l2];
    let view = View::new(
        "引擎与人工不一致率",
        "判责结果",
        vec![Operator::Compare {
            source_a: "判责引擎".into(),
            source_b: "人工认定".into(),
            field: "verdict".into(),
        }],
    );

    let rows = view.evaluate(&events, 1000);

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("inconsistency_rate").map(String::as_str), Some("0.5"));
}

#[test]
fn ac_m2_5_算子可链式组合_过滤后再窗口统计结果符合业务预期() {
    let events = vec![
        event("L-1", EventType::Create, Some(payload("有责")), 1000, 1),
        event("L-2", EventType::Create, Some(payload("无责")), 1100, 1),
        event("L-3", EventType::Create, Some(payload("有责")), 1200, 1),
        event("L-4", EventType::Create, Some(payload("有责")), 9000, 1),
    ];
    let view = View::new(
        "最近一小时有责量",
        "判责结果",
        vec![
            Operator::Filter { field: "verdict".into(), equals: "有责".into() },
            Operator::WindowAgg { window_sec: 3600, metric: "有责量".into() },
        ],
    );

    let rows = view.evaluate(&events, 3600);

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("count").map(String::as_str), Some("2"));
}

#[test]
fn ac_m2_6_视图定义本身不触发计算_只在求值时读取数据源() {
    let events = vec![
        event("L-1", EventType::Create, Some(payload("有责")), 100, 1),
    ];
    let view = View::new("懒视图", "判责结果", vec![Operator::FoldLatest]);

    assert_eq!(view.read_count(), 0, "定义视图时不应读取数据源");
    let _ = view.evaluate(&events, 1000);
    assert_eq!(view.read_count(), 1, "求值一次应只读取数据源一次");
}
