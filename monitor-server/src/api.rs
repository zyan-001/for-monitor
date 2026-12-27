//! 薄路由层：只做路径解析与响应组装，业务逻辑全部委托 acl / service 深模块。

use crate::{acl, plugins};
use axum::extract::Path;
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use tower_http::cors::{Any, CorsLayer};

pub fn router() -> Router {
    Router::new()
        .route("/api/adapters", get(list_adapters))
        .route("/api/adapters/{name}/check", post(check_adapter))
        .route("/api/adapters/{name}/load", post(load_adapter))
        .route("/api/adapters/{name}", delete(remove_adapter))
        .route("/api/rules", get(list_rules))
        .route("/api/rules/{name}/check", post(check_rule))
        .route("/api/rules/{name}/load", post(load_rule))
        .route("/api/rules/{name}", delete(remove_rule))
        .route("/api/views", get(list_views))
        .route("/api/views/{id}/data", get(view_data))
        .route("/api/views/{id}/trace", get(view_trace))
        .route("/api/logs", get(list_logs))
        .route("/api/alerts", get(list_alerts))
        .route("/api/scheduler", get(get_scheduler))
        .route("/api/scheduler/config", put(update_scheduler))
        .route("/api/scheduler/run", post(run_scheduler))
        .route("/api/health", get(|| async { "ok" }))
        .layer(CorsLayer::new().allow_origin(Any).allow_methods(Any).allow_headers(Any))
}

fn action_status(dto: &acl::ActionDto) -> StatusCode {
    if dto.ok { StatusCode::OK } else { StatusCode::BAD_REQUEST }
}

async fn list_adapters() -> Json<serde_json::Value> {
    Json(acl::plugins_dto(plugins::PluginKind::Adapter))
}

async fn check_adapter(Path(name): Path<String>) -> Json<acl::ActionDto> {
    Json(acl::check_plugin_dto(plugins::PluginKind::Adapter, &name))
}

async fn load_adapter(Path(name): Path<String>) -> (StatusCode, Json<acl::ActionDto>) {
    let dto = acl::load_plugin_dto(plugins::PluginKind::Adapter, &name);
    (action_status(&dto), Json(dto))
}

async fn remove_adapter(Path(name): Path<String>) -> (StatusCode, Json<acl::ActionDto>) {
    let dto = acl::remove_plugin_dto(plugins::PluginKind::Adapter, &name);
    (action_status(&dto), Json(dto))
}

async fn list_rules() -> Json<serde_json::Value> {
    Json(acl::plugins_dto(plugins::PluginKind::Rule))
}

async fn check_rule(Path(name): Path<String>) -> Json<acl::ActionDto> {
    Json(acl::check_plugin_dto(plugins::PluginKind::Rule, &name))
}

async fn load_rule(Path(name): Path<String>) -> (StatusCode, Json<acl::ActionDto>) {
    let dto = acl::load_plugin_dto(plugins::PluginKind::Rule, &name);
    (action_status(&dto), Json(dto))
}

async fn remove_rule(Path(name): Path<String>) -> (StatusCode, Json<acl::ActionDto>) {
    let dto = acl::remove_plugin_dto(plugins::PluginKind::Rule, &name);
    (action_status(&dto), Json(dto))
}

async fn list_views() -> Json<acl::ViewListDto> {
    Json(acl::list_dto())
}

async fn view_data(Path(id): Path<String>) -> Result<Json<acl::ViewDataDto>, StatusCode> {
    acl::data_dto(&id).map(Json).ok_or(StatusCode::NOT_FOUND)
}

async fn view_trace(Path(id): Path<String>) -> Result<Json<acl::ViewTraceDto>, StatusCode> {
    acl::trace_dto(&id).map(Json).ok_or(StatusCode::NOT_FOUND)
}

async fn list_logs() -> Json<acl::LogListDto> {
    Json(acl::logs_dto())
}

async fn list_alerts() -> Json<acl::AlertListDto> {
    Json(acl::alerts_dto())
}

async fn get_scheduler() -> Json<serde_json::Value> {
    Json(acl::scheduler_dto())
}

async fn update_scheduler(Json(body): Json<serde_json::Value>) -> (StatusCode, Json<acl::ActionDto>) {
    let dto = acl::update_scheduler_dto(&body);
    (action_status(&dto), Json(dto))
}

async fn run_scheduler() -> (StatusCode, Json<acl::ActionDto>) {
    let dto = acl::run_scheduler_dto();
    (action_status(&dto), Json(dto))
}
