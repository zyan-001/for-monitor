# monitor-cli 契约：渐进式能力 + 严格门禁 + 充足返回

> 设计纪律：**深模块 + 薄壳**。
> `monitor-cli` 的二进制只做参数解析和文本输出；命令解析、阶段门禁、严格视图门禁、求值调用、诊断与渐进输出全部封装在单一深模块入口 `execute(args) -> Outcome` 内。
> 业务能力复用 `monitor-server` 的 `catalog` / `service` / `acl` / `registry` / `runtime`，与 HTTP API 严格同源，不重复实现视图目录或求值逻辑。

## 一、渐进式能力（按阶段开放）

| 阶段 | 命令 | 能力 | 是否触发求值 |
|---|---|---|---|
| S1 · 只读查看 | `views list`、`views show <id>` | 视图清单、惰性定义与算子链 | **否**（硬门禁） |
| S1 · 来源只读 | `sources list` | 内置来源 + 用户注册来源清单 | **否**（硬门禁） |
| S1 · 扩展点只读 | `extensions list` | Python adapter / 判定器清单（不执行脚本） | **否**（硬门禁） |
| S2 · 求值观测 | `views data <id>`、`views trace <id>` | 当前数据、完整执行轨迹与每步输入输出 | 是 |
| S2 · 扩展点执行 | `extensions run <name>` | 执行 Python 扩展点并展示统一变更事件 / Verdict | 是 |
| S2 · 评估与结果 | `run <view-id> [--evaluator <name>]`、`results list [--view <id>] [--limit <n>]` | 单次无状态评估并落结果记录、查询结果记录 | 是（`run`）/ 否（`results list`） |
| S3 · 门禁体检 | `check [id]`、`doctor`、`extensions check` | 全量/单视图门禁校验、数据-轨迹一致性校验、Python 扩展点契约体检 | 是（doctor / extensions check） |
| S4 · 变更维护 | `views create/update/delete`、`sources register`、`extensions register` | agent 自助维护视图、数据源与 Python 扩展点（原子持久化） | 否（写前跑门禁与契约体检） |

信息同样渐进展开：默认输出人读摘要 → `--verbose` 展开完整上下文（含轨迹每步输入输出、来源分布、结果记录证据）→ `--json` 输出完整结构化信封。

## 二、严格门禁规则

任一门禁失败即短路，不执行求值、不产出业务数据，返回全部命中的诊断。

| 规则码 | 门禁 | 业务依据 |
|---|---|---|
| `G0_STAGE_LOCK` | 阶段能力未开放时拒绝，并给出解锁条件 | 渐进式能力开放（保留供后续阶段使用） |
| `G1_VIEW_EXISTS` | 视图 ID 必须已注册；失败时列出全部候选 ID | 避免静默空结果 |
| `G2_LAZY_INSPECT` | S1 命令只读取定义，响应不得包含结果行或事件统计 | D1 视图惰性求值 |
| `G3_OPERATOR_WHITELIST` | 算子链非空，且只能由静态算子集构成 | D12 不允许 agent 自定义新算子 |
| `G4_OPERATOR_SEMANTICS` | 算子顺序与参数合法：`Join` 不得为首算子；`WindowAgg`/`Compare` 为终止算子；禁止连续 `FoldLatest`；`window_sec > 0`；`Compare` 两侧来源不同；`Filter`/`Join` 关键参数非空 | 保证视图可回放、可对账 |
| `G5_SOURCE_BOUND` | **主来源与算子引用的来源**都必须在已注册来源集合内 | 防止引用不存在来源导致静默空结果 |
| `G6_RESULT_CONSISTENCY` | `doctor` 校验每个视图的 `/data` 与 `/trace` 结果严格一致 | D13 数据与轨迹同源 |
| `G7_PYTHON_CONTRACT` | Python 扩展点已注册、脚本存在、输出满足统一变更事件 / Verdict schema、超时与进程隔离生效 | D15 高自由度定制不破坏可回放、可对账的地基 |
| `G8_REGISTRY_WRITE` | 写标识合法、内置资产不可覆盖/删除、目标存在性、算子链协议合法、上下文为 JSON 对象、注册表可原子写入且格式合法 | S4 自助维护的写入安全边界 |

## 三、S4 维护命令示例

```bash
# 1. 注册 Python adapter（先过 G7 契约体检）
monitor-cli extensions register my-adapter --kind adapter --script python_plugins/adapters/verdict_log_adapter.py

# 2. 注册数据源（绑定已注册 adapter 与其上下文）
monitor-cli sources register 自建判责日志 --adapter my-adapter --context '{"source":"自建判责日志"}'

# 3. 创建视图（G3/G4/G5/G8 全部通过后才原子落盘）
monitor-cli views create my-verdict --name 自建日志判责 --source 自建判责日志 \
  --operators '[{"type":"FoldLatest"}]'

# 4. 更新 / 删除 / 查询
monitor-cli views update my-verdict --name 新名称
monitor-cli views delete my-verdict
monitor-cli views data my-verdict

# 5. 评估一次并落结果记录（命中与否都记）
monitor-cli run my-verdict
monitor-cli results list --json
```

注册表默认位于 `<workspace>/data/registry.json`，可用 `MONITOR_REGISTRY_PATH` 覆盖；采用「临时文件 + 替换」原子写，损坏文件返回明确诊断而不静默丢弃。

## 四、返回信封（充足信息）

所有命令统一返回结构化信封（`--json` 原样输出；人读模式逐项展示）：

```
schema_version: "1.0"
command:        "views data current-verdict"
stage:          "S2"
status:         "ok" | "denied" | "error"
gate:           { passed: ["G1", ...], failed: [] }
data:           { ... }        // 命令相关充足上下文：视图定义、事件统计、列与行、轨迹节点与连线、结果记录
diagnostics:    [ { code, severity, rule, location, expected, actual, hint } ]
next_actions:   [ "monitor-cli views trace current-verdict", ... ]
```

退出码：`0` 成功；`2` 门禁拒绝；`1` 业务错误；`64` 用法错误。任何拒绝路径均携带下一步建议。
