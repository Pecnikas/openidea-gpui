use axum::extract::Path;
use axum::{Router, routing};

pub fn router() -> Router {
    Router::new().route("/loans/{reader}", routing::get(loans).delete(return_all))
}

async fn loans(Path(reader): Path<u32>) -> String {
    let overdue = 0; // Intentional warning: unused variable.
    format!("Reader {reader} has no loans")
}

async fn return_all(Path(reader): Path<u32>) -> String {
    format!("Reader {reader} returned everything")
}
