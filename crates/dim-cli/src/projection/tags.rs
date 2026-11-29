//! Grouping a leading `<thinking>`…`</thinking>` section for display. The
//! tag is the model's own text and every byte of it reaches the Timeline;
//! this scan only decides what the transcript row carries as its answer and
//! what moves into the thought row beside it. A `<thinking>` that follows
//! text, one the reply never closes, and one whose open tag the text breaks
//! all stay the literal text they are.
//!
//! Whitespace ahead of the tag is inside it when the tag is certain. While
//! the scan is undecided — the bytes so far are whitespace and a partial
//! open tag — nothing is exposed: a streaming row holds the undecided bytes
//! back, and a scan that never resolves settles as the literal text it is.
//! The tail of an open section that may still complete the close tag hides
//! the same way until the row ends.

const OPEN: &str = "<thinking>";
const CLOSE: &str = "</thinking>";

/// The display split of everything scanned so far: `answer` stays on the
/// text row, `thought` is the tag's content, and `complete` is set once the
/// scan cannot change anymore — the close tag passed, or the row ended with
/// the scan still undecided and everything settled as literal text.
/// How far the scan resolved. `Literal` and `Grouped` never change when
/// more bytes arrive: a literal start stays literal, and bytes past the
/// close tag are answer again. `Undecided` and `Open` wait on more bytes,
/// and `Flushed` is their end-of-row form: the row shows the literal bytes
/// it is, but a merge with an earlier page still scans the joined text
/// again, since the missing piece of a tag may sit in it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ScanState {
    Undecided,
    Open,
    Literal,
    Grouped,
    Flushed,
}

#[derive(Clone)]
pub(crate) struct Scan {
    pub answer: String,
    pub thought: String,
    pub state: ScanState,
}

impl Scan {
    /// A scan that never resolved, shown at the end of its row: the literal
    /// bytes it held back.
    fn flushed(raw: &str) -> Scan {
        Scan {
            answer: raw.to_string(),
            thought: String::new(),
            state: ScanState::Flushed,
        }
    }

    fn literal(raw: &str) -> Scan {
        Scan {
            answer: raw.to_string(),
            thought: String::new(),
            state: ScanState::Literal,
        }
    }
}

/// Split `raw` into its answer and its thought. `complete` marks the end of
/// the row: a scan still undecided or a close tag still open then yields
/// everything it held back as literal answer text.
pub(crate) fn scan(raw: &str, complete: bool) -> Scan {
    let lead = raw.len() - raw.trim_start_matches(ascii_whitespace).len();
    let rest = &raw[lead..];
    if rest.starts_with(OPEN) {
        return scan_close(raw, lead + OPEN.len(), complete);
    }
    if complete {
        return Scan::flushed_or_literal(raw, rest);
    }
    if !OPEN.starts_with(rest) || rest.len() >= OPEN.len() {
        return Scan::literal(raw);
    }
    Scan {
        answer: String::new(),
        thought: String::new(),
        state: ScanState::Undecided,
    }
}

impl Scan {
    /// The scan of a row that ended before its open tag resolved: literal
    /// when the bytes already break the tag, flushed when they may still be
    /// one.
    fn flushed_or_literal(raw: &str, rest: &str) -> Scan {
        if !OPEN.starts_with(rest) || rest.len() >= OPEN.len() {
            Scan::literal(raw)
        } else {
            Scan::flushed(raw)
        }
    }
}

fn ascii_whitespace(c: char) -> bool {
    c.is_ascii_whitespace()
}

/// The tag is open; everything before the first complete close tag is
/// thought, everything after it is answer again. A tail that may still
/// complete the close tag hides until the scan completes; then the whole
/// text is the literal answer it is.
fn scan_close(raw: &str, start: usize, complete: bool) -> Scan {
    if let Some(at) = raw[start..].find(CLOSE) {
        let close = start + at;
        return Scan {
            answer: raw[close + CLOSE.len()..].to_string(),
            thought: raw[start..close].to_string(),
            state: ScanState::Grouped,
        };
    }
    if complete {
        return Scan::flushed(raw);
    }
    let content = &raw[start..];
    let held = held_close_prefix(content);
    Scan {
        answer: String::new(),
        thought: content[..content.len() - held].to_string(),
        state: ScanState::Open,
    }
}

/// How many bytes at the end of `content` may still complete the close tag:
/// the longest suffix that is a strict prefix of it.
fn held_close_prefix(content: &str) -> usize {
    let bytes = content.as_bytes();
    let close = CLOSE.as_bytes();
    let mut len = bytes.len().min(close.len() - 1);
    while len > 0 {
        if close[..len] == bytes[bytes.len() - len..] {
            return len;
        }
        len -= 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::{ScanState, scan};

    #[test]
    fn a_complete_tag_groups() {
        let scan = scan("<thinking>\nINNER\n</thinking>\n\nFINAL", true);
        assert_eq!(scan.thought, "\nINNER\n");
        assert_eq!(scan.answer, "\n\nFINAL");
        assert_eq!(scan.state, ScanState::Grouped);
    }

    #[test]
    fn text_before_the_tag_stays_verbatim() {
        let scan = scan("inline <thinking>not a tag</thinking> ANSWER", true);
        assert_eq!(scan.answer, "inline <thinking>not a tag</thinking> ANSWER");
        assert_eq!(scan.thought, "");
        assert_eq!(scan.state, ScanState::Literal);
    }

    #[test]
    fn whitespace_before_the_tag_is_inside_it() {
        let scan = scan("\n  <thinking>w</thinking>a", true);
        assert_eq!(scan.thought, "w");
        assert_eq!(scan.answer, "a");
    }

    #[test]
    fn whitespace_followed_by_text_stays_verbatim() {
        let scan = scan("\n  plain", true);
        assert_eq!(scan.answer, "\n  plain");
        assert_eq!(scan.state, ScanState::Literal);
    }

    #[test]
    fn a_broken_open_tag_is_literal() {
        let scan = scan("<thinkinXmore", true);
        assert_eq!(scan.answer, "<thinkinXmore");
        assert_eq!(scan.state, ScanState::Literal);
    }

    #[test]
    fn an_unclosed_tag_settles_as_its_literal_bytes() {
        let scan = scan("<thinking>\nNEVER-CLOSED", true);
        assert_eq!(scan.answer, "<thinking>\nNEVER-CLOSED");
        assert_eq!(scan.thought, "");
        assert_eq!(scan.state, ScanState::Flushed);
    }

    #[test]
    fn a_split_open_token_is_literal() {
        let scan = scan("<thin\nSTILL-TEXT", true);
        assert_eq!(scan.answer, "<thin\nSTILL-TEXT");
        assert_eq!(scan.state, ScanState::Literal);
    }

    #[test]
    fn streaming_hides_the_undecided_tail() {
        let scan = scan("<thinking>abc</th", false);
        assert_eq!(scan.thought, "abc");
        assert_eq!(scan.answer, "");
        assert_eq!(scan.state, ScanState::Open);
    }

    #[test]
    fn an_unfinished_close_tail_flushes_as_text() {
        let scan = scan("<thinking>abc</th", true);
        assert_eq!(scan.thought, "");
        assert_eq!(scan.answer, "<thinking>abc</th");
        assert_eq!(scan.state, ScanState::Flushed);
    }

    #[test]
    fn a_restarted_close_inside_the_tail_still_closes() {
        let scan = scan("<thinking>x</</thinking>done", false);
        assert_eq!(scan.thought, "x</");
        assert_eq!(scan.answer, "done");
        assert_eq!(scan.state, ScanState::Grouped);
    }

    #[test]
    fn whitespace_only_streams_empty() {
        let hidden = scan("\n  ", false);
        assert_eq!(hidden.answer, "");
        assert_eq!(hidden.state, ScanState::Undecided);
        let flushed = scan("\n  ", true);
        assert_eq!(flushed.answer, "\n  ");
    }

    #[test]
    fn an_empty_tag_groups_nothing() {
        let scan = scan("<thinking></thinking>answer", true);
        assert_eq!(scan.thought, "");
        assert_eq!(scan.answer, "answer");
        assert_eq!(scan.state, ScanState::Grouped);
    }

    #[test]
    fn multi_byte_content_copies_through() {
        let scan = scan("<thinking>思考中</thinking>回答", true);
        assert_eq!(scan.thought, "思考中");
        assert_eq!(scan.answer, "回答");
    }
}
