//! LSP `Content-Length` stdio framing.
//!
//! Every JSON-RPC message travels as ASCII headers terminated by a blank
//! line, followed by exactly `Content-Length` body bytes. The length is a
//! byte count, not a character count: multi-byte UTF-8 payloads are the
//! common case, and reading by characters would corrupt the stream. Both
//! `\r\n\r\n` and `\n\n` header terminators are accepted on read; writes
//! always emit `\r\n\r\n` per the specification.

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::{LspError, LspResult};

/// Upper bound on one header block; a larger block means the peer is not
/// speaking LSP framing at all.
pub const MAX_HEADER_BYTES: usize = 8 * 1024;
/// Upper bound on one message body (16 MiB). Hover/completion results and
/// whole-file `didOpen` payloads stay far below this.
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|pos| pos + 4)
        .or_else(|| {
            buffer
                .windows(2)
                .position(|window| window == b"\n\n")
                .map(|pos| pos + 2)
        })
}

fn parse_content_length(header: &[u8]) -> LspResult<usize> {
    let text = std::str::from_utf8(header)
        .map_err(|e| LspError::protocol(format!("LSP header is not valid UTF-8: {e}")))?;
    for line in text.lines() {
        let mut parts = line.splitn(2, ':');
        let name = parts.next().unwrap_or("").trim();
        if name.eq_ignore_ascii_case("Content-Length") {
            let raw = parts
                .next()
                .ok_or_else(|| LspError::protocol("Content-Length header has no value"))?
                .trim();
            let len: usize = raw
                .parse()
                .map_err(|_| LspError::protocol(format!("invalid Content-Length: {raw}")))?;
            return Ok(len);
        }
    }
    Err(LspError::protocol(
        "LSP header block carries no Content-Length",
    ))
}

/// Read one framed message. `Ok(None)` means a clean EOF at a message
/// boundary (the language server exited); EOF mid-message is an error.
/// A body over [`MAX_BODY_BYTES`] is streamed to the sink and skipped:
/// one pathological response must not end the session when every
/// following frame is still well-formed.
pub async fn read_message<R>(reader: &mut R) -> LspResult<Option<Value>>
where
    R: AsyncRead + Unpin,
{
    loop {
        match read_one_frame(reader).await? {
            FrameOutcome::Message(value) => return Ok(Some(value)),
            FrameOutcome::Skipped => continue,
            FrameOutcome::End => return Ok(None),
        }
    }
}

enum FrameOutcome {
    Message(Value),
    Skipped,
    End,
}

async fn read_one_frame<R>(reader: &mut R) -> LspResult<FrameOutcome>
where
    R: AsyncRead + Unpin,
{
    let mut header: Vec<u8> = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        if find_header_end(&header).is_some() {
            break;
        }
        let read = reader
            .read(&mut byte)
            .await
            .map_err(|e| LspError::connection(format!("failed reading LSP header: {e}")))?;
        if read == 0 {
            if header.is_empty() {
                return Ok(FrameOutcome::End);
            }
            return Err(LspError::protocol(
                "LSP stream ended in the middle of a header block",
            ));
        }
        header.push(byte[0]);
        if header.len() > MAX_HEADER_BYTES {
            return Err(LspError::protocol(format!(
                "LSP header block exceeds {MAX_HEADER_BYTES} bytes"
            )));
        }
    }
    let header_end = find_header_end(&header).expect("header end checked above");
    let body_len = parse_content_length(&header[..header_end])?;
    // Bytes past the terminator already buffered are the first body bytes;
    // with byte-wise header reads there are normally none, but keep the
    // accounting exact regardless.
    let buffered = header.len() - header_end;
    if buffered > body_len {
        return Err(LspError::protocol(
            "LSP body bytes arrived before the header terminator",
        ));
    }
    if body_len > MAX_BODY_BYTES {
        tracing::warn!(
            body_len,
            limit = MAX_BODY_BYTES,
            "skipping oversized language-server message"
        );
        let mut remaining = body_len - buffered;
        let mut scratch = [0u8; 8192];
        while remaining > 0 {
            let step = remaining.min(scratch.len());
            reader.read_exact(&mut scratch[..step]).await.map_err(|e| {
                LspError::connection(format!("failed discarding oversized LSP body: {e}"))
            })?;
            remaining -= step;
        }
        return Ok(FrameOutcome::Skipped);
    }
    let mut body = header.split_off(header_end);
    body.resize(body_len, 0);
    reader
        .read_exact(&mut body[buffered..])
        .await
        .map_err(|e| LspError::connection(format!("failed reading LSP body: {e}")))?;
    let value: Value = serde_json::from_slice(&body)
        .map_err(|e| LspError::protocol(format!("LSP body is not valid JSON: {e}")))?;
    Ok(FrameOutcome::Message(value))
}

/// Write one framed message and flush.
pub async fn write_message<W>(writer: &mut W, value: &Value) -> LspResult<()>
where
    W: AsyncWrite + Unpin,
{
    let body = serde_json::to_vec(value)
        .map_err(|e| LspError::protocol(format!("failed to serialize LSP message: {e}")))?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    writer
        .write_all(header.as_bytes())
        .await
        .map_err(|e| LspError::connection(format!("failed writing LSP header: {e}")))?;
    writer
        .write_all(&body)
        .await
        .map_err(|e| LspError::connection(format!("failed writing LSP body: {e}")))?;
    writer
        .flush()
        .await
        .map_err(|e| LspError::connection(format!("failed flushing LSP stream: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{duplex, AsyncWriteExt};

    #[tokio::test]
    async fn roundtrip_preserves_multibyte_payload() {
        let (mut client, mut server) = duplex(4096);
        let message = json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "textDocument/hover",
            "params": {"textDocument": {"uri": "file:///tmp/café-😀.rs"}, "position": {"line": 0, "character": 3}}
        });
        let expected = message.clone();
        let writer = tokio::spawn(async move {
            write_message(&mut server, &message)
                .await
                .expect("write framed");
            server.flush().await.expect("flush");
            server
        });
        let read = read_message(&mut client).await.expect("read framed");
        assert_eq!(read, Some(expected));
        let _ = writer.await.expect("writer task");
    }

    #[tokio::test]
    async fn header_split_across_writes_and_lf_terminator() {
        let (mut client, mut peer) = duplex(4096);
        let body = br#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#;
        let mut wire = format!("Content-Length: {}\n\n", body.len()).into_bytes();
        wire.extend_from_slice(body);
        peer.write_all(&wire[..5]).await.expect("partial write");
        peer.write_all(&wire[5..]).await.expect("rest write");
        let read = read_message(&mut client).await.expect("read framed");
        assert_eq!(
            read,
            Some(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}))
        );
    }

    #[tokio::test]
    async fn clean_eof_at_boundary_is_none() {
        let (mut client, peer) = duplex(1024);
        drop(peer);
        let read = read_message(&mut client).await.expect("clean eof");
        assert_eq!(read, None);
    }

    #[tokio::test]
    async fn oversized_body_is_skipped_and_next_frame_survives() {
        let (mut client, mut peer) = duplex(8192);
        let writer = tokio::spawn(async move {
            let oversized = MAX_BODY_BYTES + 1;
            peer.write_all(format!("Content-Length: {oversized}\r\n\r\n").as_bytes())
                .await
                .expect("write oversized header");
            let filler = [b'x'; 8192];
            let mut sent = 0usize;
            while sent < oversized {
                let step = filler.len().min(oversized - sent);
                peer.write_all(&filler[..step]).await.expect("write filler");
                sent += step;
            }
            let body = br#"{"jsonrpc":"2.0","result":42}"#;
            peer.write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())
                .await
                .expect("write next header");
            peer.write_all(body).await.expect("write next body");
            peer
        });
        let value = read_message(&mut client)
            .await
            .expect("skip oversized then read")
            .expect("next frame present");
        assert_eq!(value["result"], serde_json::json!(42));
        let _ = writer.await.expect("writer task");
    }
}
