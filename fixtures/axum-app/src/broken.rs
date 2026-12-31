//! Routes that compile and make Axum panic at startup. The IDE marks each of them; Alt+Enter fixes the first two.

use axum::{Router, routing::get};

pub fn router() -> Router {
    Router::new()
        .route("/readers/:id", get(ok))
        .route("news", get(ok))
        .route("/health", get(ok))
        .nest("/", Router::new().route("/about", get(ok)))
}

async fn ok() -> &'static str {
    "ok"
}
