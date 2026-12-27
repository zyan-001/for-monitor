//! monitor-server 启动入口：前后端分离的 HTTP API，并托管独立前端页面。
//! 定时任务默认不执行；显式指定周期（--interval <秒> / MONITOR_SCHEDULER_INTERVAL_SEC）
//! 或在定时任务页面启用后按配置周期执行。

use axum::routing::get_service;
use axum::Router;
use monitor_server::api::router;
use monitor_server::registry;
use monitor_server::runtime;
use std::net::SocketAddr;
use tower_http::services::ServeFile;

fn scheduler_interval() -> Option<u64> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if matches!(arg.as_str(), "--interval" | "--scheduler-interval-sec") {
            if let Some(value) = args.next() {
                if let Ok(sec) = value.parse::<u64>() {
                    if sec > 0 {
                        return Some(sec);
                    }
                }
            }
        }
    }
    std::env::var("MONITOR_SCHEDULER_INTERVAL_SEC")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|sec| *sec > 0)
}

#[tokio::main]
async fn main() {
    // 前端独立根目录 `web/`：后续加强时在此扩展静态资源，不动后端路由。
    let index = if std::path::Path::new("web/index.html").exists() {
        "web/index.html".to_string()
    } else {
        registry::workspace_root()
            .join("web")
            .join("index.html")
            .to_string_lossy()
            .into_owned()
    };

    if let Some(interval_sec) = scheduler_interval() {
        runtime::update_config(true, interval_sec).expect("写入定时任务配置失败");
        println!("monitor-server scheduler enabled: every {}s", interval_sec);
    }
    runtime::start_periodic();

    let app: Router = router().route("/", get_service(ServeFile::new(index)));
    let addr: SocketAddr = "127.0.0.1:3000".parse().expect("合法监听地址");
    println!("monitor-server listening on http://{}", addr);
    let listener = tokio::net::TcpListener::bind(addr).await.expect("绑定端口失败");
    axum::serve(listener, app).await.expect("服务异常退出");
}
