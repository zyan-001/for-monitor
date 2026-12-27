//! monitor-server — HTTP 服务层。
//!
//! 分层纪律（前后端分离 + 防腐层 + 深模块）：
//! - `catalog`：深模块，封装视图定义与数据源接入（内置样例 + 注册中心合并）。
//! - `registry`：深模块，S4 变更维护的持久化注册中心（原子写、内置资产边界、结果记录）。
//! - `service`：深模块，对外仅暴露「视图清单 / 当前数据 / 执行轨迹」三个业务动作。
//! - `python`：深模块，双扩展点统一进程运行时。
//! - `acl`：防腐层，隔离 monitor-core 领域模型与 HTTP / Python 传输契约，两侧互不污染。
//! - `api`：薄路由层，只做参数解析与响应组装。

pub mod acl;
pub mod api;
pub mod audit;
pub mod catalog;
pub mod plugins;
pub mod python;
pub mod registry;
pub mod runtime;
pub mod service;
