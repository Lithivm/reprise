//! Incremental ISO-BMFF (MP4/fMP4) box parser and `.part` resume helper.
//!
//! Rust port of hiro/mp4stream.py (AGPL-3.0, reimplemented).
//!
//! [`StreamingMP4Parser`] is a pure, transport-agnostic state machine: feed it
//! arbitrary byte chunks and it reports each fully received top-level box.
//! [`next_box_offset`] always points at the first byte of the next not-yet-
//! complete box, which is the exact safe restart point for an HTTP `Range`
//! resume. Chunked feeding is equivalent to feeding the whole blob in one call.

use std::path::Path;

use crate::error::{Error, Result};

pub const BOX_HEADER_SIZE: usize = 8;
pub const LARGESIZE_HEADER_SIZE: usize = 16;
pub const UUID_USER_TYPE_SIZE: usize = 16;

/// A single fully received top-level ISO-BMFF box.
///
/// `payload` holds the bytes after the header when the parser retains payloads,
/// otherwise it is empty; `size` always includes the header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxEvent {
    pub kind: [u8; 4],
    pub offset: u64,
    pub size: u64,
    pub header_size: usize,
    pub usertype: Option<Vec<u8>>,
    pub payload: Vec<u8>,
}

impl BoxEvent {
    /// Absolute offset of the first payload byte (immediately after the header).
    pub fn payload_offset(&self) -> u64 {
        self.offset + self.header_size as u64
    }

    /// Absolute offset one past the last byte of this box.
    pub fn end_offset(&self) -> u64 {
        self.offset + self.size
    }

    /// Box type as a lossy string (hiro decodes latin-1).
    pub fn type_str(&self) -> String {
        String::from_utf8_lossy(&self.kind).into_owned()
    }
}

#[derive(Debug, Clone)]
struct PendingBox {
    kind: [u8; 4],
    size: Option<u64>,
    header_size: usize,
    usertype: Option<Vec<u8>>,
    start_abs: u64,
}

/// Decode a box header at `offset`; return None when more bytes are required.
fn read_box_header(
    buf: &[u8],
    offset: usize,
) -> Option<([u8; 4], Option<u64>, usize, Option<Vec<u8>>)> {
    let available = buf.len().saturating_sub(offset);
    if available < BOX_HEADER_SIZE {
        return None;
    }
    let size32 = u32::from_be_bytes(buf[offset..offset + 4].try_into().unwrap());
    let kind: [u8; 4] = buf[offset + 4..offset + 8].try_into().unwrap();
    let mut header_size = BOX_HEADER_SIZE;
    let size = if size32 == 1 {
        if available < LARGESIZE_HEADER_SIZE {
            return None;
        }
        header_size = LARGESIZE_HEADER_SIZE;
        Some(u64::from_be_bytes(
            buf[offset + 8..offset + 16].try_into().unwrap(),
        ))
    } else if size32 == 0 {
        None
    } else {
        Some(size32 as u64)
    };
    let mut usertype = None;
    if kind == *b"uuid" {
        let need = header_size + UUID_USER_TYPE_SIZE;
        if available < need {
            return None;
        }
        usertype = Some(buf[offset + header_size..offset + need].to_vec());
        header_size = need;
    }
    Some((kind, size, header_size, usertype))
}

/// Bounded incremental parser that emits each completed top-level box.
#[derive(Debug)]
pub struct StreamingMP4Parser {
    retain: bool,
    buf: Vec<u8>,
    abs: u64,
    cur: Option<PendingBox>,
    finished: bool,
    complete: bool,
}

impl StreamingMP4Parser {
    /// Create a parser; set `retain_payload` to false to emit metadata only.
    pub fn new(retain_payload: bool) -> Self {
        Self {
            retain: retain_payload,
            buf: Vec::new(),
            abs: 0,
            cur: None,
            finished: false,
            complete: false,
        }
    }

    /// Absolute offset of the next not-yet-complete box (a safe resume point).
    pub fn next_box_offset(&self) -> u64 {
        self.cur.as_ref().map(|cur| cur.start_abs).unwrap_or(self.abs)
    }

    /// True when the stream ended exactly on a box boundary with no leftovers.
    pub fn complete(&self) -> bool {
        self.complete
    }

    /// Feed more bytes and return the top-level boxes completed by this chunk.
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<BoxEvent>> {
        if self.finished {
            return Err(Error::new("feed() called after finish()"));
        }
        self.buf.extend_from_slice(chunk);
        self.process(false)
    }

    /// Signal end of stream, flush a size-to-EOF box, and return remaining events.
    pub fn finish(&mut self) -> Result<Vec<BoxEvent>> {
        if self.finished {
            return Ok(Vec::new());
        }
        self.finished = true;
        let events = self.process(true)?;
        self.complete = self.cur.is_none() && self.buf.is_empty();
        Ok(events)
    }

    fn process(&mut self, final_stream: bool) -> Result<Vec<BoxEvent>> {
        let mut events = Vec::new();
        loop {
            if self.cur.is_none() {
                let (kind, size, header_size, usertype) =
                    match read_box_header(&self.buf, 0) {
                        Some(parsed) => parsed,
                        None => break,
                    };
                if let Some(size) = size {
                    if size < header_size as u64 {
                        return Err(Error::new(format!(
                            "box {} size {} smaller than header {}",
                            String::from_utf8_lossy(&kind),
                            size,
                            header_size
                        )));
                    }
                }
                self.cur = Some(PendingBox {
                    kind,
                    size,
                    header_size,
                    usertype,
                    start_abs: self.abs,
                });
            }
            let cur = self.cur.as_ref().unwrap();
            let size = match cur.size {
                Some(size) => size,
                None => {
                    if !final_stream {
                        break;
                    }
                    self.buf.len() as u64
                }
            };
            if (self.buf.len() as u64) < size {
                break;
            }
            let payload = if self.retain {
                self.buf[cur.header_size..size as usize].to_vec()
            } else {
                Vec::new()
            };
            events.push(BoxEvent {
                kind: cur.kind,
                offset: cur.start_abs,
                size,
                header_size: cur.header_size,
                usertype: cur.usertype.clone(),
                payload,
            });
            self.buf.drain(..size as usize);
            self.abs += size;
            self.cur = None;
        }
        Ok(events)
    }
}

/// Parse a complete in-memory ISO-BMFF buffer into its top-level box events.
pub fn parse_boxes(data: &[u8], retain_payload: bool) -> Result<Vec<BoxEvent>> {
    let mut parser = StreamingMP4Parser::new(retain_payload);
    let mut events = parser.feed(data)?;
    events.extend(parser.finish()?);
    Ok(events)
}

/// Lazy iterator yielding top-level box events as byte chunks are fed.
pub struct BoxStream<'a> {
    parser: StreamingMP4Parser,
    chunks: std::vec::IntoIter<&'a [u8]>,
    pending: std::vec::IntoIter<BoxEvent>,
}

/// Yield top-level box events as byte chunks are fed, flushing at end of stream.
pub fn iter_boxes<'a, I>(chunks: I, retain_payload: bool) -> BoxStream<'a>
where
    I: IntoIterator<Item = &'a [u8]>,
{
    BoxStream {
        parser: StreamingMP4Parser::new(retain_payload),
        chunks: chunks.into_iter().collect::<Vec<_>>().into_iter(),
        pending: Vec::new().into_iter(),
    }
}

impl<'a> Iterator for BoxStream<'a> {
    type Item = Result<BoxEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(event) = self.pending.next() {
                return Some(Ok(event));
            }
            match self.chunks.next() {
                Some(chunk) => match self.parser.feed(chunk) {
                    Ok(events) => self.pending = events.into_iter(),
                    Err(error) => return Some(Err(error)),
                },
                None => match self.parser.finish() {
                    Ok(events) => {
                        if events.is_empty() {
                            return None;
                        }
                        self.pending = events.into_iter();
                    }
                    Err(error) => return Some(Err(error)),
                },
            }
        }
    }
}

/// Return the byte length of complete top-level boxes at the start of `part_path`.
///
/// A trailing partial box (including a truncated header) is discarded, so the
/// returned offset is a safe HTTP `Range` restart point that never lands in
/// the middle of a half-written box.
pub fn resume_offset(part_path: &Path) -> Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut handle = std::fs::File::open(part_path)
        .map_err(|e| Error::new(format!("open {}: {e}", part_path.display())))?;
    let file_size = handle
        .metadata()
        .map_err(|e| Error::new(format!("stat {}: {e}", part_path.display())))?
        .len();
    let mut pos = 0u64;
    let mut head = [0u8; BOX_HEADER_SIZE];
    while pos < file_size {
        let remaining = file_size - pos;
        if remaining < BOX_HEADER_SIZE as u64 {
            break;
        }
        handle
            .seek(SeekFrom::Start(pos))
            .map_err(|e| Error::new(format!("seek: {e}")))?;
        let mut read_total = 0usize;
        while read_total < BOX_HEADER_SIZE {
            match handle.read(&mut head[read_total..]) {
                Ok(0) | Err(_) => break,
                Ok(count) => read_total += count,
            }
        }
        if read_total < BOX_HEADER_SIZE {
            break;
        }
        let size32 = u32::from_be_bytes(head[0..4].try_into().unwrap());
        let kind: [u8; 4] = head[4..8].try_into().unwrap();
        let mut header_size = BOX_HEADER_SIZE;
        let size = if size32 == 1 {
            if remaining < LARGESIZE_HEADER_SIZE as u64 {
                break;
            }
            header_size = LARGESIZE_HEADER_SIZE;
            let mut ext = [0u8; 8];
            handle
                .seek(SeekFrom::Start(pos + 8))
                .map_err(|e| Error::new(format!("seek: {e}")))?;
            handle
                .read_exact(&mut ext)
                .map_err(|e| Error::new(format!("read: {e}")))?;
            u64::from_be_bytes(ext)
        } else if size32 == 0 {
            return Ok(file_size);
        } else {
            size32 as u64
        };
        if kind == *b"uuid" {
            header_size += UUID_USER_TYPE_SIZE;
            if remaining < header_size as u64 {
                break;
            }
        }
        if size < header_size as u64 {
            break;
        }
        if pos + size > file_size {
            break;
        }
        pos += size;
    }
    Ok(pos)
}