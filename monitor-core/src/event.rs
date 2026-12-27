//! 领域模型：统一变更事件（D4）。
//!
//! 关键设计（来自架构决策）：
//! - 事件是第一等公民；「当前状态」= 事件流折叠结果，不单独存状态表。
//! - 事件必须自包含、可重放、幂等可识别。
//! - 字段：entity_id（稳定主键）+ seq（可排序版本）+ event_time（业务时间）
//!         + event_type（create/update/delete）+ before/after + source。

use std::collections::BTreeMap;

/// 被监控实体的稳定主键。跨改判/撤销不变。
pub type EntityId = String;

/// 单条变更事件。字段集为最小可重放契约。
#[derive(Debug, Clone, PartialEq)]
pub struct ChangeEvent {
    /// 被监控实体类型，如 "判责结果"。
    pub entity: String,
    /// 稳定主键，跨改判不变。
    pub entity_id: EntityId,
    /// 变更动作。
    pub event_type: EventType,
    /// 变更前值（update/delete 时非空）。
    pub before: Option<Payload>,
    /// 变更后值（create/update 时非空）。
    pub after: Option<Payload>,
    /// 事件业务发生时间（非采集时间）。
    pub event_time: u64,
    /// 来源，如 "判责引擎CDC"。
    pub source: String,
    /// 该实体自己的单调版本号，用于重放排序。
    pub seq: u64,
}

/// 变更动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventType {
    Create,
    Update,
    Delete,
}

/// 变更事件的负载（before/after）。
pub type Payload = BTreeMap<String, String>;

/// 从整条事件流中，折叠出指定实体的「当前状态」：取该实体 seq 最大的那条事件。
///
/// 业务语义：一个实体被改判/撤销后，其「最新状态」由最后一条事件决定。
/// 输入是「混合多个实体的事件流」，输出是目标实体的最新事件。
/// 这正是事件溯源的核心 —— 状态是事件的派生，而非独立存储。
pub fn fold_latest<'a>(events: &'a [ChangeEvent], entity_id: &str) -> Option<&'a ChangeEvent> {
    // 业务语义实现：筛出该实体的所有事件，取 seq 最大的一条。
    // 若 seq 相同，按 event_time 兜底（业务时间更晚的视为更新）。
    events
        .iter()
        .filter(|e| e.entity_id == entity_id)
        .max_by(|a, b| {
            a.seq
                .cmp(&b.seq)
                .then(a.event_time.cmp(&b.event_time))
        })
}

/// 从混合事件流折叠出「每个实体当前状态」的完整集合。
pub fn fold_latest_all<'a>(events: &'a [ChangeEvent]) -> std::collections::BTreeMap<&'a str, &'a ChangeEvent> {
    let mut latest: std::collections::BTreeMap<&'a str, &'a ChangeEvent> = std::collections::BTreeMap::new();
    for event in events {
        latest
            .entry(event.entity_id.as_str())
            .and_modify(|current| {
                if (event.seq, event.event_time) > (current.seq, current.event_time) {
                    *current = event;
                }
            })
            .or_insert(event);
    }
    latest
}
