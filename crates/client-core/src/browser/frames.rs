//! The frames of native messaging: a length of 4 bytes in the byte order of the system
//! (little-endian on every supported system) and that many bytes of UTF-8 JSON. The link
//! between the host and the client uses the same frames.

use std::io::{self, Read, Write};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The largest message in either direction. Chrome takes at most 1 MB from a host; the
/// messages of a share are a few kilobytes.
pub const MAX_FRAME: usize = 1024 * 1024;

fn too_large(length: usize) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("a message of {length} bytes is larger than {MAX_FRAME} bytes"),
    )
}

fn length_of(header: [u8; 4]) -> io::Result<usize> {
    let length = u32::from_le_bytes(header) as usize;
    if length > MAX_FRAME {
        return Err(too_large(length));
    }
    Ok(length)
}

fn header_of(bytes: &[u8]) -> io::Result<[u8; 4]> {
    if bytes.len() > MAX_FRAME {
        return Err(too_large(bytes.len()));
    }
    Ok(u32::try_from(bytes.len())
        .map_err(|_| too_large(bytes.len()))?
        .to_le_bytes())
}

/// Reads one frame. `None` when the stream ends before a frame starts.
pub fn read_frame(reader: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0; 4];
    let mut read = 0;
    while read < header.len() {
        match reader.read(&mut header[read..]) {
            Ok(0) if read == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => read += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let mut body = vec![0; length_of(header)?];
    reader.read_exact(&mut body)?;
    Ok(Some(body))
}

pub fn write_frame(writer: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    writer.write_all(&header_of(bytes)?)?;
    writer.write_all(bytes)?;
    writer.flush()
}

/// Reads one frame from an asynchronous stream. `None` when the stream ends before a frame
/// starts.
pub async fn read_frame_async(
    reader: &mut (impl AsyncRead + Unpin),
) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0; 4];
    match reader.read_exact(&mut header[..1]).await {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    reader.read_exact(&mut header[1..]).await?;
    let mut body = vec![0; length_of(header)?];
    reader.read_exact(&mut body).await?;
    Ok(Some(body))
}

pub async fn write_frame_async(
    writer: &mut (impl AsyncWrite + Unpin),
    bytes: &[u8],
) -> io::Result<()> {
    writer.write_all(&header_of(bytes)?).await?;
    writer.write_all(bytes).await?;
    writer.flush().await
}

/// Reads one message of JSON in a frame. `None` when the stream ends before a frame starts.
pub async fn read_message_async<T: serde::de::DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
) -> io::Result<Option<T>> {
    match read_frame_async(reader).await? {
        Some(frame) => serde_json::from_slice(&frame)
            .map(Some)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        None => Ok(None),
    }
}

/// Writes one message of JSON in a frame.
pub async fn write_message_async<T: serde::Serialize>(
    writer: &mut (impl AsyncWrite + Unpin),
    message: &T,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(message)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    write_frame_async(writer, &bytes).await
}
