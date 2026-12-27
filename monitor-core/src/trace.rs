//! 执行轨迹（深模块）：一次求值的完整数据流。
//!
//! 对外只需一个方法 `View::evaluate_with_trace`，即可获得：
//! - 节点：数据来源 / adapter / 每个算子 / 输出，及每一步真实的输入与输出表；
//! - 连线：节点之间的数据流转与来源路径；
//! - 结果：与 `View::evaluate` 严格一致的最终行集。
//!
//! 本模块只定义领域轨迹模型，不含任何 HTTP / 前端概念；
//! 传输形态由上层防腐层转换（见 monitor-server::acl）。

use crate::Row;
use std::collections::BTreeSet;

/// 流程节点类型：对应平台的四类抽象。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceNodeKind {
    Source,
    Adapter,
    Operator,
    Output,
}

/// 一张有稳定列顺序的数据表（轨迹中每一步的输入/输出）。
#[derive(Debug, Clone, PartialEq)]
pub struct TraceTable {
    pub columns: Vec<String>,
    pub rows: Vec<Row>,
}

impl TraceTable {
    /// 从若干行中推导稳定列顺序（按列名排序），保证轨迹可重复、可对账。
    pub fn from_rows(rows: &[Row]) -> Self {
        let mut columns: BTreeSet<String> = BTreeSet::new();
        for row in rows {
            for key in row.keys() {
                columns.insert(key.clone());
            }
        }
        Self {
            columns: columns.into_iter().collect(),
            rows: rows.to_vec(),
        }
    }
}

/// 流程节点：标题、字段映射标签、真实输入/输出数据。
#[derive(Debug, Clone, PartialEq)]
pub struct TraceNode {
    pub id: String,
    pub kind: TraceNodeKind,
    pub title: String,
    /// 字段映射或算子参数的短标签，不做文字描述。
    pub fields: Vec<String>,
    pub input: Option<TraceTable>,
    pub output: TraceTable,
}

/// 流程连线。
#[derive(Debug, Clone, PartialEq)]
pub struct TraceEdge {
    pub from: String,
    pub to: String,
    pub label: String,
    /// CDC 缺失时用日志重建的旁路路径。
    pub alternative: bool,
}

/// 一次视图求值的完整执行轨迹。
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluationTrace {
    pub view_name: String,
    pub source_names: Vec<String>,
    pub nodes: Vec<TraceNode>,
    pub edges: Vec<TraceEdge>,
    pub result: Vec<Row>,
}
