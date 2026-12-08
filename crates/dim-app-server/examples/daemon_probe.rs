//! Times one App Server daemon operation over its Unix socket. Measurement
//! helper for #2404; it is not part of the product.
//!
//! `daemon-probe ping SOCKET`
//! `daemon-probe attach SOCKET SESSION`
//! `daemon-probe detach SOCKET SESSION`
//! `daemon-probe stop SOCKET`

use serde_json::{Value, json};
use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{
        UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
};

struct Client {
    read: BufReader<OwnedReadHalf>,
    write: OwnedWriteHalf,
    id: u64,
}

impl Client {
    async fn connect(socket: &PathBuf) -> std::io::Result<Self> {
        let stream = UnixStream::connect(socket).await?;
        let (read, write) = stream.into_split();
        Ok(Self {
            read: BufReader::new(read),
            write,
            id: 0,
        })
    }

    async fn rpc(&mut self, method: &str, params: Value) -> std::io::Result<Value> {
        self.id += 1;
        let id = self.id;
        let mut text =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        text.push('\n');
        self.write.write_all(text.as_bytes()).await?;
        loop {
            let mut line = String::new();
            if self.read.read_line(&mut line).await? == 0 {
                return Err(std::io::Error::other("daemon closed the connection"));
            }
            let value: Value = serde_json::from_str(&line)?;
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                return Ok(value);
            }
        }
    }
}

fn epoch_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
}

fn millis(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}

async fn ok(client: &mut Client, method: &str, params: Value) -> std::io::Result<Value> {
    let reply = client.rpc(method, params).await?;
    if let Some(error) = reply.get("error") {
        return Err(std::io::Error::other(error.to_string()));
    }
    Ok(reply)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or("expected a mode")?;
    let socket = PathBuf::from(args.next().ok_or("expected the socket path")?);
    let wait_start = Instant::now();
    let mut client = loop {
        match Client::connect(&socket).await {
            Ok(mut client) => {
                ok(
                    &mut client,
                    "hello",
                    json!({"protocolVersion": 4, "clientKind": "other"}),
                )
                .await?;
                break client;
            }
            Err(failure) if wait_start.elapsed() < Duration::from_secs(60) => {
                let _ = failure;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(failure) => return Err(failure.into()),
        }
    };
    let connected_at = epoch_ms();
    let connected_ms = millis(wait_start);
    let mut line = json!({
        "mode": mode,
        "connectedAt": connected_at,
        "connectedMs": connected_ms,
    });
    match mode.as_str() {
        "ping" => {
            let start = Instant::now();
            ok(&mut client, "daemon.ping", json!({})).await?;
            line["pingMs"] = json!(millis(start));
            line["pingAt"] = json!(epoch_ms());
        }
        "attach" => {
            let session = args.next().ok_or("expected the session id")?;
            let start = Instant::now();
            ok(&mut client, "session.attach", json!({"sessionId": session})).await?;
            line["attachMs"] = json!(millis(start));
            let start = Instant::now();
            ok(
                &mut client,
                "session.history",
                json!({"sessionId": session, "branchId": "main", "after": 0, "limit": 256}),
            )
            .await?;
            line["historyMs"] = json!(millis(start));
        }
        "detach" => {
            let session = args.next().ok_or("expected the session id")?;
            let start = Instant::now();
            ok(&mut client, "session.detach", json!({"sessionId": session})).await?;
            line["detachMs"] = json!(millis(start));
        }
        "stop" => {
            let start = Instant::now();
            ok(&mut client, "daemon.shutdown", json!({})).await?;
            line["stopMs"] = json!(millis(start));
        }
        other => return Err(format!("unknown mode {other}").into()),
    }
    println!("{line}");
    Ok(())
}
