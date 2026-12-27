//! adapter 契约（D2 / D3）：封装异构数据源，产出统一变更事件。
//!
//! 变更来源可以是业务源 CDC，也可以是事件日志重建（D3 / AC-M1-4）。

use crate::event::{ChangeEvent, EventType, Payload};
use std::collections::BTreeMap;

/// 事件日志中的原始记录（不含版本号，需由日志顺序重建 seq）。
#[derive(Debug, Clone, PartialEq)]
pub struct EventLogEntry {
    pub entity: String,
    pub entity_id: String,
    pub event_type: EventType,
    pub after: Option<Payload>,
    pub event_time: u64,
}

/// 模拟的只读数据源表：记录当前行与变更日志。
#[derive(Debug, Clone)]
pub struct InMemoryTable {
    pub entity: String,
    pub rows: BTreeMap<String, Payload>,
    pub cdc_changes: Vec<ChangeEvent>,
    pub event_log: Vec<EventLogEntry>,
    pub supports_cdc: bool,
    next_seq: u64,
}

impl InMemoryTable {
    pub fn new(entity: &str, supports_cdc: bool) -> Self {
        Self {
            entity: entity.to_string(),
            rows: BTreeMap::new(),
            cdc_changes: Vec::new(),
            event_log: Vec::new(),
            supports_cdc,
            next_seq: 1,
        }
    }

    fn next_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    fn record(
        &mut self,
        entity_id: &str,
        event_type: EventType,
        before: Option<Payload>,
        after: Option<Payload>,
        event_time: u64,
    ) {
        let seq = self.next_seq();
        self.cdc_changes.push(ChangeEvent {
            entity: self.entity.clone(),
            entity_id: entity_id.to_string(),
            event_type,
            before,
            after: after.clone(),
            event_time,
            source: format!("{}CDC", self.entity),
            seq,
        });
        self.event_log.push(EventLogEntry {
            entity: self.entity.clone(),
            entity_id: entity_id.to_string(),
            event_type,
            after,
            event_time,
        });
    }

    /// 新增一行记录（业务动作：Create）。
    pub fn create(&mut self, entity_id: &str, after: Payload, event_time: u64) {
        self.rows.insert(entity_id.to_string(), after.clone());
        self.record(entity_id, EventType::Create, None, Some(after), event_time);
    }

    /// 更新一行记录（业务动作：Update / 改判）。
    pub fn update(&mut self, entity_id: &str, after: Payload, event_time: u64) {
        let before = self.rows.get(entity_id).cloned();
        self.rows.insert(entity_id.to_string(), after.clone());
        self.record(entity_id, EventType::Update, before, Some(after), event_time);
    }

    /// 删除/撤销一行记录（业务动作：Delete）。
    pub fn delete(&mut self, entity_id: &str, event_time: u64) {
        let before = self.rows.remove(entity_id);
        self.record(entity_id, EventType::Delete, before, None, event_time);
    }
}

/// 数据源适配器契约（D2 / D15）：任何实现（Rust 内置或 Python 定制）都必须
/// 把异构源的变化翻译为统一变更事件流，保证下游视图层无需感知源差异。
pub trait ChangeEventSource {
    /// `context` 为不透明上下文（由上层 ACL 构造与解释），core 不依赖其格式。
    fn fetch(&mut self, context: &str) -> Vec<ChangeEvent>;
    fn source_name(&self) -> &str;
}

impl ChangeEventSource for TableAdapter {
    fn fetch(&mut self, _context: &str) -> Vec<ChangeEvent> {
        self.poll()
    }

    fn source_name(&self) -> &str {
        TableAdapter::source_name(self)
    }
}

/// 数据源适配器：把源变更翻译为统一变更事件流。
#[derive(Debug, Clone)]
pub struct TableAdapter {
    table: InMemoryTable,
}

impl TableAdapter {
    pub fn new(table: InMemoryTable) -> Self {
        Self { table }
    }

    /// 采集自上次以来的变更事件。
    /// 若源支持 CDC 则直接产出；否则从事件日志重建等价事件流。
    pub fn poll(&mut self) -> Vec<ChangeEvent> {
        if self.table.supports_cdc {
            std::mem::take(&mut self.table.cdc_changes)
        } else {
            let events = replay_from_event_log(&self.table.event_log);
            self.table.event_log.clear();
            events
        }
    }

    pub fn source_name(&self) -> &str {
        self.table.entity.as_str()
    }
}

/// 从事件日志重建统一变更事件流（无 CDC 源的兜底路径）。
pub fn replay_from_event_log(logs: &[EventLogEntry]) -> Vec<ChangeEvent> {
    let mut seq_by_entity: BTreeMap<&str, u64> = BTreeMap::new();
    let mut state: BTreeMap<String, Payload> = BTreeMap::new();
    let mut events = Vec::with_capacity(logs.len());

    for entry in logs {
        let seq = seq_by_entity.entry(entry.entity_id.as_str()).or_insert(0);
        *seq += 1;
        let seq = *seq;

        let before = if entry.event_type == EventType::Create {
            None
        } else {
            state.get(&entry.entity_id).cloned()
        };
        match entry.event_type {
            EventType::Delete => {
                state.remove(&entry.entity_id);
            }
            EventType::Create | EventType::Update => {
                if let Some(after) = &entry.after {
                    state.insert(entry.entity_id.clone(), after.clone());
                }
            }
        }

        events.push(ChangeEvent {
            entity: entry.entity.clone(),
            entity_id: entry.entity_id.clone(),
            event_type: entry.event_type,
            before,
            after: entry.after.clone(),
            event_time: entry.event_time,
            source: format!("{}日志", entry.entity),
            seq,
        });
    }
    events
}

/// 按主键与版本号收敛重复采集的事件流（幂等 / 可重放）。
pub fn deduplicate_events(events: Vec<ChangeEvent>) -> Vec<ChangeEvent> {
    let mut unique: BTreeMap<(String, u64), ChangeEvent> = BTreeMap::new();
    for event in events {
        unique.entry((event.entity_id.clone(), event.seq)).or_insert(event);
    }
    unique.into_values().collect()
}
