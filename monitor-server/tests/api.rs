#![allow(non_snake_case)]
//! HTTP API 业务功能测试：前端拿到的数据与流程图均来自 core 真实求值。

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use monitor_server::api::router;
use serde_json::Value;
use tower::ServiceExt;

async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

#[tokio::test]
async fn 视图清单返回所有已注册视图() {
    let app = router();
    let (status, json) = get(&app, "/api/views").await;

    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = json["views"]
        .as_array()
        .expect("应返回 views 数组")
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 4);
    assert!(names.contains(&"当前判责状态"));
    assert!(names.contains(&"罚款明细"));
}

#[tokio::test]
async fn 当前判责状态的数据反映改判与撤销() {
    let app = router();
    let (status, json) = get(&app, "/api/views/current-verdict/data").await;

    assert_eq!(status, StatusCode::OK);
    let columns = json["columns"].as_array().expect("应返回 columns");
    let id_col = columns.iter().position(|c| c == "entity_id").expect("应包含 entity_id 列");
    let verdict_col = columns.iter().position(|c| c == "verdict").expect("应包含 verdict 列");
    let rows = json["rows"].as_array().expect("应返回 rows");
    assert_eq!(rows.len(), 3, "L-3 已撤销，不出现在当前状态");
    let l1 = rows.iter().find(|r| r[id_col] == "L-1").expect("应包含 L-1");
    assert_eq!(l1[verdict_col], "无责", "L-1 改判后应为无责");
}

#[tokio::test]
async fn 轨迹与当前数据同源且数据流连续() {
    let app = router();
    let (_, data) = get(&app, "/api/views/current-verdict/data").await;
    let (status, trace) = get(&app, "/api/views/current-verdict/trace").await;

    assert_eq!(status, StatusCode::OK);
    let nodes = trace["nodes"].as_array().expect("应返回 nodes");
    let kinds: Vec<&str> = nodes.iter().map(|n| n["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds.first(), Some(&"source"));
    assert!(kinds.contains(&"adapt"));
    assert!(kinds.contains(&"op"));
    assert_eq!(kinds.last(), Some(&"out"));

    for pair in nodes.windows(2) {
        assert_eq!(pair[0]["output"], pair[1]["input"], "相邻节点的数据流必须连续");
    }
    assert_eq!(trace["result"]["rows"], data["rows"], "轨迹结果必须与数据接口严格一致");
}

#[tokio::test]
async fn 跨源对账轨迹包含双来源节点并算出不一致率() {
    let app = router();
    let (status, trace) = get(&app, "/api/views/inconsistency/trace").await;

    assert_eq!(status, StatusCode::OK);
    let sources: Vec<_> = trace["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["kind"] == "source")
        .collect();
    assert_eq!(sources.len(), 2, "引擎与人工认定各产出一个来源节点");
    let adapter = trace["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["kind"] == "adapt")
        .unwrap();
    assert_eq!(
        trace["edges"].as_array().unwrap().iter().filter(|e| e["to"] == adapter["id"]).count(),
        2,
        "两个来源都汇入 adapter"
    );
    let rate = trace["result"]["rows"][0][0].as_str().unwrap();
    assert!((rate.parse::<f64>().unwrap() - 1.0 / 3.0).abs() < 1e-6, "3 条配对中 1 条不一致");
}

#[tokio::test]
async fn 罚款明细轨迹包含真实关联算子与订单金额() {
    let app = router();
    let (status, trace) = get(&app, "/api/views/fine-detail/trace").await;

    assert_eq!(status, StatusCode::OK);
    let titles: Vec<&str> = trace["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["title"].as_str().unwrap())
        .collect();
    assert!(titles.iter().any(|t| t.contains("Join")), "轨迹应包含真实关联算子");
    let result = &trace["result"];
    let rows = result["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let amount_col = result["columns"].as_array().unwrap().iter().position(|c| c == "amount").expect("应包含 amount 列");
    assert_eq!(rows[0][amount_col], "12000", "应关联出订单金额");
}

#[tokio::test]
async fn 防腐层不泄漏领域类型且未知视图返回404() {
    let app = router();
    let (status, trace) = get(&app, "/api/views/verdict-trend/trace").await;
    assert_eq!(status, StatusCode::OK);
    let text = trace.to_string();
    assert!(!text.contains("TraceNodeKind"), "HTTP 契约不得泄漏 core 枚举类型");
    assert!(!text.contains("Operator::"), "HTTP 契约不得泄漏 core 内部类型");

    let (missing, _) = get(&app, "/api/views/not-exist/data").await;
    assert_eq!(missing, StatusCode::NOT_FOUND);
}
