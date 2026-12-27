//! 深模块：Python 双扩展点统一运行时（D15）。
//!
//! 对外仅暴露「已注册扩展点 / 执行 adapter / 执行判定器 / 契约体检」四个动作，
//! 隐藏进程启动、超时 kill、stderr 采集、协议收发与错误诊断的全部复杂度。
//! adapter 与判定器共用同一套进程隔离机制，协议翻译统一委托 acl 层。

use crate::acl::{self, Protocol};
use crate::{plugins, registry};
use registry::ExtensionDef;
use monitor_core::event::ChangeEvent;
use monitor_core::evaluator::Verdict;
use monitor_core::Row;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionKind {
    Adapter,
    Evaluator,
}

#[derive(Debug, Clone)]
pub enum ScriptSource {
    File(String),
    Inline(String),
}

#[derive(Debug, Clone)]
pub struct ExtensionSpec {
    pub name: String,
    pub kind: ExtensionKind,
    pub script: ScriptSource,
    pub timeout_ms: u64,
    pub protocol: Protocol,
}

impl ExtensionSpec {
    pub fn from_def(def: &ExtensionDef) -> Option<Self> {
        let kind = match def.kind.as_str() {
            "adapter" => ExtensionKind::Adapter,
            "evaluator" => ExtensionKind::Evaluator,
            _ => return None,
        };
        let protocol = match def.protocol.as_str() {
            "json" => Protocol::Json,
            "arrow_ipc" => Protocol::ArrowIpc,
            _ => return None,
        };
        Some(Self {
            name: def.name.clone(),
            kind,
            script: ScriptSource::File(def.script.clone()),
            timeout_ms: def.timeout_ms,
            protocol,
        })
    }
}

#[derive(Debug, Clone)]
pub struct ExtensionFailure {
    pub code: &'static str,
    pub message: String,
    pub stderr: String,
    pub elapsed_ms: u128,
}

#[derive(Debug, Clone)]
pub struct CheckReport {
    pub ok: bool,
    pub detail: String,
}

/// 已注册的 Python 扩展点清单：来自 python_plugins/register.json 与命令行自定义扩展。
pub fn registered() -> Vec<ExtensionSpec> {
    plugins::extension_specs()
}

fn resolve_script(script: &ScriptSource) -> Result<(String, Vec<String>), ExtensionFailure> {
    match script {
        ScriptSource::Inline(code) => Ok(("python".into(), vec!["-c".into(), code.clone()])),
        ScriptSource::File(relative) => {
            let path = if PathBuf::from(relative).is_absolute() {
                PathBuf::from(relative)
            } else {
                registry::workspace_root().join(relative)
            };
            if !path.exists() {
                return Err(ExtensionFailure {
                    code: "PY_SCRIPT_MISSING",
                    message: format!("Python 扩展点脚本不存在：{}", path.display()),
                    stderr: String::new(),
                    elapsed_ms: 0,
                });
            }
            Ok(("python".into(), vec![path.to_string_lossy().into_owned()]))
        }
    }
}

/// 以 Python 内联代码执行探针（供模板一致性验活使用）。
pub fn invoke_inline(code: &str, args: &[String], timeout_ms: u64) -> Result<(String, String, u128), ExtensionFailure> {
    let mut argv = vec!["-c".to_string(), code.to_string()];
    argv.extend_from_slice(args);
    invoke_program("python", &argv, &[], timeout_ms)
}

/// 统一进程执行器：隔离、超时、stderr 采集与耗时统计。
fn invoke(spec: &ExtensionSpec, stdin_bytes: &[u8]) -> Result<(String, String, u128), ExtensionFailure> {
    let (program, args) = resolve_script(&spec.script)?;
    invoke_program(&program, &args, stdin_bytes, spec.timeout_ms)
}

fn invoke_program(
    program: &str,
    args: &[String],
    stdin_bytes: &[u8],
    timeout_ms: u64,
) -> Result<(String, String, u128), ExtensionFailure> {
    let mut command = Command::new(program);
    for arg in args {
        command.arg(arg);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ExtensionFailure {
            code: "PY_LAUNCH_FAILED",
            message: format!("无法启动 Python worker（{}）：{}", program, e),
            stderr: String::new(),
            elapsed_ms: 0,
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        let payload = stdin_bytes.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        });
    }

    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| ExtensionFailure {
            code: "PY_WAIT_FAILED",
            message: format!("等待 Python worker 失败：{}", e),
            stderr: String::new(),
            elapsed_ms: start.elapsed().as_millis(),
        })? {
            break status;
        }
        if start.elapsed().as_millis() >= timeout_ms as u128 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ExtensionFailure {
                code: "PY_TIMEOUT",
                message: format!("{} 执行超时（超过 {}ms），进程已终止", program, timeout_ms),
                stderr: String::new(),
                elapsed_ms: start.elapsed().as_millis(),
            });
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let elapsed_ms = start.elapsed().as_millis();

    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut stdout);
    }
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }

    if status.success() {
        Ok((stdout, stderr, elapsed_ms))
    } else {
        Err(ExtensionFailure {
            code: "PY_EXIT_NONZERO",
            message: format!("{} 异常退出（code={:?}）", program, status.code()),
            stderr: stderr.trim().to_string(),
            elapsed_ms,
        })
    }
}

fn translate<T>(result: Result<T, acl::AclError>, stderr: String, elapsed_ms: u128) -> Result<T, ExtensionFailure> {
    result.map_err(|e| ExtensionFailure {
        code: e.code,
        message: e.message,
        stderr,
        elapsed_ms,
    })
}

/// 执行 Python adapter：输入上下文 JSON，产出统一变更事件。
pub fn run_adapter(spec: &ExtensionSpec, context: &str) -> Result<Vec<ChangeEvent>, ExtensionFailure> {
    let (stdout, stderr, elapsed) = invoke(spec, context.as_bytes())?;
    translate(acl::events_from_json(&stdout), stderr, elapsed)
}

/// 执行 Python 判定器：输入结果集，产出 Verdict。
pub fn run_evaluator(spec: &ExtensionSpec, rows: &[Row]) -> Result<Verdict, ExtensionFailure> {
    let payload = translate(acl::rows_to_payload(rows, spec.protocol), String::new(), 0)?;
    let (stdout, stderr, elapsed) = invoke(spec, &payload)?;
    translate(acl::verdict_from_json(&stdout), stderr, elapsed)
}

/// 扩展点契约体检：以样例输入输出实际跑通一次协议闭环。
pub fn check(spec: &ExtensionSpec) -> Result<CheckReport, ExtensionFailure> {
    match spec.kind {
        ExtensionKind::Adapter => {
            let events = run_adapter(spec, r#"{"source":"判责引擎日志"}"#)?;
            Ok(CheckReport {
                ok: true,
                detail: format!("产出 {} 条统一变更事件", events.len()),
            })
        }
        ExtensionKind::Evaluator => {
            let mut sample = Row::new();
            sample.insert("entity_id".into(), "L-1".into());
            sample.insert("verdict".into(), "无责".into());
            let verdict = run_evaluator(spec, &[sample])?;
            Ok(CheckReport {
                ok: true,
                detail: format!("判定闭环正常（hit={}）：{}", verdict.hit, verdict.reason),
            })
        }
    }
}
