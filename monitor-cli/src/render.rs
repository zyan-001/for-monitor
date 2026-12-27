//! 渐进式输出渲染：摘要 → 详情（--verbose）→ 完整结构化信封（--json）。
//!
//! 所有命令共用同一信封，保证成功与失败都返回充足且一致的上下文。

use crate::gate::Diagnostic;
use serde_json::{json, Value};

/// 统一返回信封（对应 docs/cli-contract.md）。
pub struct Envelope {
    pub command: String,
    pub stage: &'static str,
    pub status: &'static str,
    pub gate: Value,
    pub data: Value,
    pub diagnostics: Vec<Diagnostic>,
    pub next_actions: Vec<String>,
}

impl Envelope {
    pub fn to_json(&self) -> Value {
        json!({
            "schema_version": "1.0",
            "command": self.command,
            "stage": self.stage,
            "status": self.status,
            "gate": self.gate,
            "data": self.data,
            "diagnostics": self.diagnostics.iter().map(Diagnostic::to_json).collect::<Vec<_>>(),
            "next_actions": self.next_actions,
        })
    }

    /// 渲染为 (stdout, stderr)。
    pub fn render(&self, verbose: bool, json_mode: bool) -> (String, String) {
        if json_mode {
            return (format!("{}\n", serde_json::to_string_pretty(&self.to_json()).unwrap()), String::new());
        }

        let mut out = String::new();
        let passed = self.gate["passed"].as_array().unwrap();
        let failed = self.gate["failed"].as_array().unwrap();
        let codes = failed.iter().map(|v| v.as_str().unwrap()).collect::<Vec<_>>().join(", ");
        let gate_summary = if failed.is_empty() {
            format!("门禁通过 ({})", passed.iter().map(|v| v.as_str().unwrap()).collect::<Vec<_>>().join(", "))
        } else if self.status == "error" {
            format!("用法错误 ({})", codes)
        } else {
            format!("门禁拒绝 ({})", codes)
        };
        out.push_str(&format!("[{}] {}  |  {} · {}\n", self.stage, self.command, self.status, gate_summary));

        if !self.diagnostics.is_empty() {
            out.push_str("\n诊断:\n");
            for d in &self.diagnostics {
                out.push_str(&format!("  [{}] {}\n", d.code, d.rule));
                out.push_str(&format!("    位置: {}   期望: {}   实际: {}\n", d.location, d.expected, d.actual));
                out.push_str(&format!("    建议: {}\n", d.hint));
            }
        }

        if !self.data.is_null() {
            self.render_data(&mut out, verbose);
        }

        if !self.next_actions.is_empty() {
            out.push_str("\n下一步:\n");
            for action in &self.next_actions {
                out.push_str(&format!("  • {}\n", action));
            }
        }
        (out, String::new())
    }

    fn render_data(&self, out: &mut String, verbose: bool) {
        match self.data["kind"].as_str().unwrap_or("") {
            "view_list" => {
                let views = self.data["views"].as_array().unwrap();
                out.push_str(&format!("\n视图清单 ({} 个，只读定义，未触发求值):\n", views.len()));
                for v in views {
                    out.push_str(&format!("  {:<18} {}\n", v["id"].as_str().unwrap(), v["name"].as_str().unwrap()));
                    if verbose || !v["description"].as_str().unwrap_or("").is_empty() {
                        out.push_str(&format!("      {}\n", v["description"].as_str().unwrap_or("")));
                    }
                }
            }
            "view_detail" => {
                let view = &self.data["view"];
                out.push_str(&format!("\n视图: {} ({})\n", view["name"].as_str().unwrap(), view["id"].as_str().unwrap()));
                out.push_str(&format!("  说明: {}\n", view["description"].as_str().unwrap_or("")));
                out.push_str(&format!("  主来源: {}\n", view["source"].as_str().unwrap_or("")));
                let ops = self.data["operators"].as_array().unwrap();
                out.push_str(&format!("  算子链 ({} 步，惰性定义):\n", ops.len()));
                for (i, op) in ops.iter().enumerate() {
                    out.push_str(&format!("    {}. {} {}\n", i + 1, op["type"].as_str().unwrap(), op["params"]));
                }
            }
            "view_data" => {
                let columns = self.data["columns"].as_array().unwrap();
                let rows = self.data["rows"].as_array().unwrap();
                let events = &self.data["events"];
                out.push_str(&format!("\n当前数据: {} ({} 行 · {} 列)\n",
                    self.data["view"]["name"].as_str().unwrap(), rows.len(), columns.len()));
                out.push_str(&format!("  事件统计: {} 条，来源 {}\n",
                    events["total"],
                    events["by_source"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect::<Vec<_>>().join("、")));
                out.push_str(&table(columns, rows));
            }
            "view_trace" => {
                let result = &self.data["result"];
                let nodes = self.data["nodes"].as_array().unwrap();
                let edges = self.data["edges"].as_array().unwrap();
                out.push_str(&format!("\n执行轨迹: {} ({} 个节点 · {} 条连线 · 结果 {} 行)\n",
                    self.data["view"]["name"].as_str().unwrap(), nodes.len(), edges.len(),
                    result["rows"].as_array().unwrap().len()));
                out.push_str("\n节点:\n");
                for node in nodes {
                    out.push_str(&format!("  [{:<6}] {} · {}\n",
                        node["kind"].as_str().unwrap(), node["id"].as_str().unwrap(), node["title"].as_str().unwrap()));
                    if verbose {
                        let fields = node["fields"].as_array().unwrap();
                        for f in fields {
                            out.push_str(&format!("      {}\n", f.as_str().unwrap()));
                        }
                        if let Some(input) = node["input"].as_object() {
                            out.push_str("      输入:\n");
                            out.push_str(&indent(&table(
                                input["columns"].as_array().unwrap(),
                                input["rows"].as_array().unwrap(),
                            ), 8));
                        }
                        out.push_str("      输出:\n");
                        let output = node["output"].as_object().unwrap();
                        out.push_str(&indent(&table(
                            output["columns"].as_array().unwrap(),
                            output["rows"].as_array().unwrap(),
                        ), 8));
                    }
                }
                out.push_str("\n连线:\n");
                for edge in edges {
                    out.push_str(&format!("  {} → {}  [{}]\n",
                        edge["from"].as_str().unwrap(), edge["to"].as_str().unwrap(), edge["label"].as_str().unwrap()));
                }
            }
            "check" => {
                let results = self.data["results"].as_array().unwrap();
                out.push_str(&format!("\n门禁体检: {} 个视图，{} 个通过\n",
                    results.len(), results.iter().filter(|r| r["passed"] == true).count()));
                for item in results {
                    out.push_str(&format!("  [{}] {:<18} 算子 {} 步 · 来源 {} 个\n",
                        if item["passed"] == true { "通过" } else { "拒绝" },
                        item["view_id"].as_str().unwrap(),
                        item["operator_count"], item["source_count"]));
                    if verbose {
                        out.push_str(&format!("      门禁: {}\n", item["gate"]));
                    }
                }
            }
            "doctor" => {
                let items = self.data["consistency"].as_array().unwrap();
                out.push_str(&format!("\n一致性校验: {} 个视图，{} 个同源\n",
                    items.len(), items.iter().filter(|r| r["matched"] == true).count()));
                for item in items {
                    out.push_str(&format!("  [{}] {:<18} 数据 {} 行 / 轨迹 {} 行\n",
                        if item["matched"] == true { "一致" } else { "不一致" },
                        item["view_id"].as_str().unwrap(), item["data_rows"], item["trace_rows"]));
                }
            }
            "extension_list" => {
                let items = self.data["extensions"].as_array().unwrap();
                out.push_str(&format!("\nPython 扩展点 ({} 个，只读定义，未执行脚本):\n", items.len()));
                for item in items {
                    out.push_str(&format!("  {:<22} {:<10} protocol={} timeout={}ms\n",
                        item["name"].as_str().unwrap(),
                        item["kind"].as_str().unwrap(),
                        item["protocol"].as_str().unwrap(),
                        item["timeout_ms"]));
                    if verbose {
                        out.push_str(&format!("      脚本: {}\n", item["script"].as_str().unwrap()));
                    }
                }
            }
            "extension_check" => {
                let items = self.data["results"].as_array().unwrap();
                out.push_str(&format!("\n扩展点契约体检: {} 个，{} 个通过\n",
                    items.len(), items.iter().filter(|r| r["ok"] == true).count()));
                for item in items {
                    out.push_str(&format!("  [{}] {:<22} {:<10} {}\n",
                        if item["ok"] == true { "通过" } else { "拒绝" },
                        item["name"].as_str().unwrap(),
                        item["kind"].as_str().unwrap(),
                        item["detail"].as_str().unwrap()));
                }
            }
            "result_list" => {
                let items = self.data["results"].as_array().unwrap();
                out.push_str(&format!("\n结果记录 ({} 条，命中与否都记):\n", items.len()));
                let headers = vec![json!("rule"), json!("hit"), json!("failed"), json!("reason")];
                let rows: Vec<Value> = items.iter().map(|r| json!([
                    r["rule"].as_str().unwrap_or(""),
                    if r["verdict"]["hit"] == true { "是" } else { "否" },
                    if r["failed"] == true { "是" } else { "否" },
                    r["verdict"]["reason"].as_str().unwrap_or(""),
                ])).collect();
                out.push_str(&table(&headers, &rows));
                if verbose {
                    for r in items {
                        out.push_str(&format!("  窗口 {} · 时间 {} · 证据 {}\n",
                            r["window"], r["event_time"], r["verdict"]["evidence"]));
                    }
                }
            }
            "evaluation_run" => {
                let r = &self.data["record"];
                out.push_str(&format!("\n评估结果已落盘: {} · 窗口 {}\n",
                    r["rule"].as_str().unwrap(), r["window"].as_str().unwrap()));
                out.push_str(&format!("  命中: {} · 失败: {}\n",
                    if r["verdict"]["hit"] == true { "是" } else { "否" },
                    if r["failed"] == true { "是" } else { "否" }));
                out.push_str(&format!("  理由: {}\n", r["verdict"]["reason"].as_str().unwrap()));
                out.push_str(&format!("  证据: {}\n", r["verdict"]["evidence"]));
            }
            "extension_run" => {
                let ext = &self.data["extension"];
                out.push_str(&format!("\nPython 扩展点执行: {} ({})\n",
                    ext["name"].as_str().unwrap(), ext["kind"].as_str().unwrap()));
                if let Some(events) = self.data["events"].as_array() {
                    out.push_str(&format!("  产出统一变更事件 {} 条:\n", events.len()));
                    for e in events.iter().take(if verbose { events.len() } else { 3 }) {
                        out.push_str(&format!("    {} · seq={} · {} · {} · t={}\n",
                            e["entity_id"].as_str().unwrap(),
                            e["seq"],
                            e["event_type"].as_str().unwrap(),
                            e["source"].as_str().unwrap(),
                            e["event_time"]));
                        if verbose {
                            out.push_str(&format!("        before={}  after={}\n", e["before"], e["after"]));
                        }
                    }
                    if !verbose && events.len() > 3 {
                        out.push_str(&format!("    ... 其余 {} 条请用 --verbose 或 --json 查看\n", events.len() - 3));
                    }
                }
                if let Some(verdict) = self.data["verdict"].as_object() {
                    out.push_str(&format!("  判定: hit={} · {}\n", verdict["hit"], verdict["reason"].as_str().unwrap()));
                    out.push_str(&format!("  证据: {}\n", verdict["evidence"]));
                }
            }
            _ => {}
        }
    }
}

fn table(columns: &[Value], rows: &[Value]) -> String {
    let headers: Vec<String> = columns.iter().map(|c| c.as_str().unwrap().to_string()).collect();
    let parsed: Vec<Vec<String>> = rows
        .iter()
        .map(|row| row.as_array().unwrap().iter().map(|c| c.as_str().unwrap_or("").to_string()).collect())
        .collect();
    let mut widths: Vec<usize> = headers.iter().map(|h| display_width(h)).collect();
    for row in &parsed {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(display_width(cell));
        }
    }
    let line = |cells: &[String]| -> String {
        cells.iter().enumerate()
            .map(|(i, c)| format!(" {} ", pad_right(c, widths[i])))
            .collect::<Vec<_>>()
            .join("│")
    };
    let sep = format!("{}\n", widths.iter().map(|w| "─".repeat(w + 2)).collect::<Vec<_>>().join("┼"));
    let mut out = String::new();
    out.push_str(&sep);
    out.push_str(&format!("{}\n", line(&headers)));
    out.push_str(&sep);
    for row in &parsed {
        out.push_str(&format!("{}\n", line(row)));
    }
    out.push_str(&sep);
    out
}

fn display_width(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

fn pad_right(text: &str, width: usize) -> String {
    format!("{}{}", text, " ".repeat(width.saturating_sub(display_width(text))))
}

fn indent(text: &str, spaces: usize) -> String {
    let pad = " ".repeat(spaces);
    text.lines().map(|l| format!("{}{}\n", pad, l)).collect()
}
