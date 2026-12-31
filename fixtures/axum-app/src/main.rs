use axum::{Router, routing::get};

#[cfg(feature = "broken-routes")]
mod broken;
mod loans;

const API: &str = "/api";

fn app() -> Router {
    let api = library_catalog::router().merge(loans::router());
    let app = Router::new().nest(API, api).route("/health", get(|| async { "ok" }));
    #[cfg(feature = "broken-routes")]
    let app = app.merge(broken::router());
    app
}

#[tokio::main]
async fn main() {
    let app = app(); // Set a breakpoint here
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await.expect("port 3000 is free");
    println!("Listening on http://{}", listener.local_addr().expect("a bound address"));
    axum::serve(listener, app).await.expect("the server runs");
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    async fn status(path: &str) -> StatusCode {
        let request = Request::get(path).body(Body::empty()).unwrap();
        app().oneshot(request).await.unwrap().status()
    }

    #[tokio::test]
    async fn every_part_has_its_prefix() {
        for path in ["/health", "/api/books", "/api/books/2", "/api/loans/7"] {
            assert_eq!(status(path).await, StatusCode::OK, "{path}");
        }
        assert_eq!(status("/books").await, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn fails_when_asked_to() {
        let wanted = if std::env::var_os("OPENIDEA_FAIL").is_some() { StatusCode::IM_A_TEAPOT } else { StatusCode::OK };
        assert_eq!(status("/health").await, wanted);
    }
}
