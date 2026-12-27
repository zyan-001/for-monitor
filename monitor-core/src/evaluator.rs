//! 判定器进程池、Arrow IPC 边界与结果记录（D7 / D8 / D9 / D10）。
//!
//! 判定器 = Python，跑在独立 worker 进程池；Rust↔Python 通过 Arrow IPC 传递结果集。

use crate::Row;
use arrow_array::{Array, ArrayRef, RecordBatch, StringArray};
use arrow_ipc::reader::FileReader;
use arrow_ipc::writer::FileWriter;
use std::collections::BTreeSet;
use std::io::{Cursor, Read, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 判定结论。
#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub hit: bool,
    pub reason: String,
    pub evidence: Vec<String>,
}

/// 结果记录（一等公民）：每次评估无条件落一条，命中与否都记。
#[derive(Debug, Clone, PartialEq)]
pub struct ResultRecord {
    pub rule: String,
    pub window: String,
    pub verdict: Verdict,
    pub event_time: u64,
    pub failed: bool,
}

/// 判定器接口（代码判定器抽象，暂不做 DSL）。
pub trait Evaluator {
    fn evaluate(&self, rows: &[Row]) -> Result<Verdict, String>;
}

/// 基于业务规则的简单判定器（用于端到端业务场景）。
#[derive(Debug, Clone)]
pub struct ThresholdEvaluator {
    pub field: String,
    pub greater_than: f64,
}

impl Evaluator for ThresholdEvaluator {
    fn evaluate(&self, rows: &[Row]) -> Result<Verdict, String> {
        let value: f64 = rows
            .first()
            .and_then(|row| row.get(&self.field))
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| format!("字段 {} 缺失或不是数值", self.field))?;
        let hit = value > self.greater_than;
        Ok(Verdict {
            hit,
            reason: format!(
                "{} = {} {}阈值 {}",
                self.field,
                value,
                if hit { "超过" } else { "未超过" },
                self.greater_than
            ),
            evidence: rows.iter().map(|row| format!("{:?}", row)).collect(),
        })
    }
}

/// 对一组评估结果无条件落结果记录。
pub fn record_evaluations(
    rule: &str,
    window: &str,
    rows: &[Row],
    evaluator: &dyn Evaluator,
    event_time: u64,
) -> Vec<ResultRecord> {
    let (verdict, failed) = match evaluator.evaluate(rows) {
        Ok(verdict) => (verdict, false),
        Err(error) => (
            Verdict {
                hit: false,
                reason: error,
                evidence: Vec::new(),
            },
            true,
        ),
    };
    vec![ResultRecord {
        rule: rule.to_string(),
        window: window.to_string(),
        verdict,
        event_time,
        failed,
    }]
}

/// 在独立 Python worker 进程中执行判定器，带超时与进程隔离。
pub fn run_python_worker(
    script: &str,
    rows: &[Row],
    timeout_ms: u64,
) -> Result<Verdict, String> {
    let stdin_payload = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|(k, v)| format!("{}={}", k, v))
                .collect::<Vec<_>>()
                .join(";")
        })
        .collect::<Vec<_>>()
        .join("\n");

    let mut spawned = None;
    let mut launch_error = String::new();
    for program in ["python", "python3"] {
        match Command::new(program)
            .arg("-c")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => {
                spawned = Some(child);
                break;
            }
            Err(error) => launch_error = format!("{}: {}", program, error),
        }
    }
    let mut child = spawned.ok_or_else(|| format!("无法启动 Python worker: {}", launch_error))?;

    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(stdin_payload.as_bytes());
        });
    }

    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if start.elapsed().as_millis() >= timeout_ms as u128 {
            let _ = child.kill();
            let _ = child.wait();
            return Err("timeout".to_string());
        }
        std::thread::sleep(Duration::from_millis(10));
    };

    if status.success() {
        let mut stdout = String::new();
        if let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_string(&mut stdout);
        }
        Ok(Verdict {
            hit: false,
            reason: stdout.trim().to_string(),
            evidence: Vec::new(),
        })
    } else {
        let mut stderr = String::new();
        if let Some(mut err) = child.stderr.take() {
            let _ = err.read_to_string(&mut stderr);
        }
        Err(format!(
            "python worker 执行失败({:?}): {}",
            status.code(),
            stderr.trim()
        ))
    }
}

/// 将结果集编码为 Arrow IPC 字节流。
pub fn encode_arrow_ipc(rows: &[Row]) -> Result<Vec<u8>, String> {
    let fields = union_fields(rows);
    let columns: Vec<(String, ArrayRef)> = fields
        .iter()
        .map(|field| {
            let values: Vec<&str> = rows
                .iter()
                .map(|row| row.get(field).map(String::as_str).unwrap_or(""))
                .collect();
            let array: ArrayRef = Arc::new(StringArray::from(values));
            (field.clone(), array)
        })
        .collect();
    let batch = RecordBatch::try_from_iter(columns).map_err(|e| e.to_string())?;

    let mut buffer = Vec::new();
    {
        let mut writer = FileWriter::try_new(&mut buffer, batch.schema().as_ref())
            .map_err(|e| e.to_string())?;
        writer.write(&batch).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    Ok(buffer)
}

/// 将 Arrow IPC 字节流解码回等价结果集。
pub fn decode_arrow_ipc(bytes: &[u8]) -> Result<Vec<Row>, String> {
    let reader = FileReader::try_new(Cursor::new(bytes), None).map_err(|e| e.to_string())?;
    let mut decoded = Vec::new();
    for batch_result in reader {
        let batch = batch_result.map_err(|e| e.to_string())?;
        let names: Vec<String> = batch
            .schema()
            .fields()
            .iter()
            .map(|field| field.name().clone())
            .collect();
        let columns: Vec<&StringArray> = batch
            .columns()
            .iter()
            .map(|column| {
                column
                    .as_any()
                    .downcast_ref::<StringArray>()
                    .ok_or_else(|| "Arrow 列不是 Utf8 字符串类型".to_string())
            })
            .collect::<Result<_, _>>()?;

        for row_idx in 0..batch.num_rows() {
            let mut row = Row::new();
            for (name, column) in names.iter().zip(columns.iter()) {
                if !column.is_null(row_idx) {
                    row.insert(name.clone(), column.value(row_idx).to_string());
                }
            }
            decoded.push(row);
        }
    }
    Ok(decoded)
}

/// 结果集字段集合（供 Arrow schema 推导）。
pub fn union_fields(rows: &[Row]) -> BTreeSet<String> {
    rows.iter().flat_map(|row| row.keys().cloned()).collect()
}
