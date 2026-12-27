//! monitor-core — 事件驱动临时监控平台的核心 crate。
//!
//! 架构决策见 `docs/architecture-decisions.md`，业务验收标准见 `docs/acceptance-criteria.md`。
//! 开发纪律：业务功能导向的 TDD —— 测试表达业务语义，实现满足测试。

pub mod adapter;
pub mod event;
pub mod evaluator;
pub mod pipeline;
pub mod scheduler;
pub mod trace;
pub mod view;

/// 一行结果数据，用于在视图层与判定器之间传递。
pub type Row = std::collections::BTreeMap<String, String>;
