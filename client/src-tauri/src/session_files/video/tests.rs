use super::*;
use std::io::Write;
use tokio::io::{AsyncBufReadExt, BufReader};

const MP4: &[u8] = b"\0\0\0\x20ftypisom\0\0\x02\0isomiso2avc1mp41";

fn file() -> tempfile::NamedTempFile {
    let mut file = tempfile::Builder::new().suffix(".mp4").tempfile().unwrap();
    file.write_all(MP4).unwrap();
    file
}

fn open(path: &Path) -> Option<Video> {
    Video::open(path, Identity::from(&path.metadata().unwrap()))
}

fn request(source: &Source, method: &str, headers: &str) -> String {
    format!(
        "{method} /video/{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {ORIGIN}\r\n{headers}\r\n",
        source.id, source.port
    )
}

async fn get(source: &Source, method: &str, headers: &str) -> (String, BufReader<TcpStream>) {
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, source.port))
        .await
        .unwrap();
    socket
        .write_all(request(source, method, headers).as_bytes())
        .await
        .unwrap();
    let mut reader = BufReader::new(socket);
    let mut response = String::new();
    while !response.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut response).await.unwrap(), 0);
    }
    (response, reader)
}

async fn body(mut reader: BufReader<TcpStream>) -> Vec<u8> {
    let mut bytes = vec![];
    timeout(Duration::from_secs(2), reader.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    bytes
}

#[test]
fn http_accepts_only_an_exact_host_origin_and_lease() {
    let source = Source {
        id: "a".repeat(32),
        port: 43210,
    };
    let host = "127.0.0.1:43210";
    let good = request(&source, "GET", "");
    assert!(parse(good.as_bytes(), host).is_some());
    for bad in [
        good.replace(host, "localhost:43210"),
        good.replace(ORIGIN, "null"),
        good.replace(&format!("Origin: {ORIGIN}\r\n"), ""),
        good.replace(&source.id, "../clip.mp4"),
        good.replace(&source.id, &format!("{}?more", source.id)),
        request(&source, "POST", ""),
        request(&source, "GET", &format!("Origin: {ORIGIN}\r\n")),
        request(&source, "GET", &format!("Host: {host}\r\n")),
        request(&source, "GET", "Range: bytes=0-5\r\nRange: bytes=10-\r\n"),
        request(&source, "GET", "Transfer-Encoding: chunked\r\n"),
        format!("{good}{good}"),
    ] {
        assert!(parse(bad.as_bytes(), host).is_none());
    }
}

#[tokio::test]
async fn serve_the_opened_video_only_and_revoke_the_temporary_url() {
    let server = Endpoint::bind().unwrap();
    let clip = file();
    let source = server.grant(open(clip.path()).unwrap()).unwrap();
    let path = clip.path().to_owned();
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("fake.mp4");
    std::fs::write(&fake, b"not video").unwrap();
    assert!(open(&fake).is_none());
    let granted = Identity::from(&path.metadata().unwrap());
    std::fs::write(&fake, MP4).unwrap();
    std::fs::rename(fake, &path).unwrap();
    assert!(Video::open(&path, granted).is_none());
    std::fs::write(path, b"replaced").unwrap();
    let (headers, reader) = get(&source, "GET", "").await;
    assert!(headers.starts_with("HTTP/1.1 200"));
    assert!(headers.contains("Content-Type: video/mp4"));
    assert!(headers.contains("no-store"));
    assert!(headers.contains(&format!("Access-Control-Allow-Origin: {ORIGIN}\r\n")));
    assert_eq!(body(reader).await, MP4);
    let (headers, reader) = get(&source, "HEAD", "").await;
    assert!(headers.contains(&format!("Content-Length: {}\r\n", MP4.len())));
    assert!(body(reader).await.is_empty());
    let (headers, reader) = get(&source, "GET", "Range: bytes=4-7\r\n").await;
    assert!(headers.starts_with("HTTP/1.1 206"));
    assert_eq!(body(reader).await, b"ftyp");
    let (headers, _) = get(&source, "GET", "Range: bytes=999-\r\n").await;
    assert!(headers.starts_with("HTTP/1.1 416"));
    assert!(headers.contains(&format!("Content-Range: bytes */{}\r\n", MP4.len())));
    server.control(&source.id, Control::Close, 0.0, 0.0);
    assert!(get(&source, "GET", "").await.0.starts_with("HTTP/1.1 404"));
}

#[tokio::test]
async fn a_large_paused_get_is_cancelled_by_seek_or_close_without_sending_the_body() {
    let server = Endpoint::bind().unwrap();
    let clip = file();
    let len = 5 * 1024 * 1024 * 1024_u64;
    clip.as_file().set_len(len).unwrap();
    clip.as_file().write_all_at(b"tail", len - 4).unwrap();
    let source = server.grant(open(clip.path()).unwrap()).unwrap();
    server.control(&source.id, Control::Hold, 0.0, 0.0);
    let (headers, initial) = get(&source, "GET", "").await;
    assert!(headers.contains(&format!("Content-Length: {len}\r\n")));
    let (headers, tail) = get(&source, "GET", &format!("Range: bytes={}-\r\n", len - 4)).await;
    assert!(headers.contains(&format!(
        "Content-Range: bytes {}-{}/{len}",
        len - 4,
        len - 1
    )));
    assert!(body(initial).await.is_empty());
    server.control(&source.id, Control::Read, 0.0, 0.0);
    assert_eq!(body(tail).await, b"tail");
    server.control(&source.id, Control::Hold, 0.0, 0.0);
    let (headers, paused) = get(&source, "GET", "Range: bytes=12-\r\n").await;
    assert!(headers.contains(&format!("Content-Length: {}\r\n", len - 12)));
    server.control(&source.id, Control::Close, 0.0, 0.0);
    assert!(body(paused).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn abandoned_leases_expire_and_the_number_of_open_files_is_bounded() {
    let server = Endpoint::bind().unwrap();
    let clip = file();
    for _ in 0..MAX_LEASES {
        assert!(server.grant(open(clip.path()).unwrap()).is_some());
    }
    assert!(server.grant(open(clip.path()).unwrap()).is_none());
    tokio::task::yield_now().await;
    tokio::time::advance(TTL + Duration::from_secs(11)).await;
    tokio::task::yield_now().await;
    assert!(lock(&server.leases).is_empty());
}

#[test]
fn read_ahead_tracks_playback_and_can_refill_when_the_decoder_runs_out() {
    let mut window = Window::default();
    let mut flow = Flow {
        action: Control::Play,
        position: 72.0,
        average: MIB as f64,
    };
    assert!(window.speed(72 * MIB, flow) > 0);
    assert_eq!(window.speed(77 * MIB, flow), 0);
    flow.position += 1.0;
    assert!(window.speed(77 * MIB, flow) > 0);
    assert_eq!(window.speed(78 * MIB, flow), 0);
    flow.action = Control::Read;
    assert!(window.speed(78 * MIB, flow) > 0);
    flow.action = Control::Play;
    assert!(window.speed(79 * MIB, flow) > 0);
}
