//! WebKitGTK's GStreamer backend does not accept zerus-file URLs. Reserve a
//! loopback port for media-src, listen on first use and serve only temporary
//! capabilities for already granted videos. No path or remote I/O over HTTP.
use super::{lock, media, SessionFiles};
use crate::composer::files::{range, Wanted, APP_ORIGIN, HEAD_BYTES};
use serde::{Deserialize, Serialize};
use socket2::{Domain, Socket, Type};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::utils::config::{Config, Csp};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch, Semaphore};
use tokio::time::{sleep_until, timeout, Instant};

const MIB: usize = 1024 * 1024;
const BLOCK: usize = 64 * 1024;
const TTL: Duration = Duration::from_secs(60);
const MAX_LEASES: usize = 4;
const MAX_CONNECTIONS: usize = 8;
const ORIGIN: &str = if tauri::is_dev() {
    "http://127.0.0.1:1420"
} else {
    APP_ORIGIN
};

pub struct Server(Option<Endpoint>);
struct Endpoint {
    port: u16,
    socket: Mutex<Option<Socket>>,
    leases: Leases,
}

type Leases = Arc<Mutex<HashMap<String, Lease>>>;
struct Lease {
    video: Arc<Video>,
    flow: watch::Sender<Flow>,
    touched: Instant,
    // Dropping the sender stops the writer, including a paused or blocked one.
    writer: Option<oneshot::Sender<()>>,
}

// A cached tile may outlive the path that was originally inspected.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Identity {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
}

impl From<&std::fs::Metadata> for Identity {
    fn from(file: &std::fs::Metadata) -> Self {
        Self {
            device: file.dev(),
            inode: file.ino(),
            size: file.len(),
            modified: (file.mtime(), file.mtime_nsec()),
        }
    }
}

struct Video {
    file: File,
    len: usize,
    mime: String,
}

impl Video {
    fn open(path: &Path, granted: Identity) -> Option<Self> {
        if media::kind(path.to_str()?) != media::Kind::Video {
            return None;
        }
        let mut file = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() == 0 || Identity::from(&meta) != granted {
            return None;
        }
        let len = usize::try_from(meta.len()).ok()?;
        let mut head = Vec::new();
        (&mut file)
            .take(HEAD_BYTES as u64)
            .read_to_end(&mut head)
            .ok()?;
        let mime = zerus_client_core::attachments::sniff(&head);
        mime.starts_with("video/")
            .then_some(Self { file, len, mime })
    }
}

#[derive(Serialize)]
pub struct Source {
    port: u16,
    id: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Control {
    Read,
    Play,
    Hold,
    Close,
}

#[derive(Clone, Copy)]
struct Flow {
    action: Control,
    position: f64,
    average: f64,
}

// WebKitGTK can report the entire duration in video.buffered after a seek.
// Instead account for bytes sent since this range started. Advance the window
// with actual playback, allowing bootstrap and decoder starvation to refill.
#[derive(Default)]
struct Window {
    anchor: Option<(usize, f64)>,
}

impl Window {
    fn speed(&mut self, offset: usize, flow: Flow) -> usize {
        match flow.action {
            Control::Hold | Control::Close => return 0,
            Control::Read => self.anchor = None,
            Control::Play => {
                let (base, start) = *self.anchor.get_or_insert((offset, flow.position));
                let played = ((flow.position - start).max(0.0) * flow.average) as usize;
                let ahead = ((5.0 * flow.average) as usize).clamp(MIB, 16 * MIB);
                if offset - base >= played.saturating_add(ahead) {
                    return 0;
                }
            }
        }
        ((flow.average * 3.0) as usize).clamp(6 * MIB, 64 * MIB)
    }
}

impl Server {
    pub fn configure(config: &mut Config) -> Self {
        let security = &mut config.app.security;
        let policy = if tauri::is_dev() {
            &mut security.dev_csp
        } else {
            &mut security.csp
        };
        let Some(Csp::DirectiveMap(map)) = policy else {
            return Self(None);
        };
        let Some(media) = map.get_mut("media-src") else {
            return Self(None);
        };
        let Ok(endpoint) = Endpoint::bind() else {
            return Self(None);
        };
        media.push(format!("http://127.0.0.1:{}/video/", endpoint.port));
        Self(Some(endpoint))
    }

    pub fn clear(&self) {
        if let Some(server) = &self.0 {
            lock(&server.leases).clear();
        }
    }
}

impl Endpoint {
    fn bind() -> io::Result<Self> {
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None)?;
        socket.bind(&SocketAddr::from((Ipv4Addr::LOCALHOST, 0)).into())?;
        socket.set_nonblocking(true)?;
        let port = socket.local_addr()?.as_socket_ipv4().unwrap().port();
        Ok(Self {
            port,
            socket: Mutex::new(Some(socket)),
            leases: Leases::default(),
        })
    }

    fn grant(&self, video: Video) -> Option<Source> {
        let mut leases = lock(&self.leases);
        if leases.len() >= MAX_LEASES {
            return None;
        }
        let mut socket = lock(&self.socket);
        if let Some(bound) = socket.as_ref() {
            bound.listen(MAX_CONNECTIONS as i32).ok()?;
            let listener = TcpListener::from_std(bound.try_clone().ok()?.into()).ok()?;
            tokio::spawn(accept(listener, self.leases.clone()));
            *socket = None;
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        leases.insert(
            id.clone(),
            Lease {
                video: Arc::new(video),
                flow: watch::channel(Flow {
                    action: Control::Read,
                    position: 0.0,
                    average: 0.0,
                })
                .0,
                touched: Instant::now(),
                writer: None,
            },
        );
        Some(Source {
            port: self.port,
            id,
        })
    }

    fn control(&self, id: &str, action: Control, duration: f64, position: f64) {
        let mut leases = lock(&self.leases);
        if matches!(action, Control::Close) {
            leases.remove(id);
        } else if let Some(lease) = leases.get_mut(id) {
            lease.touched = Instant::now();
            let average = if duration.is_finite() && duration > 0.0 {
                lease.video.len as f64 / duration
            } else {
                0.0
            };
            lease.flow.send_replace(Flow {
                action,
                position,
                average,
            });
        }
    }
}

#[tauri::command]
pub async fn session_video_open(
    files: tauri::State<'_, Arc<SessionFiles>>,
    server: tauri::State<'_, Server>,
    token: String,
) -> Result<Option<Source>, ()> {
    let Some(server) = &server.0 else {
        return Ok(None);
    };
    let (path, identity) = files.granted_video(&token).ok_or(())?;
    let video = tokio::task::spawn_blocking(move || Video::open(&path, identity))
        .await
        .map_err(|_| ())?
        .ok_or(())?;
    Ok(server.grant(video))
}

#[tauri::command]
pub fn session_video_control(
    server: tauri::State<'_, Server>,
    id: String,
    action: Control,
    duration: f64,
    position: f64,
) {
    if let Some(server) = &server.0 {
        server.control(&id, action, duration, position);
    }
}

async fn accept(listener: TcpListener, leases: Leases) {
    let limit = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut sweep = tokio::time::interval(Duration::from_secs(10));
    loop {
        tokio::select! {
            _ = sweep.tick() => lock(&leases).retain(|_, l| l.touched.elapsed() < TTL),
            accepted = listener.accept() => {
                let Ok((socket, peer)) = accepted else {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                if !peer.ip().is_loopback() { continue; }
                let Ok(permit) = limit.clone().try_acquire_owned() else { continue };
                let leases = leases.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = serve(socket, leases).await;
                });
            }
        }
    }
}

struct Request<'a> {
    id: &'a str,
    head: bool,
    range: Option<&'a str>,
}

fn parse<'a>(input: &'a [u8], host: &str) -> Option<Request<'a>> {
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut request = httparse::Request::new(&mut headers);
    if request.parse(input).ok()? != httparse::Status::Complete(input.len())
        || request.version != Some(1)
    {
        return None;
    }
    let head = match request.method? {
        "HEAD" => true,
        "GET" => false,
        _ => return None,
    };
    let id = request.path?.strip_prefix("/video/")?;
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut seen_host = false;
    let mut seen_origin = false;
    let mut range = None;
    for h in request.headers {
        match h.name.to_ascii_lowercase().as_str() {
            "host" if !seen_host && h.value == host.as_bytes() => seen_host = true,
            "origin" if !seen_origin && h.value == ORIGIN.as_bytes() => seen_origin = true,
            "range" if range.is_none() => range = Some(std::str::from_utf8(h.value).ok()?),
            "host" | "origin" | "range" | "transfer-encoding" | "content-length" | "if-range" => {
                return None
            }
            _ => {}
        }
    }
    (seen_host && seen_origin).then_some(Request { id, head, range })
}

async fn read_request(socket: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut buf = vec![0; 8192];
    let mut used = 0;
    while used < buf.len() {
        let n = socket.read(&mut buf[used..]).await?;
        if n == 0 {
            break;
        }
        used += n;
        if buf[..used].ends_with(b"\r\n\r\n") {
            break;
        }
    }
    buf.truncate(used);
    Ok(buf)
}

async fn serve(mut socket: TcpStream, leases: Leases) -> io::Result<()> {
    let host = socket.local_addr()?.to_string();
    let input = timeout(Duration::from_secs(3), read_request(&mut socket)).await??;
    let grant = parse(&input, &host).and_then(|req| {
        let mut leases = lock(&leases);
        let lease = leases.get_mut(req.id)?;
        if lease.touched.elapsed() >= TTL {
            return None;
        }
        let video = lease.video.clone();
        let wanted = req.range.map_or(Wanted::Whole, |r| range(r, video.len));
        let (cancel, stopped) = oneshot::channel();
        if !req.head && wanted != Wanted::Unsatisfiable {
            lease.writer = Some(cancel);
        }
        Some((req.head, wanted, video, lease.flow.subscribe(), stopped))
    });
    let Some((head, wanted, video, flow, stopped)) = grant else {
        return socket
            .write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
            .await;
    };
    let len = video.len;
    let (status, content_range, start, end) = match wanted {
        Wanted::Whole => ("200 OK", String::new(), 0, len),
        Wanted::Part(start, last) => (
            "206 Partial Content",
            format!("Content-Range: bytes {start}-{last}/{len}\r\n"),
            start,
            last + 1,
        ),
        Wanted::Unsatisfiable => (
            "416 Range Not Satisfiable",
            format!("Content-Range: bytes */{len}\r\n"),
            0,
            0,
        ),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nAccept-Ranges: bytes\r\n\
         Cache-Control: private, no-store\r\nX-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: default-src 'none'; sandbox\r\n\
         Access-Control-Allow-Origin: {ORIGIN}\r\n{content_range}\
         Content-Type: {}\r\nContent-Length: {}\r\n\r\n",
        video.mime,
        end - start
    );
    socket.write_all(response.as_bytes()).await?;
    if head || start == end {
        return Ok(());
    }
    tokio::select! {
        _ = stopped => Ok(()),
        result = stream(&mut socket, video, flow, start, end) => result,
    }
}

// The initial GET can ask for the entire file. Preserve its real length and
// apply backpressure between blocks, including for open-ended range seeks.
async fn stream(
    socket: &mut TcpStream,
    video: Arc<Video>,
    mut flow: watch::Receiver<Flow>,
    mut offset: usize,
    end: usize,
) -> io::Result<()> {
    let mut buffer = vec![0; BLOCK];
    let mut window = Window::default();
    while offset < end {
        let speed = window.speed(offset, *flow.borrow_and_update());
        if speed == 0 {
            if flow.changed().await.is_err() {
                break;
            }
            continue;
        }
        let started = Instant::now();
        let size = (end - offset).min(BLOCK);
        let source = video.clone();
        buffer = tokio::task::spawn_blocking(move || {
            source
                .file
                .read_exact_at(&mut buffer[..size], offset as u64)?;
            Ok::<_, io::Error>(buffer)
        })
        .await??;
        timeout(Duration::from_secs(10), socket.write_all(&buffer[..size])).await??;
        offset += size;
        if offset < end {
            sleep_until(started + Duration::from_secs_f64(size as f64 / speed as f64)).await;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
