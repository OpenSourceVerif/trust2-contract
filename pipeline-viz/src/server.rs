//! Local-only HTTP/1.1 visualization server implemented in pure Rust over `std::net::TcpListener`.

use crate::{model::CompileTarget, presets::discover_presets, runner::PipelineRunner};
use anyhow::{Context, Result};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Component, Path, PathBuf},
    sync::Arc,
    thread,
};

/// Starts the local visualization HTTP server on `127.0.0.1:<port>`.
pub fn serve(runner: Arc<PipelineRunner>, web_dist: PathBuf, port: u16) -> Result<()> {
    let addr = ("127.0.0.1", port);
    let listener =
        TcpListener::bind(addr).with_context(|| format!("failed to bind 127.0.0.1:{port}"))?;
    eprintln!("trust2-contract pipeline explorer listening on http://127.0.0.1:{port}");

    for incoming in listener.incoming() {
        let Ok(stream) = incoming else {
            continue;
        };
        let runner = Arc::clone(&runner);
        let web_dist = web_dist.clone();
        thread::spawn(move || {
            let _ = handle_connection(stream, &runner, &web_dist, port);
        });
    }
    Ok(())
}

fn handle_connection(
    mut stream: TcpStream,
    runner: &PipelineRunner,
    web_dist: &Path,
    port: u16,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(std::time::Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut req_line = String::new();
    if read_header_line(&mut reader, &mut req_line)? == 0 {
        return Ok(());
    }
    let mut parts = req_line.split_whitespace();
    let (Some(method), Some(raw_target)) = (parts.next(), parts.next()) else {
        return write_response(
            &mut stream,
            400,
            "text/plain; charset=utf-8",
            b"Bad Request",
        );
    };
    let path = raw_target.split('?').next().unwrap_or("/");

    let mut content_length: usize = 0;
    let mut host_ok = false;
    let mut origin_ok = true;
    let mut json_body = false;
    let mut header_bytes = req_line.len();
    let allowed_hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];

    loop {
        let mut header_line = String::new();
        header_bytes += read_header_line(&mut reader, &mut header_line)?;
        if header_bytes > 32 * 1024 {
            return write_response(&mut stream, 413, "text/plain", b"Headers too large");
        }
        if header_line.is_empty() || header_line == "\r\n" || header_line == "\n" {
            break;
        }
        if let Some((name, val)) = header_line.split_once(':') {
            let val = val.trim();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = val.parse::<usize>().unwrap_or(0);
            } else if name.eq_ignore_ascii_case("host") {
                host_ok = allowed_hosts.iter().any(|h| h == val);
            } else if name.eq_ignore_ascii_case("origin") {
                origin_ok = allowed_hosts.iter().any(|h| val == format!("http://{h}"));
            } else if name.eq_ignore_ascii_case("content-type") {
                json_body = val
                    .split(';')
                    .next()
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"));
            }
        }
    }

    if method == "POST" && path == "/api/compile" && !json_body {
        return write_response(&mut stream, 415, "text/plain", b"Expected application/json");
    }

    if !host_ok || !origin_ok {
        return write_response(
            &mut stream,
            403,
            "text/plain; charset=utf-8",
            b"Local requests only",
        );
    }

    const MAX_BODY: usize = 2 * 1024 * 1024;
    if content_length > MAX_BODY {
        return write_response(
            &mut stream,
            413,
            "text/plain; charset=utf-8",
            b"Payload Too Large",
        );
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body)?;
    }

    match (method, path) {
        ("GET", "/api/health") => {
            let payload = serde_json::json!({
                "status": "ok",
                "service": "trust2-contract-pipeline-viz"
            });
            write_json(&mut stream, 200, &payload)
        }
        ("GET", "/api/presets") => {
            let presets = discover_presets(runner.repo_root());
            write_json(&mut stream, 200, &presets)
        }
        ("POST", "/api/compile") => {
            let target: CompileTarget = match serde_json::from_slice(&body) {
                Ok(t) => t,
                Err(err) => {
                    let msg =
                        serde_json::json!({ "error": format!("invalid request JSON: {err}") });
                    return write_json(&mut stream, 400, &msg);
                }
            };
            match runner.execute(&target) {
                Ok(run) => write_json(&mut stream, 200, &run),
                Err(err) => {
                    let msg = serde_json::json!({ "error": format!("{err:#}") });
                    write_json(&mut stream, 500, &msg)
                }
            }
        }
        ("GET", _) => serve_static(&mut stream, web_dist, path),
        _ => write_response(
            &mut stream,
            405,
            "text/plain; charset=utf-8",
            b"Method Not Allowed",
        ),
    }
}

/// Read a bounded HTTP header line without allocating for an unbounded peer input.
fn read_header_line(reader: &mut impl BufRead, line: &mut String) -> std::io::Result<usize> {
    let count = reader.take(8193).read_line(line)?;
    if count > 8192 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "HTTP header line too long",
        ));
    }
    Ok(count)
}

fn serve_static(stream: &mut TcpStream, web_dist: &Path, req_path: &str) -> std::io::Result<()> {
    let rel = req_path.trim_start_matches('/');
    let rel_path = if rel.is_empty() {
        Path::new("index.html")
    } else {
        Path::new(rel)
    };
    if rel_path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return write_response(stream, 404, "text/plain; charset=utf-8", b"Not Found");
    }
    let candidate = web_dist.join(rel_path);
    let target = if candidate.is_file() {
        candidate
    } else {
        web_dist.join("index.html")
    };
    let Ok(bytes) = fs::read(&target) else {
        return write_response(
            stream,
            404,
            "text/plain; charset=utf-8",
            b"Frontend assets not built yet. Run `pnpm --dir pipeline-viz/web run build`.",
        );
    };
    let mime = match target.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") | Some("map") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    };
    write_response(stream, 200, mime, &bytes)
}

fn write_json<T: serde::Serialize + ?Sized>(
    stream: &mut TcpStream,
    status: u16,
    value: &T,
) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    write_response(stream, status, "application/json; charset=utf-8", &bytes)
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        _ => "Internal Server Error",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}
