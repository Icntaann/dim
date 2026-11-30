//! Commits a streaming answer one Markdown block at a time (port of the
//! `createStreamingCommitPlanner` contract).
//!
//! The planner remembers, per stream, how much of the text already went into
//! scrollback (`committed_len`). Each frame it reports the newly closed
//! batches of live streams, and for streams that finished (their settled twin
//! arrived) only the remainder — never the part already written.
//!
//! A code fence still open at the end of the text commits its finished lines
//! as they arrive. Those rows come from a [`FenceMachine`] fed each line
//! once, not from re-rendering the fence's whole source every frame: the
//! machine's rows are byte-identical to the batch render of the closed fence
//! (the tests in `render/markdown.rs` pin that contract), and the planner
//! keeps no copy of the source it already consumed.

/// Lays out one batch of Markdown source at a width.
pub type RenderFn<'a> = dyn Fn(&str, usize) -> Vec<String> + 'a;
use super::split::{closes_fence, is_diagram, split_streaming_markdown};
use crate::ui::render::markdown::{FenceFactory, FenceMachine};
use std::collections::HashMap;

/// An assistant text block as the projection sees it.
#[derive(Debug, Clone)]
pub struct TextBlock<'a> {
    pub id: &'a str,
    pub text: &'a str,
}

/// What a committed batch was rendered from, kept so it can be laid out again
/// at another width (resize, 2.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchSource {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Batch {
    pub lines: Vec<String>,
    pub source: Option<BatchSource>,
    /// The rows extend the block the previous batch began (an open code
    /// fence commits line by line): no blank row before them, and `source`
    /// is the whole block so far, replacing the earlier one.
    pub continues: bool,
}

#[derive(Debug, Default)]
pub struct Plan {
    /// Settled block id -> the remainder to write for it.
    pub finalized: HashMap<String, Batch>,
    /// Batches of live streams that closed this frame, in stream order.
    pub active: Vec<Batch>,
}

/// FNV-1a: the consumed prefix is compared by hash instead of byte by byte
/// on every frame, so the planner never keeps the source it already consumed
/// just to detect a rewrite.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Hash(u64);

#[cfg(test)]
thread_local! {
    /// Bytes passed to `Hash::of` in the current thread: the measure the
    /// per-frame work tests count. Incremental extension hashing (`advance`,
    /// `commit_to`) never re-reads the prefix, so it does not count here.
    static HASH_INPUT_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn take_hashed_bytes() -> usize {
    HASH_INPUT_BYTES.with(|cell| cell.replace(0))
}

impl Default for Hash {
    fn default() -> Self {
        Self::new()
    }
}

impl Hash {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn bytes(mut self, bytes: &[u8]) -> Self {
        // Byte at a time: only this order composes across the extension
        // boundaries consumption advances at.
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self
    }

    fn of(bytes: &[u8]) -> Self {
        #[cfg(test)]
        HASH_INPUT_BYTES.with(|cell| cell.set(cell.get() + bytes.len()));
        Self::new().bytes(bytes)
    }
}

#[derive(Default)]
struct ActiveStream {
    id: String,
    /// Byte length of the text already consumed: committed blocks plus the
    /// finished fence lines fed to the machine.
    consumed: usize,
    /// Hash of the consumed prefix when it was consumed, extended as
    /// consumption advances. Compared against the live text each frame, so
    /// a stream whose committed rows came from other text starts over
    /// instead of building on them.
    consumed_hash: Hash,
    /// Byte length of the text committed into scrollback as whole blocks,
    /// and the hash of that prefix.
    committed_len: usize,
    committed_hash: Hash,
    /// Rows of the block at `committed_len` already written (an open fence's
    /// finished lines).
    open_rows: usize,
    /// The machine of the fence open at the end of the text, and the width
    /// it was built for.
    fence: Option<Box<dyn FenceMachine>>,
    fence_width: usize,
    /// Offset where the fence window (its opener line) starts in the full
    /// text: batch sources of fence commits span the whole window.
    window_start: usize,
    /// The machine fence's marker run. `open_fence` reports a fence still
    /// open at the end of the text, so it cannot serve here: the machine
    /// must recognize its closing line in the frame it arrives, when the
    /// split no longer reports an open fence.
    marker: String,
    /// End offset of every fed fence line whose rows have not committed yet,
    /// in order; `committed_len` is the end of the last released one.
    line_ends: std::collections::VecDeque<usize>,
    /// End offset of the last line fed to the machine, committed or not:
    /// released lines drop out of `line_ends`, so the watermark alone cannot
    /// say how much of the window the machine already holds.
    fed_through: usize,
    /// The marker run of the fence open at the end of the text.
    open_fence: Option<String>,
    /// The fence open at the end of the text is a diagram (mermaid).
    open_diagram: bool,
    /// The source whose rows the live region shows: everything after the
    /// committed watermark for the legacy path, the unfinished trailing
    /// line for a machine-served fence. Never a copy of what scrollback
    /// already has rows for.
    window: String,
    /// Rows of the live region laid out once per change, keyed by
    /// (width, committed watermark, text length, hash of the window): an
    /// unchanged frame at the same width does not lay out again.
    tail_cache: Option<(usize, usize, usize, Hash, Vec<String>)>,
    /// Byte length of the text scrollback covers: the committed blocks, and
    /// for a fence still open at the end also its finished lines, since
    /// their rows are already written. The history entry of a resize carries
    /// exactly this prefix.
    stable_len: usize,
}

impl ActiveStream {
    /// Some of the stream is in scrollback: whole blocks, or the finished
    /// lines of an open fence.
    fn wrote(&self) -> bool {
        self.committed_len > 0 || self.open_rows > 0
    }

    /// Extends the consumed watermark over `text[..end]`, which must extend
    /// the prefix already consumed.
    fn advance(&mut self, text: &str, end: usize) {
        if end <= self.consumed {
            return;
        }
        self.consumed_hash = self
            .consumed_hash
            .bytes(&text.as_bytes()[self.consumed..end]);
        self.consumed = end;
    }

    /// Marks the blocks up to `end` committed into scrollback; `end` must
    /// have been consumed.
    fn commit_to(&mut self, text: &str, end: usize) {
        // Commits only ever move forward over the same text, so the prefix
        // hash extends instead of re-hashing the document.
        self.committed_hash = self
            .committed_hash
            .bytes(&text.as_bytes()[self.committed_len..end]);
        self.committed_len = end;
    }

    /// The live text still matches everything already consumed.
    fn consistent_with(&self, text: &str) -> bool {
        text.len() >= self.consumed
            && Hash::of(&text.as_bytes()[..self.consumed]) == self.consumed_hash
    }

    /// The live text's committed prefix matches what was committed.
    fn shares_committed_prefix(&self, text: &str) -> bool {
        text.len() >= self.committed_len
            && Hash::of(&text.as_bytes()[..self.committed_len]) == self.committed_hash
    }
}

/// The live part of a stream (see [`StreamPlanner::pending`]).
pub struct Pending<'a> {
    /// The uncommitted source: the unfinished block, or only the fence's
    /// unfinished trailing line when a machine serves the fence (`tail_rows`
    /// carries its rows then).
    pub text: &'a str,
    /// Rendered rows of the open block already committed: the live region
    /// skips them in a whole-window render. Zero for a machine-served fence,
    /// whose `tail_rows` are already the remainder.
    pub written: usize,
    /// The marker run of a fence still open at the end of the text.
    pub open_fence: Option<&'a str>,
    /// The tail is an open diagram fence: it is drawn only once it closes.
    pub diagram: bool,
    /// The live rows of a machine-served fence, already laid out at the
    /// current width. `None` otherwise: the caller renders `text` through
    /// [`render_open`].
    pub tail_rows: Option<&'a [String]>,
    /// How much of the stream's text the rows in scrollback cover.
    pub stable_len: usize,
}

/// Lays out `text` whose last fence is still open as the code block it will
/// be: the fence is closed for the renderer (an unclosed fence would read as
/// plain text) and the closing row dropped again.
pub fn render_open(
    text: &str,
    open_fence: Option<&str>,
    render: &dyn Fn(&str) -> Vec<String>,
) -> Vec<String> {
    let Some(run) = open_fence else {
        return render(text);
    };
    let newline = if text.ends_with('\n') { "" } else { "\n" };
    let mut rows = render(&format!("{text}{newline}{run}"));
    rows.pop();
    rows
}

pub struct StreamPlanner {
    active: Vec<ActiveStream>,
    /// Streams whose live row is gone but whose settled twin has not arrived:
    /// forgetting them would commit the settled block whole on top of the rows
    /// already streamed.
    parked: Vec<ActiveStream>,
    revision: u64,
    started: bool,
    fence: Option<Box<FenceFactory>>,
}

impl Default for StreamPlanner {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamPlanner {
    /// A planner without a fence renderer: open fences commit through
    /// [`render_open`], re-rendering their window. Production wiring uses
    /// [`with_fence_factory`](Self::with_fence_factory).
    pub fn new() -> Self {
        Self {
            active: Vec::new(),
            parked: Vec::new(),
            revision: 0,
            started: false,
            fence: None,
        }
    }

    /// A planner whose open fences stream through machines built by
    /// `factory`, one machine per fence window.
    pub fn with_fence_factory(factory: Box<FenceFactory>) -> Self {
        Self {
            fence: Some(factory),
            ..Self::new()
        }
    }

    pub fn reset(&mut self) {
        self.active.clear();
        self.parked.clear();
    }

    /// `settled` holds the settled assistant blocks that have not been
    /// written to scrollback yet; a parked stream pairs only with one of them.
    ///
    /// The text of a live block must only ever grow by appending: bytes the
    /// planner already consumed are not re-read, so a rewrite in place would
    /// go unnoticed. When the source rewrote rows already shown — a history
    /// page prepending older text, a new projection — the caller passes a new
    /// `revision` instead, which starts every stream over and re-validates.
    /// Re-identified rows, unparked streams and settled twins still validate
    /// their consumed prefix themselves.
    pub fn plan(
        &mut self,
        revision: u64,
        live: &[TextBlock],
        settled: &[TextBlock],
        width: usize,
        render: &RenderFn<'_>,
    ) -> Plan {
        if !self.started || self.revision != revision {
            self.started = true;
            self.revision = revision;
            self.reset();
        }
        self.transfer_reidentified(live);

        let live_ids: Vec<&str> = live.iter().map(|b| b.id).collect();
        let (still, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.active)
            .into_iter()
            .partition(|s| live_ids.contains(&s.id.as_str()));
        self.active = still;
        for stream in gone {
            if stream.wrote() {
                self.parked.push(stream);
            }
        }

        let mut plan = Plan::default();
        let mut used_settled: Vec<&str> = Vec::new();
        for mut stream in std::mem::take(&mut self.parked) {
            // The row keeps its id when it settles; a prefix match is only for
            // a stream that was re-identified, and an earlier answer with the
            // same text must never be taken for the twin.
            let unused = |b: &&TextBlock| !used_settled.contains(&b.id);
            let twin = settled
                .iter()
                .filter(unused)
                .find(|b| b.id == stream.id && stream.consistent_with(b.text))
                .or_else(|| {
                    settled
                        .iter()
                        .filter(unused)
                        .find(|b| stream.consistent_with(b.text))
                });
            match twin {
                None => self.parked.push(stream),
                Some(block) => {
                    used_settled.push(block.id);
                    let batch = plan_blocks(
                        &mut stream,
                        block.text,
                        width,
                        true,
                        render,
                        self.fence.as_deref(),
                    );
                    plan.finalized.insert(block.id.to_owned(), batch);
                }
            }
        }

        for block in live {
            let existing = self.take_active(block.id);
            let mut stream = match existing {
                // A stream still active under its own id is the caller's
                // append-only stream: only a shrink of the input below what
                // was already consumed can break it. Re-validating the whole
                // consumed prefix here cost O(input) per frame — O(input²)
                // over a stream — while the projection the planner serves
                // only ever extends a live row's text; a rewrite of already
                // consumed rows comes with a revision bump instead (the
                // contract on `plan`). Streams that were parked or arrive
                // under a new id still validate their prefix byte by byte.
                Some(stream) if block.text.len() >= stream.consumed => stream,
                other => {
                    drop(other);
                    let unparked = self.unpark(block);
                    match unparked {
                        Some(stream) => stream,
                        None => {
                            self.parked.clear();
                            ActiveStream {
                                id: block.id.to_owned(),
                                ..ActiveStream::default()
                            }
                        }
                    }
                }
            };
            let batch = plan_blocks(
                &mut stream,
                block.text,
                width,
                false,
                render,
                self.fence.as_deref(),
            );
            if !batch.lines.is_empty() {
                plan.active.push(batch);
            }
            self.active.push(stream);
        }
        plan
    }

    /// The live part of a stream: its uncommitted source, whether its tail
    /// is an open fence or diagram, and for a machine-served fence its rows
    /// already laid out at the current width. The live region renders rows
    /// through the same pipeline the commit uses, so a row never changes
    /// shape when it moves from the live region into scrollback.
    pub fn pending(&self, id: &str) -> Option<Pending<'_>> {
        let stream = self.active.iter().find(|s| s.id == id)?;
        let machine = stream.fence.is_some();
        Some(Pending {
            text: &stream.window,
            written: if machine { 0 } else { stream.open_rows },
            open_fence: stream.open_fence.as_deref(),
            diagram: stream.open_diagram,
            tail_rows: stream.tail_cache.as_ref().map(|(_, _, _, _, rows)| {
                if machine {
                    rows.as_slice()
                } else {
                    &rows[stream.open_rows.min(rows.len())..]
                }
            }),
            // The machine's committed prefix stops at the last line whose
            // rows went out; the legacy path counts the finished lines of a
            // fence still open, so both are the watermark the live region
            // must not repeat.
            stable_len: if machine {
                stream.committed_len
            } else {
                stream.stable_len
            },
        })
    }

    fn take_active(&mut self, id: &str) -> Option<ActiveStream> {
        let index = self.active.iter().position(|s| s.id == id)?;
        Some(self.active.remove(index))
    }

    fn unpark(&mut self, block: &TextBlock) -> Option<ActiveStream> {
        let index = self.parked.iter().position(|s| s.id == block.id)?;
        if !self.parked[index].consistent_with(block.text) {
            return None;
        }
        Some(self.parked.remove(index))
    }

    /// A live block under a new id continues the stream that already wrote
    /// part of the same text: take over its watermark.
    fn transfer_reidentified(&mut self, live: &[TextBlock]) {
        let live_ids: Vec<&str> = live.iter().map(|b| b.id).collect();
        for block in live {
            if self.active.iter().any(|s| s.id == block.id) {
                continue;
            }
            let candidate = self
                .active
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    !live_ids.contains(&s.id.as_str())
                        && s.wrote()
                        && s.shares_committed_prefix(block.text)
                })
                .max_by_key(|(_, s)| s.committed_len)
                .map(|(i, _)| i);
            if let Some(index) = candidate {
                let stream = &mut self.active[index];
                stream.id = block.id.to_owned();
            }
        }
    }
}

/// `text` with the marker run of a non-diagram fence still open at its end
/// appended, so it renders as the code block it is. A settled stream has no
/// more input coming: without the closer the unfinished tail renders as plain
/// text, losing the shape the lines already written had. Diagram fences are
/// not closed: they draw only from their whole source, and an unfinished one
/// stays literal. `text` must start at a block boundary (the fence it ends
/// in opened inside it).
pub fn close_open_fence(text: &str) -> String {
    let split = split_streaming_markdown(text);
    let Some(run) = split.open_fence else {
        return text.to_owned();
    };
    if is_diagram(split.open_fence_info.as_deref()) {
        return text.to_owned();
    }
    let newline = if text.ends_with('\n') { "" } else { "\n" };
    format!("{text}{newline}{run}")
}

fn plan_blocks(
    stream: &mut ActiveStream,
    text: &str,
    width: usize,
    finalize: bool,
    render: &RenderFn<'_>,
    factory: Option<&FenceFactory>,
) -> Batch {
    let split = (!finalize).then(|| split_streaming_markdown(text));
    stream.open_diagram = split
        .as_ref()
        .is_some_and(|s| is_diagram(s.open_fence_info.as_deref()));
    stream.open_fence = split
        .as_ref()
        .and_then(|s| s.open_fence.clone())
        .filter(|_| !stream.open_diagram);
    let mut end = split.as_ref().map_or(text.len(), |s| s.settled_len);
    if end > stream.committed_len && stream.fence.is_some() {
        // The fence settles at its closing line first: the machine's window
        // ends there, and the blocks behind the closer commit through the
        // ordinary path in the frames that follow. The scan mirrors
        // `closes_fence` the way the machine's own finish does: over the
        // settled region's finished lines, plus the settled text's final
        // line once the stream ends.
        let mut at_line = stream.window_start;
        let mut scanned = &text[stream.window_start..end];
        // The opener line is never its own closing fence; untagged fences
        // would otherwise end at the opener they started with.
        let mut first = true;
        while !scanned.is_empty() {
            let len = match scanned.find('\n') {
                Some(at) => at + 1,
                None if finalize => scanned.len(),
                None => break,
            };
            let (line, tail) = scanned.split_at(len);
            if !first && closes_fence(line.trim_end_matches('\n'), &stream.marker) {
                end = at_line + line.len();
                break;
            }
            first = false;
            at_line += line.len();
            scanned = tail;
        }
    }
    let batch = if end > stream.committed_len {
        commit_block(stream, text, end, width, finalize, render)
    } else if stream.fence.is_some() {
        // A machine is alive until its closing line passes through it,
        // whether the fence still ends the text or closed in an earlier
        // frame inside a frame's scanned lines.
        feed_open_fence(stream, text, width, finalize, render, factory)
    } else if stream.open_fence.is_some() && !stream.open_diagram {
        feed_open_fence(stream, text, width, finalize, render, factory)
    } else {
        refresh_window(stream, text, width, render);
        Batch::default()
    };
    // The machine's commit stops at the closing fence line; a live stream
    // picks the blocks behind it up in the frames that follow. A finalizing
    // stream has no next frame: its one batch must carry every block the
    // text closes, or the rows behind the closer never reach scrollback.
    if finalize && stream.committed_len < text.len() {
        let mut batch = batch;
        while stream.committed_len < text.len() {
            let next = commit_block(stream, text, text.len(), width, true, render);
            if next.lines.is_empty() && next.source.is_none() {
                break;
            }
            batch.lines.extend(next.lines);
            batch.source = next.source.or(batch.source);
        }
        return batch;
    }
    batch
}

/// The rows of the tail the live region draws, laid out once per change:
/// the same width and the same text redraw the same rows. The legacy tail is
/// everything after the committed watermark: the rows already written are a
/// prefix of what it renders, and the live region skips exactly that many.
fn refresh_window(stream: &mut ActiveStream, text: &str, width: usize, render: &RenderFn<'_>) {
    stream.window = text[stream.committed_len.min(text.len())..].to_owned();
    // The finished lines of a fence still open are written already, so the
    // committed source of a resize reaches past the block watermark.
    stream.stable_len = if stream.open_fence.is_some() {
        text.rfind('\n').map_or(stream.committed_len, |at| {
            (at + 1).max(stream.committed_len)
        })
    } else {
        stream.committed_len
    };
    if stream.open_diagram {
        // An unfinished diagram never shows its source: no cached rows, so
        // the live region falls back to the placeholder instead.
        stream.tail_cache = None;
        return;
    }
    let key = (
        width,
        stream.committed_len,
        text.len(),
        Hash::of(stream.window.as_bytes()),
    );
    if stream
        .tail_cache
        .as_ref()
        .is_some_and(|(w, c, l, h, _)| (*w, *c, *l, *h) == key)
    {
        return;
    }
    let rows = render_open(&stream.window, stream.open_fence.as_deref(), &|t| {
        render(t, width)
    });
    stream.tail_cache = Some((width, stream.committed_len, text.len(), key.3, rows));
}

/// Renders and commits the blocks closing at `end`; for the block a
/// machine-served fence ends in, the machine yields the remaining rows.
fn commit_block(
    stream: &mut ActiveStream,
    text: &str,
    end: usize,
    width: usize,
    finalize: bool,
    render: &RenderFn<'_>,
) -> Batch {
    // A machine-served fence's block starts at the window's opener, not at
    // the watermark the drain advanced: the history entry must carry the
    // whole window so a resize reproduces every row.
    let machine = stream.fence.is_some();
    let start = if machine {
        stream.window_start
    } else {
        stream.committed_len
    };
    let mut source = &text[start..end];
    let closed;
    if finalize {
        closed = close_open_fence(source);
        source = &closed;
    }
    let batch_source = BatchSource {
        text: source.to_owned(),
    };
    let (lines, skip) = if machine {
        let mut machine = stream.fence.take().expect("fence machine");
        // The machine holds everything up to the last line fed into it;
        // released lines no longer sit in `line_ends`, so only the feed
        // watermark says where the remainder starts.
        let fed = stream.fed_through.saturating_sub(stream.window_start);
        let mut remainder = source[fed.min(source.len())..].to_owned();
        // `finish` scans newline-terminated lines only, and a fence's last
        // line is a finished line even at the end of the input: the closing
        // marker `close_open_fence` appends (or the document's own final
        // closer) must pass through the machine, not render as a body row.
        if !remainder.is_empty() && !remainder.ends_with('\n') {
            remainder.push('\n');
        }
        // The machine's rows are already past everything it committed
        // mid-stream: `finish` emits only what the drain held back. The
        // commit end never passes the closing fence: `plan_blocks` caps it
        // there, so the remainder is the window's and nothing after it.
        (machine.finish(&remainder), 0)
    } else {
        (render(source, width), stream.open_rows)
    };
    let out = Batch {
        lines: lines[skip.min(lines.len())..].to_vec(),
        source: Some(batch_source),
        continues: stream.open_rows > 0,
    };
    stream.advance(text, end);
    stream.commit_to(text, end);
    stream.stable_len = end;
    stream.open_rows = 0;
    stream.tail_cache = None;
    stream.line_ends.clear();
    stream.fed_through = end;
    stream.window = text[end..].to_owned();
    out
}

/// Feeds the fence machine every finished line not yet consumed and commits
/// the rows that became stable. Without a machine (no factory, or a fence
/// the renderer does not draw line by line) the window renders whole through
/// [`render_open`], as before.
fn feed_open_fence(
    stream: &mut ActiveStream,
    text: &str,
    width: usize,
    finalize: bool,
    render: &RenderFn<'_>,
    factory: Option<&FenceFactory>,
) -> Batch {
    let stable = text.rfind('\n').map_or(0, |at| at + 1);
    if stream.fence.is_none()
        && stream.consumed < stable
        && let Some(factory) = factory
        && let Some(at) = text[stream.committed_len..].find('\n')
    {
        let opener_end = stream.committed_len + at;
        let machine = factory(&text[stream.committed_len..opener_end], width);
        if let Some(mut machine) = machine {
            // The opener is fed exactly once, here at creation: leaving it
            // to the scan would mix it into `line_ends` (whose entries count
            // body lines against the machine's drain) and a renderer that
            // cannot serve it must fall back before any state moved.
            machine.feed_line(&text[stream.committed_len..opener_end + 1]);
            stream.advance(text, opener_end + 1);
            stream.fed_through = opener_end + 1;
            stream.fence = Some(machine);
            stream.fence_width = width;
            stream.window_start = stream.committed_len;
            let opener = &text[stream.committed_len..opener_end];
            stream.marker = opener
                .trim_start_matches([' ', '\t'])
                .chars()
                .take_while(|c| matches!(c, '`' | '~'))
                .collect::<String>();
        }
    }
    if let Some(factory) = factory
        && stream.fence.is_some()
        && stream.fence_width != width
    {
        rebuild_machine(stream, text, width, factory);
    }
    if stream.fence.is_none() {
        return legacy_open_fence(stream, text, width, render);
    }
    // Feed finished lines up to the closing fence line. The closer ends
    // the machine: it emits the rows it held back plus the closer's, the
    // whole fence is committed source, and the text after it flows through
    // the ordinary block machinery in the frames that follow.
    let marker = stream.marker.clone();
    let mut closing: Option<usize> = None;
    let scan_end = if finalize {
        text.len()
    } else {
        stable.max(stream.consumed)
    };
    let mut rest = &text[stream.consumed.min(scan_end)..scan_end];
    {
        let machine = stream.fence.as_mut().expect("fence machine");
        let mut at_line = stream.consumed;
        while let Some(at) = rest.find('\n') {
            let (line, tail) = rest.split_at(at + 1);
            if closes_fence(line.trim_end_matches('\n'), &marker) {
                closing = Some(at_line + line.len());
                break;
            }
            machine.feed_line(line);
            at_line += line.len();
            stream.line_ends.push_back(at_line);
            stream.fed_through = at_line;
            rest = tail;
        }
        if closing.is_none() && finalize && !rest.is_empty() {
            // The settled text's final line is a finished line even without
            // its newline: the closer ending the stream must close the
            // machine, not join the body rows.
            if closes_fence(rest.trim_end_matches('\n'), &marker) {
                closing = Some(at_line + rest.len());
            }
        }
    }
    if let Some(end) = closing {
        return finish_fence(stream, text, end);
    }
    if finalize {
        return Batch::default();
    }
    stream.advance(text, stable);
    let partial = text[stable..].to_owned();
    let machine = stream.fence.as_mut().expect("fence machine");
    let (rows, lines) = machine.drain_committed();
    let tail_rows = machine.tail(&partial);
    stream.window = partial.clone();
    stream.tail_cache = Some((
        width,
        stream.consumed,
        text.len(),
        Hash::of(partial.as_bytes()),
        tail_rows,
    ));
    if rows.is_empty() {
        return Batch::default();
    }
    for _ in 0..lines {
        if let Some(end) = stream.line_ends.pop_front() {
            stream.commit_to(text, end);
        }
    }
    stream.open_rows += rows.len();
    let continues = stream.open_rows > rows.len();
    let source = text[stream.window_start..stream.committed_len].to_owned();
    Batch {
        lines: rows,
        source: Some(BatchSource { text: source }),
        continues,
    }
}

/// The closing fence line completes: the machine finishes its window at the
/// closer (so its rows are the rows the batch render of the closed fence
/// gives), the fence's whole source commits, and the machine is gone.
fn finish_fence(stream: &mut ActiveStream, text: &str, end: usize) -> Batch {
    let mut machine = stream.fence.take().expect("fence machine");
    // The scan may have fed lines of this frame already: the remainder
    // starts after everything fed, committed or not, so none of the body
    // lines pass through the machine twice.
    let fed = stream.fed_through.saturating_sub(stream.window_start);
    let window = &text[stream.window_start..end];
    let mut lines = machine.finish(&window[fed.min(window.len())..]);
    // Held-back rows in the live region belong to lines already visible;
    // the drain rows of this finish are the remainder, so all of them go
    // out now.
    stream.advance(text, end);
    stream.commit_to(text, end);
    stream.line_ends.clear();
    stream.fed_through = end;
    stream.window = text[end..].to_owned();
    stream.tail_cache = None;
    stream.open_fence = None;
    stream.open_diagram = false;
    if lines.is_empty() {
        return Batch::default();
    }
    // The fence window is over: the rows the next blocks commit are a new
    // region, never a continuation of this batch, and nothing of them is
    // already written.
    let continues = stream.open_rows > 0;
    stream.open_rows = 0;
    let source = text[stream.window_start..end].to_owned();
    Batch {
        lines: std::mem::take(&mut lines),
        source: Some(BatchSource { text: source }),
        continues,
    }
}

/// A resize replays the window's finished lines into a fresh machine at
/// the new width. Lines whose rows already committed are fed without their
/// rows (the highlighter state needs them, scrollback already has them), so
/// the machine's pending rows cover exactly the lines after the watermark —
/// the same split the drain before the resize produced.
fn rebuild_machine(stream: &mut ActiveStream, text: &str, width: usize, factory: &FenceFactory) {
    if stream.consumed <= stream.window_start {
        stream.fence = None;
        return;
    }
    let fed = &text[stream.window_start..stream.consumed];
    let Some(at) = fed.find('\n') else {
        stream.fence = None;
        return;
    };
    let Some(mut machine) = factory(&fed[..at], width) else {
        stream.fence = None;
        return;
    };
    let committed = stream.committed_len;
    stream.line_ends.clear();
    let mut rest = fed;
    let mut at_line = stream.window_start;
    while let Some(at) = rest.find('\n') {
        let (line, tail) = rest.split_at(at + 1);
        let line_start = at_line;
        at_line += line.len();
        if at_line <= committed {
            machine.feed_line_dropping_rows(line);
        } else {
            machine.feed_line(line);
            // The opener yields no rows, so it is no entry in the drain
            // count `line_ends` tracks the machine's releases against.
            if line_start != stream.window_start {
                stream.line_ends.push_back(at_line);
            }
        }
        rest = tail;
    }
    stream.fed_through = at_line;
    stream.fence = Some(machine);
    stream.fence_width = width;
    stream.tail_cache = None;
}

/// The pre-machine open-fence path: the whole finished window re-renders
/// every time a line completes. Kept for planners without a fence factory.
fn legacy_open_fence(
    stream: &mut ActiveStream,
    text: &str,
    width: usize,
    render: &RenderFn<'_>,
) -> Batch {
    let Some(run) = stream.open_fence.clone() else {
        refresh_window(stream, text, width, render);
        return Batch::default();
    };
    let stable = text.rfind('\n').map_or(0, |at| at + 1);
    if stable <= stream.committed_len {
        refresh_window(stream, text, width, render);
        return Batch::default();
    }
    let source = &text[stream.committed_len..stable];
    let lines = render_open(source, Some(&run), &|text| render(text, width));
    if lines.len() <= stream.open_rows {
        refresh_window(stream, text, width, render);
        return Batch::default();
    }
    let out = Batch {
        lines: lines[stream.open_rows.min(lines.len())..].to_vec(),
        source: Some(BatchSource {
            text: source.to_owned(),
        }),
        continues: stream.open_rows > 0,
    };
    stream.open_rows = lines.len();
    // The consumed watermark stays at the committed blocks: the rows of the
    // finished fence lines are counted in `open_rows`, and the live tail
    // re-renders everything after the watermark with exactly that many rows
    // skipped.
    refresh_window(stream, text, width, render);
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::transcript::blocks::render_plain;

    /// Test renderer: plain wrapped text.
    fn render_marked(source: &str, width: usize) -> Vec<String> {
        render_plain(source, width)
    }

    const W: usize = 40;

    fn block<'a>(id: &'a str, text: &'a str) -> TextBlock<'a> {
        TextBlock { id, text }
    }

    fn plan(planner: &mut StreamPlanner, live: &[TextBlock], settled: &[TextBlock]) -> Plan {
        planner.plan(1, live, settled, W, &render_marked)
    }

    fn text_of(batches: &[Batch]) -> Vec<String> {
        batches
            .iter()
            .flat_map(|b| b.lines.iter().map(|l| l.trim().to_owned()))
            .collect()
    }

    #[test]
    fn only_closed_blocks_stream_out_and_only_once() {
        let mut p = StreamPlanner::new();
        assert!(
            plan(&mut p, &[block("a", "First para")], &[])
                .active
                .is_empty()
        );
        let out = plan(&mut p, &[block("a", "First para\n\nSecond")], &[]);
        assert_eq!(text_of(&out.active), vec!["First para"]);
        let again = plan(&mut p, &[block("a", "First para\n\nSecond")], &[]);
        assert!(again.active.is_empty());
        let out = plan(&mut p, &[block("a", "First para\n\nSecond\n\nThird")], &[]);
        assert_eq!(text_of(&out.active), vec!["Second"]);
    }

    #[test]
    fn an_open_fence_writes_its_finished_lines_as_they_come() {
        let mut p = StreamPlanner::new();
        let fence = "Intro\n\n```rust\nfn a() {}\nfn b";
        let out = plan(&mut p, &[block("a", fence)], &[]);
        assert_eq!(text_of(&out.active), vec!["Intro"]);
        let out = plan(&mut p, &[block("a", fence)], &[]);
        assert_eq!(text_of(&out.active), vec!["```rust", "fn a() {}"]);
        assert!(!out.active[0].continues);
        assert_eq!(p.pending("a").map(|pending| pending.written), Some(2));
        let more = "Intro\n\n```rust\nfn a() {}\nfn b() {}\n";
        let out = plan(&mut p, &[block("a", more)], &[]);
        assert_eq!(text_of(&out.active), vec!["fn b() {}"]);
        assert!(out.active[0].continues);
        let source = out.active[0].source.as_ref().unwrap();
        assert_eq!(source.text, "```rust\nfn a() {}\nfn b() {}\n");
        let done = "Intro\n\n```rust\nfn a() {}\nfn b() {}\n```";
        let out = plan(&mut p, &[], &[block("msg", done)]);
        let batch = out.finalized.get("msg").expect("finalized");
        assert!(batch.continues);
        assert_eq!(text_of(std::slice::from_ref(batch)), vec!["```"]);
    }

    #[test]
    fn a_diagram_fence_waits_for_its_whole_source() {
        let mut p = StreamPlanner::new();
        let open = "```mermaid\nflowchart LR\nA --> B\n";
        assert!(plan(&mut p, &[block("a", open)], &[]).active.is_empty());
        let pending = p.pending("a").expect("live");
        assert_eq!((pending.written, pending.open_fence), (0, None));
        assert!(pending.diagram);
    }

    #[test]
    fn an_answer_cut_off_inside_a_fence_closes_it() {
        let mut p = StreamPlanner::new();
        let cut = "```prolog\nfib(0, 0).\nfib(N, F) :- N >";
        plan(&mut p, &[block("a", cut)], &[]);
        let out = plan(&mut p, &[], &[block("msg", cut)]);
        let batch = out.finalized.get("msg").expect("finalized");
        assert_eq!(
            text_of(std::slice::from_ref(batch)),
            vec!["fib(N, F) :- N >", "```"]
        );
        assert!(batch.source.as_ref().unwrap().text.ends_with("N >\n```"));
    }

    #[test]
    fn settling_writes_only_the_remainder() {
        let mut p = StreamPlanner::new();
        plan(&mut p, &[block("live", "One.\n\nTwo")], &[]);
        let out = plan(&mut p, &[], &[block("msg", "One.\n\nTwo\n\nThree.")]);
        let batch = out.finalized.get("msg").expect("finalized");
        assert_eq!(
            text_of(std::slice::from_ref(batch)),
            vec!["Two", "", "Three."]
        );
    }

    #[test]
    fn a_parked_stream_waits_for_its_twin() {
        let mut p = StreamPlanner::new();
        plan(&mut p, &[block("live", "A.\n\nB")], &[]);
        let out = plan(&mut p, &[], &[]);
        assert!(out.finalized.is_empty() && out.active.is_empty());
        let out = plan(&mut p, &[], &[block("msg", "A.\n\nB")]);
        assert!(out.finalized.contains_key("msg"));
        assert!(
            !text_of(&[out.finalized["msg"].clone()])
                .iter()
                .any(|l| l.contains("A."))
        );
    }

    #[test]
    fn a_stream_that_never_wrote_anything_takes_the_normal_path() {
        let mut p = StreamPlanner::new();
        plan(&mut p, &[block("live", "short")], &[]);
        let out = plan(&mut p, &[], &[block("msg", "short")]);
        assert!(
            out.finalized.is_empty(),
            "the settled block commits whole elsewhere"
        );
    }

    #[test]
    fn a_reidentified_stream_keeps_its_watermark() {
        let mut p = StreamPlanner::new();
        plan(&mut p, &[block("old", "Done.\n\nMore")], &[]);
        let out = plan(&mut p, &[block("new", "Done.\n\nMore\n\nEven more")], &[]);
        let rows = text_of(&out.active);
        assert!(!rows.iter().any(|l| l.contains("Done.")), "{rows:?}");
        assert!(rows.iter().any(|l| l.contains("More")));
    }

    #[test]
    fn a_new_session_revision_forgets_everything() {
        let mut p = StreamPlanner::new();
        p.plan(1, &[block("a", "X.\n\nY")], &[], W, &render_marked);
        let out = p.plan(2, &[block("a", "X.\n\nY")], &[], W, &render_marked);
        assert_eq!(text_of(&out.active).len(), 1, "committed again from zero");
    }

    /// Two answers with identical text in one session, each streamed and
    /// settled under its own row id the way `App::transcript` drives the
    /// planner and the commit state: each answer goes out exactly once.
    #[test]
    fn identical_answers_in_sequence_commit_once_each() {
        use crate::ui::transcript::commit::CommitState;

        let mut answer = String::from("## Heading\n\n");
        for i in 1..=40 {
            answer.push_str(&format!("- item {i}\n"));
        }
        answer.push_str("\nDone.");

        let mut planner = StreamPlanner::new();
        let mut commits = CommitState::default();
        let mut settled: Vec<&str> = Vec::new();
        let mut written: Vec<String> = Vec::new();
        let mut frame = |live: &[TextBlock], settled: &[&str], written: &mut Vec<String>| {
            let ids: Vec<String> = settled.iter().map(|id| id.to_string()).collect();
            let fresh = commits.plan(&ids).fresh;
            let unwritten: Vec<TextBlock> = settled
                .iter()
                .filter(|id| fresh.iter().any(|f| f == *id))
                .map(|id| block(id, &answer))
                .collect();
            let mut plan = planner.plan(1, live, &unwritten, W, &render_marked);
            for id in fresh {
                let lines = match plan.finalized.remove(&id) {
                    Some(batch) => batch.lines,
                    None => render_marked(&answer, W),
                };
                written.extend(lines);
            }
            assert!(plan.finalized.is_empty(), "a remainder had no fresh row");
            for batch in plan.active {
                written.extend(batch.lines);
            }
        };

        for id in ["assistant-r1", "assistant-r2"] {
            for end in answer.char_indices().map(|(i, c)| i + c.len_utf8()) {
                frame(&[block(id, &answer[..end])], &settled, &mut written);
            }
            // The model output ends: the same row flips to a settled answer.
            settled.push(id);
            frame(&[], &settled, &mut written);
            frame(&[], &settled, &mut written);
        }

        for phrase in ["Heading", "item 1", "item 40", "Done."] {
            let count = written
                .iter()
                .filter(|l| l.trim().ends_with(phrase))
                .count();
            assert_eq!(count, 2, "{phrase:?} once per answer: {written:#?}");
        }
    }

    /// Rows that were already committed must publish nothing when the
    /// source rewrites them in place: a shortened text and an in-place
    /// replacement both restart the stream instead of being swallowed by the
    /// watermark.
    #[test]
    fn rewritten_input_republishes_nothing_committed() {
        fn frame(p: &mut StreamPlanner, written: &mut Vec<String>, text: &str) {
            let out = plan(p, &[block("s", text)], &[]);
            for batch in out.active.iter().chain(
                [out.finalized.get("s").cloned().unwrap_or_default()]
                    .iter()
                    .filter(|batch| !batch.lines.is_empty()),
            ) {
                written.extend(batch.lines.iter().cloned());
            }
        }

        let mut p = StreamPlanner::new();
        let mut written: Vec<String> = Vec::new();
        frame(&mut p, &mut written, "One.\n\nTwo.");
        frame(&mut p, &mut written, "One.\n\nTwo.\n\nThree.");
        assert!(written.iter().any(|l| l.contains("One.")), "{written:?}");
        let committed = written.len();
        for text in ["One.\n\nT", "DIFFERENT.\n\nDIFFERENT-TWO."] {
            frame(&mut p, &mut written, text);
            for line in &written[committed..] {
                assert!(
                    !line.contains("Two."),
                    "{text:?} republished a committed row {line:?}: {written:?}"
                );
            }
        }
    }

    /// The watermark follows a re-identification only while the row still
    /// carries the same bytes. After a rewrite, the stream starts over.
    #[test]
    fn a_reidentification_with_rewritten_text_starts_over() {
        let mut p = StreamPlanner::new();
        plan(&mut p, &[block("old", "Done.\n\nMore")], &[]);
        let out = plan(&mut p, &[block("new", "DIFFERENT.\n\nMore")], &[]);
        assert!(
            text_of(&out.active)
                .iter()
                .any(|l| l.contains("DIFFERENT.")),
            "the rewritten text must start over: {:?}",
            out.active
        );
    }

    /// Per-frame validation and rendering work stays with the new input, not
    /// with what the stream already committed. Two streams of equal shape,
    /// one behind a short committed prefix and one behind a long one, must
    /// cost the same bytes — so the cost is independent of the committed
    /// length.
    #[test]
    fn frame_cost_is_independent_of_the_committed_prefix() {
        use crate::ui::render::markdown::{MarkdownRenderer, OpenFenceRows};
        use crate::ui::theme::{Appearance, ColorMode, Theme};

        /// Runs `frames` frames against one planner and returns the (hashed,
        /// rendered) bytes over the measured frames. `append` grows the text
        /// by one character per frame; with `newline` the frames end the
        /// tail line once, pushing one fresh fence line through the machine.
        fn measure(prefix: &str, tail: &str, append: bool) -> (usize, usize) {
            let theme = Theme::system(ColorMode::TrueColor, Appearance::Dark, None);
            let fence_renderer = MarkdownRenderer::new(&theme);
            let renderer = MarkdownRenderer::new(&theme);
            let factory = Box::new(move |opener: &str, width: usize| {
                OpenFenceRows::new(&fence_renderer, opener, width).map(|machine| {
                    Box::new(machine) as Box<dyn crate::ui::render::markdown::FenceMachine>
                })
            }) as Box<crate::ui::render::markdown::FenceFactory>;
            let rendered_bytes = std::cell::Cell::new(0usize);
            let render = |source: &str, width: usize| {
                rendered_bytes.set(rendered_bytes.get() + source.len());
                renderer.render(source, width, 0)
            };
            let mut p = StreamPlanner::with_fence_factory(factory);
            let mut text = format!("{prefix}{tail}");
            // Reach the steady state: the prefix is committed and the tail
            // window is open, before the measure starts.
            p.plan(1, &[block("s", &text)], &[], W, &render);
            p.plan(1, &[block("s", &text)], &[], W, &render);
            rendered_bytes.set(0);
            take_hashed_bytes();
            for _ in 0..20 {
                if append {
                    text.push('x');
                }
                p.plan(1, &[block("s", &text)], &[], W, &render);
            }
            (take_hashed_bytes(), rendered_bytes.get())
        }

        let prose_prefix = |paras: usize| -> String {
            (1..=paras)
                .map(|n| format!("committed paragraph {n}."))
                .collect::<Vec<_>>()
                .join("\n\n")
                + "\n\n"
        };
        // The committed prefix is prose that closes ahead of the tail. The
        // fence tail never closes, so its lines stay in the pending window:
        // the measure compares the cost of the committed prose behind it,
        // not of the window itself.
        let fence_tail = "```rust\nfn one() {}\nfn live()";
        for (name, tail, append) in [
            ("prose unchanged", "tail line", false),
            ("prose appended", "tail line", true),
            ("open fence unchanged", fence_tail, false),
            ("open fence appended", fence_tail, true),
        ] {
            let short = measure(&prose_prefix(2), tail, append);
            let long = measure(&prose_prefix(120), tail, append);
            assert_eq!(
                short, long,
                "{name}: the cost must not grow with the committed prefix: short={short:?} long={long:?}"
            );
        }
    }

    /// The whole path: a streamed answer fed one character at a time through
    /// the planner and the screen leaves every block in scrollback exactly
    /// once, in order, and the unclosed tail only in the live region.
    #[test]
    fn character_stream_commits_each_block_once_through_the_screen() {
        use crate::ui::render::testterm::Emu;
        use crate::ui::render::{Frame, Screen};

        let answer = "## Title\n\nFirst paragraph here.\n\n- one\n- two\n\n```ts\nlet x = 1;\n```\n\nLast line.";
        let (cols, rows) = (50u16, 14u16);
        let mut screen = Screen::new((cols, rows), true);
        let mut emu = Emu::new(cols as usize, rows as usize);
        let width = cols as usize - 3;
        let mut planner = StreamPlanner::new();
        let mut live_text = String::new();

        let step = |planner: &mut StreamPlanner,
                    live: &[TextBlock],
                    settled: &[TextBlock],
                    emu: &mut Emu,
                    screen: &mut Screen| {
            let plan = planner.plan(1, live, settled, width, &render_marked);
            let mut commits: Vec<String> = Vec::new();
            for (_, batch) in plan.finalized {
                commits.push(batch.lines.join("\n"));
            }
            for batch in plan.active {
                commits.push(batch.lines.join("\n"));
            }
            let mut tail = Vec::new();
            for block in live {
                if let Some(Pending { text: rest, .. }) = planner.pending(block.id) {
                    tail.extend(rest.lines().map(|l| format!("~{l}")));
                }
            }
            tail.push("composer".to_owned());
            let frame = Frame {
                commits,
                live: tail,
                cursor: None,
                ..Frame::default()
            };
            emu.feed(&screen.render(&frame, (cols, rows)));
        };

        step(&mut planner, &[], &[], &mut emu, &mut screen);
        for ch in answer.chars() {
            live_text.push(ch);
            step(
                &mut planner,
                &[block("s", &live_text)],
                &[],
                &mut emu,
                &mut screen,
            );
        }
        step(
            &mut planner,
            &[],
            &[block("s", answer)],
            &mut emu,
            &mut screen,
        );

        let transcript = emu.transcript();
        for phrase in [
            "Title",
            "First paragraph here.",
            "one",
            "two",
            "let x = 1;",
            "Last line.",
        ] {
            let count = transcript
                .iter()
                .filter(|l| l.contains(phrase) && !l.starts_with('~'))
                .count();
            assert_eq!(
                count, 1,
                "{phrase:?} must be committed exactly once: {transcript:#?}"
            );
        }
        let positions: Vec<usize> = [
            "Title",
            "First paragraph here.",
            "one",
            "let x = 1;",
            "Last line.",
        ]
        .iter()
        .map(|p| transcript.iter().position(|l| l.contains(p)).unwrap())
        .collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{positions:?}");
        assert!(!emu.rows_text().iter().any(|r| r.starts_with('~')));
    }

    /// The commit-composition contract (#2301): the non-empty rows of the
    /// batches a stream commits paragraph by paragraph are the non-empty
    /// rows of the whole document rendered once, in order. Widths match, so
    /// a committed row is the row the settled block ends with.
    #[test]
    fn streamed_batches_compose_the_whole_rendering() {
        use crate::ui::render::markdown::MarkdownRenderer;
        use crate::ui::render::panel::strip_escapes;
        use crate::ui::theme::{Appearance, ColorMode, Theme};

        let theme = Theme::system(ColorMode::TrueColor, Appearance::Dark, None);
        let renderer = MarkdownRenderer::new(&theme);
        const WIDTH: usize = 44;
        let render = |source: &str, width: usize| renderer.render(source, width, 0);
        let nonempty = |rows: &[String]| {
            rows.iter()
                .filter(|row| !strip_escapes(row).trim().is_empty())
                .cloned()
                .collect::<Vec<_>>()
        };
        let scenarios: [(&str, &str); 9] = [
            (
                "mixed",
                "# Title\n\nFirst paragraph here with **bold** and `code`.\n\n- one\n- two\n\n```rust\nlet x = 1;\n```\n\nLast line.",
            ),
            (
                "setext",
                "A setext title\n===============\n\nBody after the heading.",
            ),
            (
                "lazy-list",
                "- item one\ncontinued lazily\n- item two\n\nAfter the list.",
            ),
            (
                "table",
                "| a | b |\n|---|---|\n| 1 | 2 |\n\nAfter the table.",
            ),
            (
                "loose-list-fence",
                "- item\n\n  ```\n  inside\n  ```\n\nAfter.",
            ),
            ("html-block", "<div>\nmarkup\n</div>\n\nAfter the block."),
            (
                "softbreak-lines",
                "line one\nline two\nline three\n\nnext block.",
            ),
            ("hardbreak-lines", "line one  \nline two\n\nnext block."),
            (
                "quote-para",
                "> quoted first\n> quoted second\n\nplain after.",
            ),
        ];
        for (name, document) in scenarios {
            let mut planner = StreamPlanner::new();
            let mut batches: Vec<String> = Vec::new();
            let mut frames: Vec<&str> = Vec::new();
            let mut at = 0;
            while at < document.len() {
                at = (at + 7).min(document.len());
                while !document.is_char_boundary(at) {
                    at += 1;
                }
                frames.push(&document[..at]);
            }
            if frames.last().copied() != Some(document) {
                frames.push(document);
            }
            for text in frames {
                let plan = planner.plan(1, &[block("s", text)], &[], WIDTH, &render);
                for batch in plan.active {
                    batches.extend(batch.lines);
                }
            }
            let plan = planner.plan(1, &[], &[block("s", document)], WIDTH, &render);
            for batch in plan.finalized.into_values() {
                batches.extend(batch.lines);
            }
            assert_eq!(
                nonempty(&batches),
                nonempty(&renderer.render(document, WIDTH, 0)),
                "{name}: batches must compose the whole rendering"
            );
        }

        // A fence still open at the end of the stream commits each finished
        // line as it arrives; the settled remainder renders it closed, so the
        // batch rows and the whole rendering still compose line by line.
        let document = "before\n\n```rust\nfn a() {}\nfn b() {}\n";
        let mut planner = StreamPlanner::new();
        let mut batches: Vec<String> = Vec::new();
        let mut at = 0;
        while at < document.len() {
            at = (at + 5).min(document.len());
            let plan = planner.plan(1, &[block("s", &document[..at])], &[], WIDTH, &render);
            for batch in plan.active {
                batches.extend(batch.lines);
            }
        }
        let plan = planner.plan(1, &[], &[block("s", document)], WIDTH, &render);
        for batch in plan.finalized.into_values() {
            batches.extend(batch.lines);
        }
        let whole: Vec<String> = renderer
            .render("before\n\n```rust\nfn a() {}\nfn b() {}\n```\n", WIDTH, 0)
            .into_iter()
            .filter(|row| !strip_escapes(row).trim().is_empty())
            .collect();
        assert_eq!(
            batches
                .iter()
                .filter(|row| !strip_escapes(row).trim().is_empty())
                .count(),
            whole.len(),
            "an unclosed fence commits the same rows the closed block renders"
        );
        assert!(
            batches
                .iter()
                .any(|row| strip_escapes(row).contains("fn a()")),
            "{batches:?}"
        );

        // A reference whose definition arrives after the reference stays
        // literal in the batches: nothing retroactively links what is already
        // committed. The definition line itself renders in both shapes.
        let document = "see [the reference] for details.\n\nmore text follows.\n\n[the reference]: https://example.com";
        let mut planner = StreamPlanner::new();
        let mut batches: Vec<String> = Vec::new();
        let mut at = 0;
        while at < document.len() {
            at = (at + 5).min(document.len());
            let plan = planner.plan(1, &[block("s", &document[..at])], &[], WIDTH, &render);
            for batch in plan.active {
                batches.extend(batch.lines);
            }
        }
        let plan = planner.plan(1, &[], &[block("s", document)], WIDTH, &render);
        for batch in plan.finalized.into_values() {
            batches.extend(batch.lines);
        }
        let joined = batches.join("\n");
        assert!(
            joined.contains("see [the reference] for details."),
            "the reference stays literal in the committed rows: {joined}"
        );
        assert!(
            joined.contains("https://example.com"),
            "the definition line is committed too: {joined}"
        );
    }
}
