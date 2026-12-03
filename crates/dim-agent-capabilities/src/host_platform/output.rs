//! Canonical command output rules shared by exec, the persistent shell and ShellInput:
//! one UTF-8 decoder, one sanitizer, one preview truncation and one pipe pump.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use dim_agent_runtime::AgentError;

use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

pub const OUTPUT_PREVIEW_MAX_LINES: usize = 2_000;
pub const OUTPUT_PREVIEW_MAX_BYTES: usize = 50 * 1024;
pub const PREVIEW_BUFFER_HEADROOM_BYTES: usize = OUTPUT_PREVIEW_MAX_BYTES * 2;
pub const OUTPUT_FILE_BYTE_LIMIT: u64 = 64 * 1024 * 1024;
pub const EXIT_STDIO_GRACE: Duration = Duration::from_millis(100);

/// Incremental canonical UTF-8 decoding of one stream (ADR 018): invalid and
/// truncated bytes become `<0xNN>`, never U+FFFD.
#[derive(Default)]
pub struct Decoder {
    pending: Vec<u8>,
}
impl Decoder {
    pub fn write(&mut self, chunk: &[u8]) -> String {
        let mut input = std::mem::take(&mut self.pending);
        input.extend_from_slice(chunk);
        self.decode(&input, false)
    }
    pub fn end(&mut self) -> String {
        let input = std::mem::take(&mut self.pending);
        self.decode(&input, true)
    }
    fn decode(&mut self, input: &[u8], last: bool) -> String {
        let mut output = String::new();
        let mut offset = 0;
        while offset < input.len() {
            let first = input[offset];
            if first <= 0x7f {
                output.push(first as char);
                offset += 1;
                continue;
            }
            let length = match first {
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf4 => 4,
                _ => 0,
            };
            if length == 0 {
                output.push_str(&escape_byte(first));
                offset += 1;
                continue;
            }
            if offset + length > input.len() {
                if !last {
                    self.pending = input[offset..].to_vec();
                    break;
                }
                output.push_str(&escape_byte(first));
                offset += 1;
                continue;
            }
            match std::str::from_utf8(&input[offset..offset + length]) {
                Ok(text) => {
                    output.push_str(text);
                    offset += length;
                }
                Err(_) => {
                    output.push_str(&escape_byte(first));
                    offset += 1;
                }
            }
        }
        output
    }
}

fn escape_byte(byte: u8) -> String {
    format!("<0x{byte:02X}>")
}

/// Removes control characters except `\t\n\r`, and U+FFF9–U+FFFB.
pub fn sanitize(text: &str) -> String {
    text.chars()
        .filter(|&ch| {
            !(matches!(ch, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}')
                || matches!(ch, '\u{7f}'..='\u{9f}' | '\u{fff9}'..='\u{fffb}'))
        })
        .collect()
}

/// The head of `text` within `max` UTF-8 bytes, on a character boundary.
pub(crate) fn head_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The tail of `text` within `max` UTF-8 bytes, on a character boundary.
pub fn tail_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

/// TS `truncatePreview`: the last 2000 lines within 50 KiB.
pub fn truncate_preview(text: &str) -> String {
    let sanitized = sanitize(text);
    if sanitized.is_empty() {
        return sanitized;
    }
    let lines: Vec<&str> = sanitized.split('\n').collect();
    let tail = &lines[lines.len().saturating_sub(OUTPUT_PREVIEW_MAX_LINES)..];
    let joined = tail.join("\n");
    if joined.len() <= OUTPUT_PREVIEW_MAX_BYTES {
        return joined;
    }
    if tail.len() == 1 || (tail.len() == 2 && tail[1].is_empty()) {
        let suffix = if tail.len() == 2 { "\n" } else { "" };
        return format!(
            "{}{suffix}",
            tail_bytes(tail[0], OUTPUT_PREVIEW_MAX_BYTES - suffix.len())
        );
    }
    let (mut low, mut high) = (0, tail.len() - 1);
    while low < high {
        let middle = (low + high) / 2;
        if tail[middle..].join("\n").len() <= OUTPUT_PREVIEW_MAX_BYTES {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    let joined = tail[low..].join("\n");
    tail_bytes(&joined, OUTPUT_PREVIEW_MAX_BYTES).to_owned()
}

/// exec's preview bounds — the sanitized tail within 2,000 lines and 50 KiB —
/// and whether they left anything out: bytes outside the captured `preview`
/// buffer, or a sanitized tail the rule cut.
pub fn bounded_preview(preview: &str, decoded: usize) -> (String, bool) {
    let text = truncate_preview(preview);
    let truncated = decoded > preview.len() || text.len() < sanitize(preview).len();
    (text, truncated)
}

/// Appends `text` to the bounded output tail that [`truncate_preview`] reads:
/// past twice the preview budget, only the last part from a line start stays.
pub fn capture_preview(preview: &mut String, text: &str) {
    preview.push_str(text);
    if preview.len() > PREVIEW_BUFFER_HEADROOM_BYTES {
        let keep = tail_bytes(preview, PREVIEW_BUFFER_HEADROOM_BYTES);
        let keep = keep
            .find('\n')
            .filter(|index| index + 1 < keep.len())
            .map_or(keep, |index| &keep[index + 1..]);
        *preview = keep.to_owned();
    }
}

/// Where [`pump`] delivers the decoded text of a pipe, in read order.
pub trait OutputSink: Send + Sync {
    fn push(&self, text: &str) -> impl Future<Output = ()> + Send;
}

/// Reads one pipe through its own [`Decoder`] until EOF, a read error, or
/// [`EXIT_STDIO_GRACE`] of reading after `stop` (the root exited) fires.
pub async fn pump(
    mut pipe: impl tokio::io::AsyncRead + Unpin,
    output: Arc<impl OutputSink>,
    stop: CancellationToken,
) {
    let mut decoder = Decoder::default();
    let mut buffer = vec![0; 16 * 1024];
    let mut drain_budget = EXIT_STDIO_GRACE;
    loop {
        let draining = stop.is_cancelled();
        let started = Instant::now();
        let read = if draining {
            if drain_budget.is_zero() {
                break;
            }
            match tokio::time::timeout(drain_budget, pipe.read(&mut buffer)).await {
                Ok(read) => read,
                Err(_) => break,
            }
        } else {
            tokio::select! {
                read = pipe.read(&mut buffer) => read,
                _ = stop.cancelled() => continue,
            }
        };
        match read {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let text = decoder.write(&buffer[..count]);
                if draining {
                    drain_budget = drain_budget.saturating_sub(started.elapsed());
                }
                output.push(&text).await;
            }
        }
    }
    output.push(&decoder.end()).await;
}

/// Why one paged read of a task's output answered nothing.
#[derive(Debug, Clone, thiserror::Error, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputPageError {
    /// Required task facts could not be read.
    #[error("{0}")]
    Read(#[serde(skip)] AgentError),
    /// No matching task on this branch.
    #[error("no such task is known on this branch")]
    Unknown,
    /// The registered output file is gone or unreadable: it was cleaned, or
    /// the task's Session was deleted.
    #[error("the task's output file is no longer available")]
    Unavailable,
    /// This instance was unloaded.
    #[error("BackgroundExec is closed")]
    Closed,
    /// The page budget was zero.
    #[error("limit must be at least 1")]
    InvalidLimit,
}

/// How far a page may exceed its budget to hold a whole character: a UTF-8
/// character is at most four bytes, so at most three lie past the limit.
pub(crate) const PAGE_CHAR_TRAILING_BYTES: usize = 3;

/// One page of a task's registered output file, as
/// `session.exec.output.page` answers it.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputPage {
    /// The page's text, sanitized like the tail preview.
    pub text: String,
    /// The file bytes this page consumed; a client's next cursor is always
    /// `cursor + bytes`. `text` can be shorter because sanitization drops
    /// control characters.
    pub bytes: u64,
    /// The total bytes in the source capture or file.
    pub total_bytes: u64,
    /// Present when the read found at least `limit` bytes, so the client may
    /// continue immediately; always `cursor + bytes`. Absent on a shorter or
    /// empty page, which does not mean the file ended: the client advances by
    /// `bytes` and asks again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<u64>,
    /// Whether the output file reached `OUTPUT_FILE_BYTE_LIMIT`.
    pub truncated: bool,
}

pub(crate) fn decode_page(
    buffer: &[u8],
    cursor: u64,
    limit: usize,
    truncated: bool,
) -> Result<OutputPage, OutputPageError> {
    // The file holds the pipe decoder's output, so its bytes are valid
    // UTF-8; every completed write ends on a character boundary, though a
    // reader can catch a write while it is in progress and see the file
    // end inside a character. The page ends at the last character
    // boundary at or before `limit`, so a character the limit splits is
    // served whole: at the start of the next page when the cut falls
    // after other characters, and whole in this page when the budget cuts
    // the very first character. A page therefore consumes at least one
    // character while the file holds one, and can carry up to `limit`
    // plus three bytes. Complete characters before a trailing partial one
    // are served normally; only a cursor opening inside a character, or a
    // file ending inside the first character at the cursor, leaves the
    // page with nothing whole to serve, and it stays empty for that call.
    let read = buffer.len();
    let budget = read.min(limit);
    let mut end = std::str::from_utf8(&buffer[..budget]).map_or_else(|e| e.valid_up_to(), str::len);
    if end == 0 && read > 0 {
        let whole = match buffer[0] {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 0,
        };
        // Only a character the read completed is served whole; one the
        // read cut short stays for the next call, which sees the write
        // finish.
        if whole <= read {
            end = whole;
        }
    }
    // The writer appends only valid UTF-8, and the loop above ends the slice on a boundary.
    let text =
        sanitize(std::str::from_utf8(&buffer[..end]).map_err(|_| OutputPageError::Unavailable)?);
    // A read that reached the page budget found at least `limit` bytes,
    // so `nextCursor` lets the client continue immediately; a shorter
    // read ended at the file's current length, which a running task may
    // extend later, so the client advances by `bytes` and asks again.
    // The read length decides it: the file's size races with the
    // appender. An empty page (caught up, ended, or a client cursor
    // inside a character) carries no `nextCursor`.
    let next_cursor = (read >= limit && end > 0).then_some(cursor + end as u64);
    Ok(OutputPage {
        text,
        bytes: end as u64,
        total_bytes: 0,
        next_cursor,
        truncated,
    })
}

/// The text a terminal shows for raw shell output: ANSI escapes removed and a
/// carriage return that overwrites its line resolved to its last segment.
pub fn regularize_output(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if next.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if next == '\x07' {
                            break;
                        }
                    }
                }
                Some('(' | ')' | '*' | '+' | '-' | '.' | '/') => {
                    chars.next();
                    chars.next();
                }
                _ => {}
            }
        } else if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
                out.push('\n');
            } else {
                let mut segment = String::new();
                while let Some(&next) = chars.peek() {
                    if next == '\n' {
                        break;
                    }
                    segment.push(next);
                    chars.next();
                }
                out.push_str(&segment);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(crate) async fn page_file(
    path: &std::path::Path,
    cursor: u64,
    limit: usize,
) -> Result<OutputPage, OutputPageError> {
    use std::io::SeekFrom;
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|_| OutputPageError::Unavailable)?;
    file.seek(SeekFrom::Start(cursor))
        .await
        .map_err(|_| OutputPageError::Unavailable)?;
    let mut buffer = vec![0u8; limit + PAGE_CHAR_TRAILING_BYTES];
    let mut read = 0;
    while read < buffer.len() {
        match file.read(&mut buffer[read..]).await {
            Ok(0) => break,
            Ok(bytes) => read += bytes,
            Err(_) => return Err(OutputPageError::Unavailable),
        }
    }
    let metadata = file.metadata().await.ok();
    let truncated = metadata
        .as_ref()
        .is_some_and(|m| m.len() >= OUTPUT_FILE_BYTE_LIMIT);
    let mut page = decode_page(&buffer[..read], cursor, limit, truncated)?;
    page.total_bytes = metadata.map(|m| m.len()).unwrap_or(0);
    Ok(page)
}
