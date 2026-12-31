use axum::extract::{Path, Query};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

const BOOKS: &str = "/books";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Book {
    pub id: u32,
    pub title: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Search {
    title: Option<String>,
    page_size: Option<usize>,
}

/// `GET` and `POST /books`, `GET /books/{id}`.
pub fn router() -> Router {
    Router::new().nest(BOOKS, Router::new().route("/", get(list).post(add)).route("/{id}", get(one)))
}

fn shelf() -> Vec<Book> {
    ["Dune", "Emma", "Ulysses"].into_iter().zip(1..).map(|(title, id)| Book { id, title: title.into() }).collect()
}

async fn list(Query(search): Query<Search>) -> Json<Vec<Book>> {
    let wanted = search.title.unwrap_or_default().to_lowercase();
    let found = shelf().into_iter().filter(|b| b.title.to_lowercase().contains(&wanted));
    Json(found.take(search.page_size.unwrap_or(20)).collect())
}

async fn one(Path(id): Path<u32>) -> Json<Option<Book>> {
    Json(shelf().into_iter().find(|b| b.id == id))
}

async fn add(Json(book): Json<Book>) -> Json<Book> {
    // TODO: keep the book.
    Json(book)
}
