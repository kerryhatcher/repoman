//! Socket protocol: request/response types and line-delimited JSON framing.
//!
//! One JSON value per `\n`-terminated line. A connection starts with
//! [`Request::Hello`]; the server then answers each request with exactly one
//! [`ServerFrame::Response`], in order. After [`Request::Subscribe`] is answered
//! with `Ok(Unit)`, the server sends only [`ServerFrame::Event`] frames until
//! either side closes.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::model::{DraftFilter, PrChange, PullRequest, Repo, RepoSummary, Source, SourceKind};
use crate::secrets::Token;

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Hello {
        version: u32,
    },
    Ping,
    AddSource {
        name: String,
        kind: SourceKind,
        host: Option<String>,
        api_url: Option<String>,
        token: Token,
    },
    SetToken {
        name: String,
        token: Token,
    },
    ListSources,
    RemoveSource {
        name: String,
    },
    AddRepo {
        source: String,
        full_name: String,
    },
    RemoveRepo {
        repo_id: i64,
    },
    ListRepos,
    ListPrs {
        repo_id: i64,
        filter: DraftFilter,
    },
    GetPr {
        repo_id: i64,
        number: u64,
    },
    GetDiff {
        repo_id: i64,
        number: u64,
    },
    Refresh {
        repo_id: Option<i64>,
    },
    Subscribe,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum ResponseBody {
    Unit,
    Pong { version: String },
    Source(Source),
    Sources(Vec<Source>),
    Repo(Repo),
    Repos(Vec<RepoSummary>),
    Prs(Vec<PullRequest>),
    Pr(PullRequest),
    Diff(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    NotFound,
    Invalid,
    Conflict,
    Auth,
    GitHub,
    RateLimited,
    DiffTooLarge,
    VersionMismatch,
    Unavailable,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiError {
    pub kind: ErrorKind,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    SourcesChanged,
    RepoChanged { repo_id: i64 },
    RepoRemoved { repo_id: i64 },
    PrChanged { change: PrChange },
    PollFailed { repo_id: i64, message: String },
    Resync,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    Response {
        result: Result<ResponseBody, ApiError>,
    },
    Event {
        event: Event,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("frame exceeds {MAX_FRAME_BYTES} bytes")]
    TooLarge,
    #[error("invalid frame: {0}")]
    Json(#[from] serde_json::Error),
}

/// Writes `value` as one JSON line and flushes.
pub async fn write_frame<W: AsyncWrite + Unpin, T: Serialize>(
    w: &mut W,
    value: &T,
) -> Result<(), FrameError> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    w.write_all(&line).await?;
    w.flush().await?;
    Ok(())
}

/// Reads one JSON line. Returns `None` on clean EOF and
/// [`FrameError::TooLarge`] if the line exceeds [`MAX_FRAME_BYTES`].
pub async fn read_frame<R: AsyncBufRead + Unpin, T: DeserializeOwned>(
    r: &mut R,
) -> Result<Option<T>, FrameError> {
    let mut limited = (&mut *r).take(MAX_FRAME_BYTES as u64 + 1);
    let mut buf = Vec::new();
    limited.read_until(b'\n', &mut buf).await?;
    if buf.is_empty() {
        return Ok(None);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    } else if buf.len() > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge);
    }
    Ok(Some(serde_json::from_slice(&buf)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DraftFilter;
    use crate::secrets::Token;
    use serde_json::json;
    use tokio::io::{AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn frames_round_trip_over_a_duplex_pipe() {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (mut w, mut r) = (a, BufReader::new(b));
        let req = Request::ListPrs {
            repo_id: 3,
            filter: DraftFilter::Both,
        };
        write_frame(&mut w, &req).await.unwrap();
        assert_eq!(read_frame::<_, Request>(&mut r).await.unwrap(), Some(req));
    }

    #[tokio::test]
    async fn eof_reads_as_none() {
        let (a, b) = tokio::io::duplex(1 << 16);
        let mut r = BufReader::new(b);
        drop(a);
        assert_eq!(read_frame::<_, Request>(&mut r).await.unwrap(), None);
    }

    #[tokio::test]
    async fn oversized_frame_is_rejected() {
        let (mut a, b) = tokio::io::duplex(1 << 16);
        let mut r = BufReader::new(b);
        // Never joined: it fails with a broken pipe once the reader drops.
        tokio::spawn(async move {
            let chunk = vec![b'x'; 1 << 16];
            let mut left = MAX_FRAME_BYTES + 10;
            while left > 0 {
                let n = left.min(chunk.len());
                if a.write_all(&chunk[..n]).await.is_err() {
                    return;
                }
                left -= n;
            }
        });
        let err = read_frame::<_, Request>(&mut r).await.unwrap_err();
        assert!(matches!(err, FrameError::TooLarge), "got {err:?}");
    }

    #[test]
    fn request_wire_shape_is_stable() {
        assert_eq!(
            serde_json::to_value(Request::Refresh { repo_id: None }).unwrap(),
            json!({"op":"refresh","repo_id":null})
        );
    }

    #[test]
    fn request_debug_hides_token() {
        let r = Request::SetToken {
            name: "gh".into(),
            token: Token::new("ghp_abc"),
        };
        assert!(!format!("{r:?}").contains("ghp_abc"));
    }

    #[test]
    fn event_frame_wire_shape() {
        assert_eq!(
            serde_json::to_value(ServerFrame::Event {
                event: Event::RepoChanged { repo_id: 1 }
            })
            .unwrap(),
            json!({"type":"event","event":{"event":"repo_changed","repo_id":1}})
        );
    }
}
