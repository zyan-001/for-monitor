# 事件驱动临时监控平台 — 架构决策记录（ADR）

> 状态：已归档（截至 2026-12-27）
> 定位：临时监控 + 数据实验；价值验证后下沉到大平台长期物化
> 总纲：**平台只是工具** —— 只把「暴露出去的抽象 / 接口 / 原语」做好，业务逻辑（折叠怎么写、判定怎么写）交给 agent 各写各的，平台不替 agent 兜业务正确性。

---

## 背景

公司存在多种异构数据源，很多监控/分析需求需要定制化处理才能拿到真正需要的数据，单一数据源难以满足。目标：通过 `adapters` 封装各数据源，在聚合层用 Calcite 等组件做灵活封装，让 agent 用单一语法快速实验各种数据视图，再由规则层统一监控。整个系统事件驱动，规则组订阅某些事件触发。

---

## 已敲定的决策

### D1 · 视图 = 惰性求值（懒），不预计算
- **决策**：视图存的是「查询定义」，谁查谁现算；不存在"就绪"状态。
- **理由**：定位是临时监控 + 实验，价值验证后才下沉做长期物化。
- **代价**：无预计算，查询延迟取决于数据源与折叠量（量级内可接受）。

### D2 · 单一语法（Calcite）+ 可插拔 adapters
- **决策**：Calcite 提供跨异构源查询；adapters 封装各数据源，抽象为「可插拔接口」。
- **代价**：Calcite 下推能力决定性能；不追求把各引擎最强能力全暴露。

### D3 · adapter 必须暴露「变更事件」能力
- **决策**：adapter 需能回答"自上次后，哪些行新增/更新/删除"。变更来源 = 业务源 CDC，**没有的用日志数据源重建**。
- **理由**：判责等关键数据会改判/撤销，只按"新增"判断会漏掉改判。

### D4 · 事件是第一等公民（事件溯源）
- **决策**：被监控实体的生命周期变化统一建模为「变更事件」；"当前状态" = 事件流折叠结果，**不单独存状态表**。
- **最小字段集**：`entity_id`（稳定主键）+ `seq`（可排序版本）+ `event_time`（业务时间）+ `event_type`（create/update/delete）+ `before/after` + `source`。已确认三样关键字段都具备。
- **代价**：读放大（折叠随历史膨胀），量级内可接受；快照作为可选、可丢弃的派生缓存，暂不实做。

### D5 · 触发器 = 中心调度器（周期可配置）
- **决策**：调度器按可配置周期扫描，触发条件 = 该数据源本周期内「新增 ∪ 更新 ∪ 删除」非空；有变化才派发评估事件，无变化跳过。
- **废除**：原"视图 A 就绪"事件语义，替换为"数据变化（增量已可用）"。

### D6 · 订阅路由 = 订阅表驱动（粒度落在视图层）
- **决策**：规则组订阅视图，订阅关系由「规则组 → 视图 → 数据源」依赖图**自动解析**，不手写、不订阅到字段谓词级。
- **理由**：手写订阅表易产生"数据变了但规则没被唤醒"的静默漏报。

### D7 · 规则 = 视图 + 判定器（统一 A/B/C）
- **决策**：A（阈值断言）/ B（派生指标）/ C（跨源对账）统一在「视图 + 判定器」抽象下；区别只在视图复杂度，判定层统一。
- **判定器**：代码判定器 `Evaluator(result_set) -> Verdict`，暂不做 DSL，只抽象接口。

### D8 · 结果记录为一等公民，告警降级
- **决策**：每次评估无条件落一条结果记录（命中与否都记）；告警 = 结果记录的派生/订阅，暂不做独立状态机。
- **理由**：实验期要看的是"命中了没、为什么"，告警生命周期是下沉后才需要的东西。

### D9 · 无状态快照重算（立场甲）
- **决策**：每次评估 = 对当前窗口数据的全量重算，不维护跨次评估的去重状态。改判导致"命中翻转"是忠实反映数据变化，不是 bug。
- **理由**：验证正确性最怕去重逻辑写错漏掉改判；无状态重算天然免疫，且完美支持回测/对账。

### D10 · 异步评估 + 隔离沙箱
- **决策**：调度器只派评估请求，worker 池消费；判定器（agent 写的代码）跑在隔离沙箱，带超时。
- **理由**：代码判定器运行时长不可控，同步会拖死调度器。

### D11 · 规则组按主题划分 + 组间不依赖
- **决策**：规则组 = 按监控主题/业务域划分，同时承担执行隔离 + 订阅路由 + 权限边界三重职责；组与组互不依赖。
- **量级**：峰值 10 万/小时，不需要流式框架。

---

## 待定项（悬空点）

1. **诊断触发时机**：Agent「诊断与规则申请」是"命中自动触发"还是"人主动触发"？—— 未正面确认。
2. **告警生命周期**：结果记录如何派生为告警、告警的去重/抑制/恢复状态机何时引入。—— 暂缓，下沉时再做。
3. **agent 沙箱鉴权**：agent 写代码判定器时的执行沙箱边界、鉴权、资源配额。—— 未细化。

---

## 技术选型（2026-12-26 追加）

### 实现语言：Rust（宿主/引擎）+ Python（判定器）

- **Rust 负责**：事件总线、中心调度器、adapter、视图（查询）执行、结果记录存储——需要"稳、快、长期跑"的部分。
- **Python 负责**：判定器（agent 各写各的 `evaluate(result_set) -> Verdict`），跑在**独立 worker 进程池**里。
- **边界**：通过**进程边界**隔离（子进程 / gRPC），不使用 PyO3 把 Python 塞进 Rust（避免 GIL、崩溃波及、部署复杂度）。

### D12 · 放弃 Calcite，查询层用 Rust 原生「统一查询语言」（非 SQL）

- **决策**：不引入 Calcite（Java 生态，跨语言调用成本不值）；也不用 DataFusion 这类 SQL 执行引擎。视图用 **Rust 静态算子层**表达（`filter` / `map` / `fold_latest` / `window_agg` / `join` / `compare` 等），统一查询语言是**算子链**而非 SQL。
- **理由**：数据本质是"事件流 + 折叠"，算子语义（按 `entity_id` 取 `seq` 最大）比 SQL 的 GROUP BY 更自然；快速实验需要可组合算子而非 SQL 方言；彻底甩掉重组件，符合"更稳、更轻、自己掌控"。
- **边界（关键）**：视图 = 静态算子链（**可回放、可对账、可下沉**），**不允许 agent 在视图层自定义新算子**；所有定制逻辑统一下沉到 Python 判定器层。列式存储用 Arrow（Apache Arrow / arrow-rs）。

### 技术栈映射（三根柱子）

| 层 | 技术 | 说明 |
|----|------|------|
| 宿主/引擎 | Rust | 事件总线、调度器、adapter、算子执行、结果记录 |
| 查询/视图 | Rust 静态算子层 + arrow-rs | 统一查询语言（算子链），非 SQL |
| 判定器 | Python worker 进程池 | agent 各写各的，进程边界隔离 |

### 数据源
ClickHouse 日志（2102/事件日志）、StarRocks ODS（订单/事件/配置）、判责引擎（可改判/撤销）、其他业务源

---

## 待定项（悬空点）

1. **诊断触发时机**：Agent「诊断与规则申请」是"命中自动触发"还是"人主动触发"？—— 未正面确认。
2. **告警生命周期**：结果记录如何派生为告警、告警的去重/抑制/恢复状态机何时引入。—— 暂缓，下沉时再做。
3. **agent 沙箱鉴权**：agent 写代码判定器时的执行沙箱边界、鉴权、资源配额。—— 未细化。
4. ~~**Rust↔Python 数据边界**~~：**已定 = Arrow IPC**（本地进程间零拷贝，Rust arrow-rs ↔ Python PyArrow 同生态对齐）。

---

## 开发纪律：业务功能导向的 TDD

- **测试先于实现**，且测试表达的是**业务语义**，不是代码结构。
- 原则：Rust 编译器已保证语法/类型正确，TDD 的目标**不是**验证"语法对不对"，而是**先固化"业务行为应该是什么"**，再写代码满足它。
- 反例（禁止）：`assert fold 传 max_by(seq) 返回正确行` —— 锁死实现细节。
- 正例（推荐）：`assert 判责事件被改判后，fold_latest 视图返回改判后的新值` —— 表达业务断言，保留重构自由。
- 每个里程碑（M0–M5）都以"写失败的业务测试"为第一步。

---

## D13 · 前后端分离与执行轨迹可视化

- **决策**：平台起 Rust HTTP server（`monitor-server`，axum），前端是独立静态页面（`view-layer-workbench.html`），通过 REST API 消费。
  - `GET /api/views`：视图清单（只读定义，不触发求值）
  - `GET /api/views/{id}/data`：视图当前数据
  - `GET /api/views/{id}/trace`：视图完整执行轨迹（节点 / 连线 / 每步真实输入输出 / 最终结果）
- **数据来源**：`monitor-core::view::View::evaluate_with_trace` 是一次求值的深模块接口；`evaluate` 复用它取 `.result`，从机制上保证「当前数据」与「清洗赋值流程图」严格同源。前端不再硬编码任何视图或流程数据。
- **分层与抽象纪律**：
  - **防腐层 `acl.rs`**：`monitor-core` 不依赖 serde / HTTP；领域模型与 HTTP DTO 的双向转换集中在防腐层，领域枚举名（如 `TraceNodeKind`）与算子内部类型不泄漏到接口。未来接入真实外部数据源的协议翻译也只落在此层。
  - **深模块 `catalog.rs` / `service.rs`**：对外接口极简（目录只暴露 `all()` / `events_for(id)`；服务只暴露清单 / 数据 / 轨迹），隐藏事件构造、CDC 与日志重建分流、跨源汇合、轨迹组装等复杂度。
  - **薄路由 `api.rs`**：只做路径解析和响应组装。
- **配套修正**：`Compare` 算子按 `(entity_id, source)` 各自折叠到最新状态后再配对，避免把引擎改判前的旧结论用于跨源对账；静态算子层新增 `Join`（按稳定主键关联右侧来源最新状态），使「罚款明细」可由真实算子链算出。

### 验收状态

- `cargo test --workspace` 全量通过（core 35 + server 6 = 41 个测试，0 失败 / 0 警告）。
- 真实 HTTP 联调通过：`http://127.0.0.1:3000/` 页面由 server 托管，`/api/views`、`/data`、`/trace` 返回结果与轨迹自洽。

---

## D14 · 渐进式 CLI 与严格门禁（agent 操作面）

- **决策**：新增 `monitor-cli` 作为 agent 的操作面，遵循「深模块 + 薄壳」：
  - 对外只有 `execute(args) -> Outcome` 与 `inspect_view(...)` 两个业务入口；命令解析、门禁、求值调用、诊断组装、渐进输出全部封装在深模块内；`main.rs` 只负责打印与退出码。
  - 复用 `monitor-server` 的 `catalog` / `service` / `acl`（不重复实现视图目录与求值），与 HTTP API 严格同源。
- **渐进式能力**：S1 只读查看（`views list` / `show`，硬门禁不触发求值）→ S2 求值观测（`views data` / `trace`）→ S3 门禁体检（`check` / `doctor`）→ S4 变更维护（当前锁定，给出解锁条件）。信息按「摘要 → `--verbose` 详情 → `--json` 完整信封」渐进展开。
- **严格门禁**：`G0_STAGE_LOCK`、`G1_VIEW_EXISTS`、`G2_LAZY_INSPECT`、`G3_OPERATOR_WHITELIST`、`G4_OPERATOR_SEMANTICS`、`G5_SOURCE_BOUND`、`G6_RESULT_CONSISTENCY`；任一失败即短路不求值，返回含规则码、位置、期望、实际、修复建议与下一步命令的完整诊断。规则见 `docs/cli-contract.md`。
- **TDD**：11 个业务功能契约测试先红后绿；`cargo test --workspace` 全量 52 passed / 0 failed / 0 警告。

---

## D15 · Python 双扩展点（adapter + 判定器）

- **决策**：adapters 与判定器都支持 Python 高自由度定制。Python 位于视图算子链的**两端**：
  - **数据进入端**：Python adapter 做任意数据源接入、清洗、字段映射与日志重建，输出必须是统一变更事件（`entity_id` / `seq` / `event_time` / `event_type` / `source` / `before` / `after`）。
  - **结论产出端**：Python 判定器做任意业务判断，输出 `Verdict { hit, reason, evidence }`。
  - **中间不变**：视图层仍是 Rust 静态算子链（D12），不允许自定义算子。高自由度被严格限制在两端，中间保持可回放、可审计、可下沉。
- **分层与抽象纪律**：
  - `monitor-core` 新增 `ChangeEventSource` trait，保持纯净（不依赖 serde / 进程 / HTTP）；`TableAdapter` 实现之，Python adapter 亦遵守同一契约。
  - `monitor-server/src/python.rs` 是双扩展点统一深模块：对外仅 `registered` / `run_adapter` / `run_evaluator` / `check`，隐藏进程启动、超时 kill、stderr 采集与耗时统计。
  - `monitor-server/src/acl.rs` 是唯一协议翻译层：Python JSON / Arrow IPC ↔ core 领域模型，含严格 schema 校验与精确下标诊断；外部协议不泄漏进 core。
  - 双协议：`Protocol::Json`（零依赖标准库）与 `Protocol::ArrowIpc`（需 PyArrow），由 ACL 归一化为同一领域结果。
- **门禁与 CLI**：新增 `G7_PYTHON_CONTRACT`（脚本存在、契约校验、超时隔离、失败诊断）；渐进开放 `extensions list`（S1 只读）/ `extensions check`（S3 体检）/ `extensions run <name>`（S2 执行），`extensions register` 归属 S4 锁定。详见 `docs/python-extensions.md`。
- **TDD 与验收**：server 9 个 + CLI 5 个业务测试先红后绿；`cargo test --workspace` 全量 **66 passed / 0 failed / 0 警告**。内置真实可执行脚本（现位于 `python_plugins/adapters/verdict_log_adapter.py` 与 `python_plugins/rules/verdict_rule.py`），CLI 真机验证通过；目录形态见 D17。

---

## D16 · S4 持久化注册中心、结果记录落地与定时调度循环

- **决策**：开放 S4 变更维护能力，并让定时任务与结果记录（D8）真正落地：
  - **持久化注册中心 `registry.rs`**：深模块，统一保存自定义视图、注册数据源、Python 扩展点与结果记录；默认 `<workspace>/data/registry.json`，`MONITOR_REGISTRY_PATH` 可覆盖；「临时文件 + 替换」原子写，损坏文件返回明确诊断而不静默丢弃。只存数据，不依赖 `catalog` / `python`，避免循环依赖。
  - **目录合并与来源统一**：`catalog.rs` 合并内置样例与持久化定义；`ViewSpec` 显式声明实际依赖来源集合 `sources`，内置来源经内置表构造、注册来源经绑定的 Python adapter 采集，自定义视图可直接引用内置来源与注册来源。
  - **写门禁 `G8_REGISTRY_WRITE`**：标识格式、内置资产保护、目标存在性、算子链 JSON 白名单解析、上下文 JSON 对象校验、注册表原子写。写前必须同时通过 G3/G4/G5（视图）、G7（Python 契约体检）。
  - **结果记录（D8 落地）**：`ResultRecord`（`rule / window / verdict{hit,reason,evidence} / event_time / failed`）为一等公民，每次评估无条件落一条，命中与否、判定器异常都记；`runtime::run_once_for_view` 与定时循环共用同一入口，CLI 提供 `run <view-id>` 与 `results list`。
  - **定时调度循环 `runtime.rs`**：显式指定周期后按可配置周期运行；采集全部注册来源 → 有变化才按「规则组 → 视图 → 来源」依赖图自动解析订阅 → 无状态快照重算 → Python 判定器评估 → 落结果记录。修正 `Scheduler::tick` 同周期按规则组去重，避免一个组因多个来源变化被重复派发与重复落盘。
- **分层与抽象纪律**：`acl.rs` 唯一负责视图算子链 JSON ↔ core 领域算子的协议翻译；`catalog` / `registry` / `runtime` / `python` 均为深模块；CLI 仍为单一 `execute(args) -> Outcome` 深模块 + 薄 `main.rs`。
- **测试与验收**：新增 16 个业务测试（server registry 5 + runtime 3、CLI S4 8）并补 M3 去重测试；真机验证 S4 全链路（注册 adapter → 注册数据源 → 创建视图 → 消费真实事件 → 评估落盘 → 门禁拒绝）与 server 定时循环（2 个 tick 落 8 条结果记录）。`cargo test --workspace` 全量 **83 passed / 0 failed / 0 警告**。

---

## D17 · 插件目录、模板与登记文件（2026-12-27）

- **决策**：`python_plugins/` 收敛为 `interface/` + `adapters/` + `rules/` + `register.json` 四部分：
  - `interface/adapter.py` 与 `interface/rule.py` 是唯一模板，分别定义 `AdapterInterface.collect(context)` 与 `RuleInterface.evaluate(rows)` 及 `run()` 入口；
  - 插件只需放对子目录、继承模板并实现约定方法，且在 `register.json` 登记，即可被平台注册；
  - `register.json` 是唯一登记来源，包含 `name / script / loaded`，adapter 另含 `source`，rule 另含 `view`；路径可由 `MONITOR_PLUGIN_REGISTER` 覆盖。
- **验活与加载**：`plugins.rs` 用 `importlib` 探针校验继承关系、方法覆盖与样例输出契约；验活失败拒绝加载。`load` / `remove` 持久化到 `register.json`，移除仅删登记、不删脚本。
- **代价与边界**：模板探针额外启动一次 Python 进程；仅发生在验活/加载时，不影响定时评估路径；模板继承为强约束，换取「符合模板即能注册」的可预测性。

## D18 · 审计日志与异常/命中告警（2026-12-27）

- **决策**：流水线 `adapters → 视图 → rules` 全程留痕，并产生两类告警：
  - **审计日志**：`序列 / 时间 / 动作 / 输入 / 输出`，覆盖 `*.check`、`*.load`、`*.remove`、`adapter.collect`、`rule.eval`；序列单调递增，时间 `YYYY-MM-DD HH:MM:SS`（UTC+8），上限 1000 条。
  - **告警**：`序列 / 时间 / 命中的规则id / 告警内容`，规则命中或 adapter/rule 执行异常各落一条；异常只告警不中断宿主。
- **分层**：`audit.rs` 深模块负责序号、时间、落盘与查询；`registry.rs` 扩展 `logs` / `alerts`（带 serde 默认值，兼容旧注册表）。

## D19 · 显式定时任务与极简五页前端（2026-12-27）

- **决策**：
  - 定时任务**默认不启动**，仅在显式指定 `--interval <秒>` 或 `MONITOR_SCHEDULER_INTERVAL_SEC=<秒>` 时启动；
  - 前后端分离：后端 `monitor-server` 提供 `/api/adapters`、`/api/rules`、`/api/views`、`/api/logs`、`/api/alerts` 与插件验活/加载/移除接口，前端 `index.html` 为纯 API 消费页面；
  - 五个页面只展示指定字段：数据源页（已注册 adapters + 验活/加载/移除）、规则页（同上）、视图页（当前数据，移除流程图）、日志页（序列/时间/动作/输入/输出）、告警页（序列/时间/命中的规则id/告警内容）。
- **验收**：全量 `cargo test --workspace` **88 passed / 0 failed / 0 警告**；真机验证默认启动无定时任务、显式 `--interval 2` 产生采集/评估日志与命中告警，五页接口字段严格匹配。
