use anyhow::{Context, Result};
use std::{
    io::{self, Cursor},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};
use tiny_http::{Header, Method, Request, Response, Server};

pub(super) struct MemoryMedia {
    url: String,
    stop: Arc<AtomicBool>,
}

impl MemoryMedia {
    pub(super) fn new(bytes: Vec<u8>) -> Result<Self> {
        let server = Server::http(("127.0.0.1", 0)).map_err(anyhow::Error::from_boxed)?;
        let address = server
            .server_addr()
            .to_ip()
            .context("Нет локального адреса декодера")?;
        let mut token = [0_u8; 32];
        openssl::rand::rand_bytes(&mut token)?;
        let mut route = String::from("/");
        for byte in token {
            use std::fmt::Write;
            write!(route, "{byte:02x}")?;
        }

        let url = format!("http://{address}{route}");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = stop.clone();
        thread::Builder::new()
            .name("corn-media".to_owned())
            .spawn(move || {
                while !stop_worker.load(Ordering::Relaxed) {
                    match server.recv_timeout(Duration::from_millis(100)) {
                        Ok(Some(request)) => {
                            let _ = respond(request, &route, &bytes);
                        }
                        Ok(None) => {}
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self { url, stop })
    }

    pub(super) fn url(&self) -> &str {
        &self.url
    }
}

impl Drop for MemoryMedia {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn byte_range(header: &str, len: usize) -> Option<(usize, usize)> {
    let (first, last) = header.strip_prefix("bytes=")?.split_once('-')?;
    if len == 0 {
        return None;
    }
    if first.is_empty() {
        let count: usize = last.parse().ok()?;
        return (count > 0).then_some((len.saturating_sub(count), len));
    }
    let first: usize = first.parse().ok()?;
    let end = if last.is_empty() {
        len
    } else {
        last.parse::<usize>().ok()?.saturating_add(1).min(len)
    };
    (first < end).then_some((first, end))
}

fn respond(request: Request, route: &str, bytes: &[u8]) -> io::Result<()> {
    if request.url() != route || !matches!(request.method(), Method::Get | Method::Head) {
        return request.respond(Response::empty(404));
    }
    let mut headers = vec![Header::from_bytes("Accept-Ranges", "bytes").unwrap()];
    let (start, end, status) = if let Some(range) =
        request.headers().iter().find(|h| h.field.equiv("Range"))
    {
        let Some((start, end)) = byte_range(range.value.as_str(), bytes.len()) else {
            let range = format!("bytes */{}", bytes.len());
            return request.respond(
                Response::empty(416)
                    .with_header(Header::from_bytes("Content-Range", range.as_bytes()).unwrap()),
            );
        };
        let range = format!("bytes {start}-{}/{}", end - 1, bytes.len());
        headers.push(Header::from_bytes("Content-Range", range.as_bytes()).unwrap());
        (start, end, 206)
    } else {
        (0, bytes.len(), 200)
    };
    request.respond(Response::new(
        status.into(),
        headers,
        Cursor::new(&bytes[start..end]),
        Some(end - start),
        None,
    ))
}
