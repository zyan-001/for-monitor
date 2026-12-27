#![allow(non_snake_case)]
//! M0 业务功能测试：事件模型与事件溯源（AC-M0-1..6）。

use monitor_core::event::{fold_latest, fold_latest_all, ChangeEvent, EventType, Payload};
use std::collections::BTreeMap;

fn event(
    entity: &str,
    entity_id: &str,
    event_type: EventType,
    after: Option<Payload>,
    event_time: u64,
    seq: u64,
) -> ChangeEvent {
    ChangeEvent {
        entity: entity.to_string(),
        entity_id: entity_id.to_string(),
        event_type,
        before: None,
        after,
        event_time,
        source: "test".to_string(),
        seq,
    }
}

fn payload(verdict: &str) -> Payload {
    let mut m = BTreeMap::new();
    m.insert("verdict".to_string(), verdict.to_string());
    m
}

#[test]
fn ac_m0_1_判责结果被改判后_最新状态是改判后的值() {
    let events = vec![
        event("判责结果", "L-100", EventType::Create, Some(payload("有责")), 100, 1),
        event("判责结果", "L-100", EventType::Update, Some(payload("无责")), 200, 2),
    ];
    let latest = fold_latest(&events, "L-100").expect("应能折叠出最新状态");
    assert_eq!(
        latest.after.as_ref().and_then(|p| p.get("verdict")),
        Some(&"无责".to_string())
    );
}

#[test]
fn ac_m0_2_判责结果被撤销后_最新状态为空() {
    let events = vec![
        event("判责结果", "L-200", EventType::Create, Some(payload("有责")), 100, 1),
        event("判责结果", "L-200", EventType::Delete, None, 300, 2),
    ];
    let latest = fold_latest(&events, "L-200").expect("应能折叠出最新状态");
    assert_eq!(latest.event_type, EventType::Delete);
    assert!(latest.after.is_none());
}

#[test]
fn ac_m0_3_多实体各自独立折叠_互不干扰() {
    let events = vec![
        event("判责结果", "L-1", EventType::Create, Some(payload("有责")), 100, 1),
        event("判责结果", "L-2", EventType::Create, Some(payload("无责")), 100, 1),
        event("判责结果", "L-1", EventType::Update, Some(payload("改判")), 200, 2),
    ];
    let l1 = fold_latest(&events, "L-1").expect("L-1 应有最新状态");
    let l2 = fold_latest(&events, "L-2").expect("L-2 应有最新状态");
    assert_eq!(l1.after.as_ref().and_then(|p| p.get("verdict")), Some(&"改判".to_string()));
    assert_eq!(l2.after.as_ref().and_then(|p| p.get("verdict")), Some(&"无责".to_string()));
}

#[test]
fn ac_m0_4_事件乱序到达时_按版本号而非到达顺序决定最新状态() {
    // 业务场景：网络/采集导致 seq=3 的改判先到，seq=2 的改判后到。
    let events = vec![
        event("判责结果", "L-300", EventType::Update, Some(payload("最终改判")), 300, 3),
        event("判责结果", "L-300", EventType::Update, Some(payload("中间改判")), 200, 2),
        event("判责结果", "L-300", EventType::Create, Some(payload("初审")), 100, 1),
    ];
    let latest = fold_latest(&events, "L-300").expect("应能折叠出最新状态");
    assert_eq!(latest.after.as_ref().and_then(|p| p.get("verdict")), Some(&"最终改判".to_string()));
}

#[test]
fn ac_m0_5_版本号相同时_以业务发生时间更晚者为准() {
    let events = vec![
        event("判责结果", "L-400", EventType::Update, Some(payload("早")), 100, 5),
        event("判责结果", "L-400", EventType::Update, Some(payload("晚")), 200, 5),
    ];
    let latest = fold_latest(&events, "L-400").expect("应能折叠出最新状态");
    assert_eq!(latest.after.as_ref().and_then(|p| p.get("verdict")), Some(&"晚".to_string()));
}

#[test]
fn ac_m0_6_从未发生过的实体_返回无状态() {
    let events = vec![
        event("判责结果", "L-1", EventType::Create, Some(payload("有责")), 100, 1),
    ];
    assert!(fold_latest(&events, "L-NOT-EXIST").is_none());
}

#[test]
fn ac_m2_1_折叠算子把混合事件流还原为每个实体当前状态的完整集合() {
    let events = vec![
        event("判责结果", "L-1", EventType::Create, Some(payload("有责")), 100, 1),
        event("判责结果", "L-2", EventType::Create, Some(payload("无责")), 100, 1),
        event("判责结果", "L-1", EventType::Update, Some(payload("改判")), 200, 2),
        event("判责结果", "L-2", EventType::Delete, None, 300, 2),
    ];
    let states = fold_latest_all(&events);
    assert_eq!(states.len(), 2);
    assert_eq!(states["L-1"].after.as_ref().and_then(|p| p.get("verdict")), Some(&"改判".to_string()));
    assert_eq!(states["L-2"].event_type, EventType::Delete);
}
