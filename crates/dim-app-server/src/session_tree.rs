//! The App Server's reads of a Session's branch tree, as the credential-free
//! shape the RPC methods and the process parts need: the tree is the owner of
//! a Session's lines, and these are its own operations ([`TimelineTree`]).
use dim_agent_capabilities::timeline_tree::TimelineTree;
use dim_agent_runtime::{BranchDirectory, BranchDirectoryState, Result, Session, TimelineInfo};
use std::sync::Arc;

/// The Session's tree: the face that owns its lines.
pub(crate) fn tree(session: &Session) -> Result<Arc<TimelineTree>> {
    session.session_service::<TimelineTree>()
}

/// The Session's complete branch directory.
pub(crate) fn directory(session: &Session) -> Result<BranchDirectory> {
    Ok(tree(session)?.directory())
}

/// The line the Session's conversation is on.
pub(crate) fn default_line(session: &Session) -> Result<String> {
    Ok(directory(session)?.default)
}

/// The lines the tree holds, each with its directory record.
pub(crate) fn lines(session: &Session) -> Result<Vec<TimelineInfo>> {
    Ok(directory(session)?
        .lines
        .into_iter()
        .map(|entry| entry.info)
        .collect())
}

/// The fixed head of an ended line, `None` for an open, ending or unknown one.
pub(crate) fn ended_head(session: &Session, line: &str) -> Result<Option<u64>> {
    Ok(tree(session)?
        .line(line.to_owned())
        .ok()
        .filter(|entry| entry.state == BranchDirectoryState::Ended)
        .map(|entry| entry.head))
}
