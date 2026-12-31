//! axum on tokio, the most used Rust web server.
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::Path;
use axum::routing::{any, get, post};
use axum::serve::ListenerExt;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct User {
    id: i64,
    name: &'static str,
    score: f64,
    active: bool,
}

#[derive(Deserialize)]
struct Numbers {
    name: String,
    values: Vec<i64>,
}

#[derive(Serialize)]
struct Total {
    name: String,
    total: i64,
}

async fn user(Path(id): Path<i64>) -> Json<User> {
    Json(User { id, name: "Ada Lovelace", score: 99.5, active: id % 2 == 0 })
}

async fn sum(Json(numbers): Json<Numbers>) -> Json<Total> {
    Json(Total { total: numbers.values.iter().sum(), name: numbers.name })
}

async fn serve() {
    let app = Router::new()
        .route("/plaintext", get(|| async { "Hello, World!" }))
        .route("/users/{id}", get(user))
        .route("/sum", post(sum))
        .route(
            "/echo",
            any(|ws: WebSocketUpgrade| async {
                ws.on_upgrade(|mut socket| async move {
                    while let Some(Ok(message)) = socket.recv().await {
                        if matches!(message, Message::Text(_)) && socket.send(message).await.is_err() {
                            break;
                        }
                    }
                })
            }),
        );
    let port = std::env::var("PORT").unwrap_or_else(|_| "8080".into());
    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}")).await.unwrap();
    axum::serve(listener.tap_io(|io| drop(io.set_nodelay(true))), app).await.unwrap();
}

fn main() {
    let mut builder = match std::env::var("WORKERS").as_deref() {
        Ok("1") => tokio::runtime::Builder::new_current_thread(),
        _ => tokio::runtime::Builder::new_multi_thread(),
    };
    builder.enable_all().build().unwrap().block_on(serve());
}
