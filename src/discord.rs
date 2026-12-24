use serde_json::{json, Value};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;

static READY_USER_ID: OnceLock<Mutex<Option<String>>> = OnceLock::new();

pub fn user_id() -> Option<String> {
    READY_USER_ID
        .get()
        .and_then(|m| m.lock().ok().and_then(|v| v.clone()))
}

#[cfg(windows)]
type Stream = tokio::net::windows::named_pipe::NamedPipeClient;
#[cfg(unix)]
type Stream = tokio::net::UnixStream;

fn frame(op: u32, body: &Value) -> Vec<u8> {
    let payload = serde_json::to_vec(body).unwrap();
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&op.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
    out
}

async fn read_frame<R: AsyncReadExt + Unpin>(r: &mut R) -> std::io::Result<Value> {
    let mut header = [0u8; 8];
    r.read_exact(&mut header).await?;
    let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
    if len > 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await?;
    serde_json::from_slice(&body)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[cfg(windows)]
async fn open_pipe() -> Option<Stream> {
    for i in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{i}");
        if let Ok(pipe) = tokio::net::windows::named_pipe::ClientOptions::new().open(path) {
            return Some(pipe);
        }
    }
    None
}

#[cfg(unix)]
async fn open_pipe() -> Option<Stream> {
    let mut dirs = Vec::new();
    for key in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"] {
        if let Ok(v) = std::env::var(key) {
            if !v.is_empty() {
                dirs.push(v);
            }
        }
    }
    dirs.push("/tmp".to_string());
    for dir in dirs {
        for i in 0..10 {
            let path = format!("{}/discord-ipc-{}", dir.trim_end_matches('/'), i);
            if let Ok(stream) = tokio::net::UnixStream::connect(&path).await {
                return Some(stream);
            }
        }
    }
    None
}

struct Connection {
    rd: tokio::io::ReadHalf<Stream>,
    wr: tokio::io::WriteHalf<Stream>,
}

async fn connect(app_id: &str) -> Result<Connection, String> {
    let pipe = open_pipe().await.ok_or("Discord IPC pipe not found")?;
    let (mut rd, mut wr) = tokio::io::split(pipe);
    let hs = frame(
        OP_HANDSHAKE,
        &json!({ "v": 1, "client_id": app_id }),
    );
    tokio::time::timeout(Duration::from_secs(5), wr.write_all(&hs))
        .await
        .map_err(|_| "handshake write timed out".to_string())?
        .map_err(|e| e.to_string())?;
    let ready = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut rd))
        .await
        .map_err(|_| "handshake timed out".to_string())?
        .map_err(|e| e.to_string())?;
    if ready.get("evt").and_then(|v| v.as_str()) == Some("READY") {
        if let Some(id) = ready
            .pointer("/data/user/id")
            .and_then(|v| v.as_str())
            .filter(|id| !id.is_empty())
        {
            let slot = READY_USER_ID.get_or_init(|| Mutex::new(None));
            if let Ok(mut current) = slot.lock() {
                *current = Some(id.to_string());
            }
        }
        Ok(Connection { rd, wr })
    } else {
        Err(format!("handshake failed: {}", ready))
    }
}

async fn write_activity(wr: &mut tokio::io::WriteHalf<Stream>, nonce: u64, activity: &Value) -> Result<(), String> {
    let msg = json!({
        "cmd": "SET_ACTIVITY",
        "args": { "pid": std::process::id(), "activity": activity },
        "nonce": nonce.to_string()
    });
    let data = frame(OP_FRAME, &msg);
    tokio::time::timeout(Duration::from_secs(5), wr.write_all(&data))
        .await
        .map_err(|_| "write timed out".to_string())?
        .map_err(|e| e.to_string())
}

pub async fn run(
    app_id: String,
    mut rx: mpsc::UnboundedReceiver<Value>,
    latest: Arc<Mutex<Value>>,
) {
    let mut nonce: u64 = 0;
    let mut announced = false;
    loop {
        let mut conn = match connect(&app_id).await {
            Ok(c) => c,
            Err(e) => {
                if !announced {
                    log(&format!("[rpc] unavailable: {}", e));
                    announced = true;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
        };
        announced = false;
        log("[rpc] connected");
        nonce += 1;
        let initial = latest.lock().unwrap().clone();
        if write_activity(&mut conn.wr, nonce, &initial).await.is_err() {
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        }
        let mut rd = conn.rd;
        let mut wr = conn.wr;
        let reader = tokio::spawn(async move {
            loop {
                match read_frame(&mut rd).await {
                    Ok(v) => {
                        if v.get("evt").and_then(|e| e.as_str()) == Some("ERROR") {
                            if let Some(msg) = v
                                .get("data")
                                .and_then(|d| d.get("message"))
                                .and_then(|m| m.as_str())
                            {
                                log(&format!("[rpc] error: {}", msg));
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        let mut reader = reader;
        loop {
            let mut activity = tokio::select! {
                msg = rx.recv() => {
                    let Some(activity) = msg else {
                        reader.abort();
                        return;
                    };
                    activity
                }
                _ = &mut reader => break,
            };
            while let Ok(newer) = rx.try_recv() {
                activity = newer;
            }
            nonce += 1;
            if let Err(e) = write_activity(&mut wr, nonce, &activity).await {
                log(&format!("[rpc] write failed: {}", e));
                break;
            }
        }
        reader.abort();
        log("[rpc] disconnected, reconnecting");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

pub fn log(msg: &str) {
    println!("{}", msg);
}
