//! Native and browser clients share a loopback stream. Only the trusted IPC
//! operation can issue a temporary URL. No workspace paths go on the wire.
use super::{ArtifactStorage, Store};
use crate::Result;
use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

struct Ticket {
    store: Store,
    id: String,
    last: Instant,
}
type Tickets = Arc<Mutex<HashMap<String, Ticket>>>;
const LIFETIME: Duration = Duration::from_secs(3600);

pub(crate) struct Streams {
    port: u16,
    tickets: Tickets,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Streams {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Streams {
    pub(crate) async fn start() -> Result<Self> {
        let socket = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|e| e.to_string())?;
        let port = socket.local_addr().map_err(|e| e.to_string())?.port();
        let tickets = Tickets::default();
        let app = Router::new()
            .route("/{ticket}/{mode}", get(Self::stream))
            .with_state(tickets.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(socket, app).await;
        });
        Ok(Self {
            port,
            tickets,
            task,
        })
    }

    pub(crate) fn url(&self, store: Store, id: String) -> String {
        let token = Uuid::new_v4().to_string();
        let now = Instant::now();
        let mut tickets = self.tickets.lock().unwrap();
        tickets.retain(|_, ticket| now.duration_since(ticket.last) < LIFETIME);
        tickets.insert(
            token.clone(),
            Ticket {
                store,
                id,
                last: now,
            },
        );
        format!("http://127.0.0.1:{}/{token}", self.port)
    }

    fn range(value: &str, size: u64) -> Option<(u64, u64)> {
        let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
        let (start, end) = if start.is_empty() {
            (size.saturating_sub(end.parse().ok()?), size)
        } else {
            (
                start.parse().ok()?,
                if end.is_empty() {
                    size
                } else {
                    end.parse::<u64>().ok()?.saturating_add(1).min(size)
                },
            )
        };
        (start < end).then_some((start, end))
    }

    async fn stream(
        State(tickets): State<Tickets>,
        Path((ticket, mode)): Path<(String, String)>,
        headers: HeaderMap,
    ) -> std::result::Result<Response, StatusCode> {
        let (store, id) = {
            let mut grants = tickets.lock().unwrap();
            let grant = grants
                .get_mut(&ticket)
                .filter(|g| g.last.elapsed() < LIFETIME)
                .ok_or(StatusCode::NOT_FOUND)?;
            grant.last = Instant::now();
            (grant.store.clone(), grant.id.clone())
        };
        let (item, file) = tokio::task::spawn_blocking(move || store.open(&id))
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .map_err(|_| StatusCode::NOT_FOUND)?;
        let mut file = tokio::fs::File::from_std(file);
        let size = item.size;
        let mut response = Response::builder()
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CACHE_CONTROL, "private, no-store")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox",
            );
        if mode == "download" {
            let encoded: String = item.name.bytes().map(|b| format!("%{b:02X}")).collect();
            response = response
                .header(
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename*=UTF-8''{encoded}"),
                )
                .header(header::CONTENT_TYPE, "application/octet-stream");
        } else if mode == "preview" && Store::media_extension(&item.mime).is_some() {
            response = response.header(header::CONTENT_TYPE, item.mime);
        } else {
            return Err(StatusCode::NOT_FOUND);
        }
        let length = if let Some(value) = headers.get(header::RANGE) {
            let Some((start, end)) = value.to_str().ok().and_then(|s| Self::range(s, size)) else {
                return Ok((
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [(header::CONTENT_RANGE, format!("bytes */{size}"))],
                )
                    .into_response());
            };
            file.seek(std::io::SeekFrom::Start(start))
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            response = response.status(StatusCode::PARTIAL_CONTENT).header(
                header::CONTENT_RANGE,
                format!("bytes {start}-{}/{size}", end - 1),
            );
            end - start
        } else {
            size
        };
        response
            .header(header::CONTENT_LENGTH, length)
            .body(Body::from_stream(ReaderStream::with_capacity(
                file.take(length),
                64 * 1024,
            )))
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
    }
}
