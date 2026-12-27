#![allow(non_snake_case)]
//! M1 业务功能测试：adapter 契约（AC-M1-1..5）。

use monitor_core::adapter::{deduplicate_events, replay_from_event_log, EventLogEntry, InMemoryTable, TableAdapter};
use monitor_core::event::{EventType, Payload};
use std::collections::BTreeMap;

fn payload(verdict: &str) -> Payload {
    let mut m = BTreeMap::new();
    m.insert("verdict".to_string(), verdict.to_string());
    m
}

#[test]
fn ac_m1_1_数据源出现新记录时_adapter产出带主键版本业务时间的Create事件() {
    let mut table = InMemoryTable::new("判责结果", true);
    table.create("L-1", payload("有责"), 1000);

    let mut adapter = TableAdapter::new(table);
    let events = adapter.poll();

    assert_eq!(events.len(), 1);
    assert_eq!(events[0].entity_id, "L-1");
    assert_eq!(events[0].event_type, EventType::Create);
    assert_eq!(events[0].seq, 1);
    assert_eq!(events[0].event_time, 1000);
    assert_eq!(events[0].after.as_ref().and_then(|p| p.get("verdict")), Some(&"有责".to_string()));
}

#[test]
fn ac_m1_2_已有记录被更新时_adapter产出可追溯旧值新值且版本递增的Update事件() {
    let mut table = InMemoryTable::new("判责结果", true);
    table.create("L-1", payload("有责"), 1000);
    table.update("L-1", payload("无责"), 2000);

    let mut adapter = TableAdapter::new(table);
    let events = adapter.poll();

    assert_eq!(events.len(), 2);
    let update = &events[1];
    assert_eq!(update.event_type, EventType::Update);
    assert_eq!(update.before.as_ref().and_then(|p| p.get("verdict")), Some(&"有责".to_string()));
    assert_eq!(update.after.as_ref().and_then(|p| p.get("verdict")), Some(&"无责".to_string()));
    assert!(update.seq > events[0].seq);
}

#[test]
fn ac_m1_3_记录被撤销时_adapter产出Delete事件() {
    let mut table = InMemoryTable::new("判责结果", true);
    table.create("L-1", payload("有责"), 1000);
    table.delete("L-1", 3000);

    let mut adapter = TableAdapter::new(table);
    let events = adapter.poll();

    assert_eq!(events.len(), 2);
    assert_eq!(events[1].event_type, EventType::Delete);
    assert_eq!(events[1].entity_id, "L-1");
    assert_eq!(events[1].after, None);
}

#[test]
fn ac_m1_4_无CDC时_可从事件日志重建等价变更事件流() {
    let logs = vec![
        EventLogEntry {
            entity: "判责结果".into(),
            entity_id: "L-1".into(),
            event_type: EventType::Create,
            after: Some(payload("有责")),
            event_time: 1000,
        },
        EventLogEntry {
            entity: "判责结果".into(),
            entity_id: "L-1".into(),
            event_type: EventType::Update,
            after: Some(payload("无责")),
            event_time: 2000,
        },
    ];

    let events = replay_from_event_log(&logs);

    assert_eq!(events.len(), 2);
    assert_eq!(events[0].entity_id, "L-1");
    assert_eq!(events[0].seq, 1);
    assert_eq!(events[1].event_type, EventType::Update);
    assert_eq!(events[1].seq, 2);
    assert_eq!(events[1].after.as_ref().and_then(|p| p.get("verdict")), Some(&"无责".to_string()));
}

#[test]
fn ac_m1_4b_无CDC数据源的adapter也能产出统一变更事件() {
    let mut table = InMemoryTable::new("判责结果", false);
    table.create("L-9", payload("有责"), 1000);
    table.update("L-9", payload("改判"), 2000);

    let mut adapter = TableAdapter::new(table);
    let events = adapter.poll();

    assert_eq!(events.len(), 2);
    assert_eq!(events[1].after.as_ref().and_then(|p| p.get("verdict")), Some(&"改判".to_string()));
    assert!(events[1].seq > events[0].seq);
}

#[test]
fn ac_m1_5_重复采集的事件流按主键与版本号收敛() {
    let e = |seq: u64| monitor_core::event::ChangeEvent {
        entity: "判责结果".into(),
        entity_id: "L-1".into(),
        event_type: EventType::Update,
        before: None,
        after: Some(payload("有责")),
        event_time: 1000 + seq,
        source: "test".into(),
        seq,
    };
    let collected = vec![e(1), e(2), e(1), e(2), e(3), e(3)];

    let deduped = deduplicate_events(collected);

    assert_eq!(deduped.len(), 3);
    let seqs: Vec<u64> = deduped.iter().map(|x| x.seq).collect();
    assert_eq!(seqs, vec![1, 2, 3]);
}
