//! Kind listings use the registry. Single-model lookups use the same dynamic, key-filtered
//! catalog as `GET /v1/models`.
use axum::{
    Json, Router,
    extract::Path,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};

use crate::{providers, server::AppState};
use axum::extract::State;

// URL slug -> registry kinds. `web` covers webSearch and webFetch, as in JS.
fn kinds_for_slug(slug: &str) -> Option<&'static [&'static str]> {
    Some(match slug {
        "image" => &["image"],
        "tts" => &["tts"],
        "stt" => &["stt"],
        "embedding" => &["embedding"],
        "image-to-text" => &["imageToText"],
        "web" => &["webSearch", "webFetch"],
        "systemone" => &["systemone"],
        _ => return None,
    })
}

fn model_kind(m: &providers::Model) -> &str {
    m.metadata.get("kind").and_then(Value::as_str).unwrap_or("llm")
}

pub fn router() -> Router<AppState> {
    Router::new().route("/v1/models/{*model}", get(by_path).options(crate::server::models_preflight))
}

async fn by_path(
    State(state): State<AppState>,
    access: Option<axum::extract::Extension<crate::services::key_access::KeyAccess>>,
    Path(model): Path<String>,
) -> Response {
    let model = model.trim_matches('/').to_string();
    if let Some(kinds) = kinds_for_slug(&model) {
        let entries: Vec<Value> = providers::all()
            .iter()
            .flat_map(|p| {
                p.models.iter().filter_map(move |m| {
                    let kind = model_kind(m);
                    kinds.contains(&kind).then(|| {
                        json!({
                            "id": format!("{}/{}", p.alias, m.id),
                            "object": "model",
                            "owned_by": p.id,
                            "kind": kind,
                        })
                    })
                })
            })
            .collect();
        let data = match &access {
            Some(axum::extract::Extension(a)) => {
                let mut kept = Vec::with_capacity(entries.len());
                for entry in entries {
                    if a.allows_entry(&state.db, &entry).await {
                        kept.push(entry);
                    }
                }
                kept
            }
            None => entries,
        };
        return Json(json!({"object":"list","data":data})).into_response();
    }
    let catalog = crate::server::build_models_list(&state, access.map(|a| a.0)).await;
    let found = catalog["data"].as_array().and_then(|models| models.iter().find(|v| v["id"] == model));
    match found {
        Some(v) => Json(v).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"error":{
                "message": format!("The model '{model}' does not exist or you do not have access to it."),
                "type": "invalid_request_error",
                "code": "model_not_found",
            }})),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use crate::api::routes::test_support::{app, call};
    use axum::{body::Body, http::{Request, StatusCode}};

    #[tokio::test]
    async fn unknown_model_is_404_openai_error() {
        let (router, _) = app().await;
        let (status, v) = call(router, Request::get("/v1/models/nope/none").header("authorization", "Bearer sk-test").body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(v["error"]["code"], "model_not_found");
    }

    #[tokio::test]
    async fn single_lookup_matches_dynamic_catalog() {
        let (router, db) = app().await;
        sqlx::query("INSERT INTO providerConnections(id,provider,authType,isActive,data,createdAt,updatedAt) VALUES('single','commandcode','apikey',1,$1,'now','now')")
            .bind(r#"{"providerSpecificData":{"enabledModels":["custom-seat","disabled-seat"]}}"#)
            .execute(&db)
            .await
            .unwrap();
        crate::db::kv_set(&db, "disabledModels", "cmc", r#"["disabled-seat"]"#).await.unwrap();
        for (id, expected) in [("cmc/custom-seat", StatusCode::OK), ("cmc/disabled-seat", StatusCode::NOT_FOUND)] {
            let (status, body) = call(router.clone(), Request::get(format!("/v1/models/{id}")).header("authorization", "Bearer sk-test").body(Body::empty()).unwrap()).await;
            assert_eq!(status, expected);
            if status == StatusCode::OK { assert_eq!(body["id"], id); }
        }
    }

    #[tokio::test]
    async fn kind_slug_lists_list_object() {
        let (router, _) = app().await;
        let (status, v) = call(router, Request::get("/v1/models/tts").header("authorization", "Bearer sk-test").body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["object"], "list");
        assert!(v["data"].as_array().is_some_and(|a| a.iter().all(|m| m["kind"] == "tts")));
    }
}
