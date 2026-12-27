#![allow(non_snake_case)]
//! 静态算子层 Join 的业务功能测试：罚款明细需跨源关联订单金额。

use monitor_core::event::{ChangeEvent, EventType};
use monitor_core::view::{Operator, View};
use std::collections::BTreeMap;

fn event(entity_id: &str, after: &[(&str, &str)], event_time: u64, seq: u64, source: &str) -> ChangeEvent {
    ChangeEvent {
        entity: "判责结果".into(),
        entity_id: entity_id.into(),
        event_type: EventType::Create,
        before: None,
        after: Some(after.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>()),
        event_time,
        source: source.into(),
        seq,
    }
}

#[test]
fn 罚款明细能把有责判责与订单金额按责任单号关联() {
    let events = vec![
        event("L-1", &[("verdict", "无责")], 100, 1, "判责引擎CDC"),
        event("L-4", &[("verdict", "有责")], 100, 1, "判责引擎CDC"),
        event("L-1", &[("order_id", "O-101"), ("amount", "5000")], 100, 1, "订单ODS"),
        event("L-4", &[("order_id", "O-103"), ("amount", "12000")], 100, 1, "订单ODS"),
    ];
    let view = View::new(
        "罚款明细",
        "判责结果",
        vec![
            Operator::Filter { field: "source".into(), equals: "判责引擎CDC".into() },
            Operator::FoldLatest,
            Operator::Filter { field: "verdict".into(), equals: "有责".into() },
            Operator::Join { right_source: "订单ODS".into(), entity_field: "entity_id".into() },
        ],
    );

    let rows = view.evaluate(&events, 300);

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("entity_id").map(String::as_str), Some("L-4"));
    assert_eq!(rows[0].get("verdict").map(String::as_str), Some("有责"));
    assert_eq!(rows[0].get("order_id").map(String::as_str), Some("O-103"));
    assert_eq!(rows[0].get("amount").map(String::as_str), Some("12000"));
}

#[test]
fn 关联算子不引入未匹配订单的幽灵行() {
    let events = vec![
        event("L-4", &[("verdict", "有责")], 100, 1, "判责引擎CDC"),
        event("L-9", &[("order_id", "O-999"), ("amount", "999")], 100, 1, "订单ODS"),
    ];
    let view = View::new(
        "罚款明细",
        "判责结果",
        vec![
            Operator::Filter { field: "source".into(), equals: "判责引擎CDC".into() },
            Operator::FoldLatest,
            Operator::Join { right_source: "订单ODS".into(), entity_field: "entity_id".into() },
        ],
    );

    let rows = view.evaluate(&events, 300);

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("order_id"), None);
}
