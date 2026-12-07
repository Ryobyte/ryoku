use crate::models::SearchResponse;
use crate::server::AppState;
use axum::extract::{Query, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use futures::stream::Stream;
use serde::Deserialize;
use std::convert::Infallible;
use std::time::Duration;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;

#[derive(Debug, Deserialize)]
pub struct SearchQueryParams {
    #[serde(default)]
    pub q: String,
    /// When `raw=1` or `raw=true`, bypasses automatic typo correction and searches exact text.
    #[serde(default)]
    pub raw: Option<String>,
}

impl SearchQueryParams {
    fn skip_spellcheck(&self) -> bool {
        matches!(
            self.raw.as_deref(),
            Some("1") | Some("true") | Some("yes")
        )
    }
}

/// `GET /api/search/stream?q=<query>[&raw=1]`
/// Streams progressive search events as Server-Sent Events (`text/event-stream`).
pub async fn search_stream_handler(
    State(state): State<AppState>,
    Query(params): Query<SearchQueryParams>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let skip_spellcheck = params.skip_spellcheck();
    let rx = state
        .pipeline
        .stream_search_with_options(params.q, skip_spellcheck);

    let stream = ReceiverStream::new(rx).map(|search_event| {
        let payload = serde_json::to_string(&search_event)
            .unwrap_or_else(|_| r#"{"type":"error","message":"serialization failed"}"#.to_string());
        Ok(Event::default().event("search").data(payload))
    });

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(10))
            .text("keep-alive"),
    )
}

/// `GET /api/search?q=<query>[&raw=1]`
/// Aggregates all stages and returns a JSON [`SearchResponse`].
pub async fn search_json_handler(
    State(state): State<AppState>,
    Query(params): Query<SearchQueryParams>,
) -> Json<SearchResponse> {
    let skip_spellcheck = params.skip_spellcheck();
    let response = state
        .pipeline
        .search_all_with_options(params.q, skip_spellcheck)
        .await;
    Json(response)
}

/// `GET /api/suggest?q=<partial>`
/// Returns live spelling / autocomplete suggestions for the search bar.
pub async fn suggest_handler(
    State(state): State<AppState>,
    Query(params): Query<SearchQueryParams>,
) -> Json<serde_json::Value> {
    let suggestions = state.pipeline.suggest(&params.q).await;
    Json(serde_json::json!({
        "query": params.q,
        "suggestions": suggestions
    }))
}
