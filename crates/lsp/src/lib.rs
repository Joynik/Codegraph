use std::fs::{File, TryLockError};
mod process;
mod transport;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use transport::frame;
use url::Url;

#[derive(Debug)]
pub enum Failure {
    Disconnected(&'static str),
    Cancelled,
    Timeout(bool),
}
impl Failure {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Disconnected(_) => "disconnect",
            Self::Cancelled => "cancelled",
            Self::Timeout(_) => "timeout",
        }
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Disconnected(reason) => reason,
            Self::Cancelled => "cancelled",
            Self::Timeout(false) => "timeout",
            Self::Timeout(true) => "timeout: indexing incomplete",
        })
    }
}
impl std::error::Error for Failure {}
#[derive(Debug)]
pub struct RpcError(Option<i64>);
impl RpcError {
    pub fn kind(&self) -> &'static str {
        match self.0 {
            Some(-32800) => "request_cancelled",
            Some(-32801) => "content_modified",
            Some(-32802) => "server_cancelled",
            Some(-32603) => "internal_error",
            Some(-32601) => "unsupported_method",
            _ => "rpc_error",
        }
    }
}
impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.kind())?;
        if let Some(code) = self.0 {
            write!(f, " ({code})")?;
        }
        Ok(())
    }
}
impl std::error::Error for RpcError {}

pub struct Server {
    pub client: Option<std::fs::File>,
    child: Child,
    profile: Profile,
    _ty_cache: Option<tempfile::TempDir>,
    pub reusable: bool,
    input: SyncSender<Value>,
    output: Receiver<Result<Value>>,
    deadline: Instant,
    language: &'static str,
    pub request_limit: Option<Duration>,
    cancel: Arc<AtomicBool>,
    id: u64,
    pub caps: Value,
    pub root: Url,
    ready: Arc<AtomicBool>,
}
impl Server {
    pub fn start(
        cmd: &[String],
        root: &Path,
        language: &str,
        deadline: Instant,
        profile: Profile,
        client: Option<std::fs::File>,
    ) -> Result<Self> {
        let root = profile.mapping.as_ref().map_or(root, |p| p.root());

        let language = match language {
            "rust" => "rust",
            "typescript" => "typescript",
            "python" => "python",
            "swift" => "swift",
            "html" => "html",
            "css" => "css",
            "dart" => "dart",
            _ => "unknown",
        };
        // Signal handlers belong to the process, including across workspace restarts.
        static CANCEL: std::sync::LazyLock<std::io::Result<Arc<AtomicBool>>> =
            std::sync::LazyLock::new(|| {
                let flag = Arc::new(AtomicBool::new(false));
                for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                    signal_hook::flag::register(signal, Arc::clone(&flag))?;
                }
                Ok(flag)
            });
        let cancel = Arc::clone(
            CANCEL
                .as_ref()
                .map_err(|e| anyhow::anyhow!("install signal handlers: {e}"))?,
        );
        let (mut child, ty_cache) = process::spawn(cmd, root, language)?;
        let (input, rx) = mpsc::sync_channel::<Value>(4);
        let (tx, output) = mpsc::sync_channel(1);
        let mut stdin = child.stdin.take().context("stdin")?;
        let mut stdout = BufReader::new(child.stdout.take().context("stdout")?);
        let wait = profile.wait;
        let mut s = Self {
            language,
            client,
            child,
            _ty_cache: ty_cache,
            reusable: false,
            input,
            output,
            request_limit: None,
            deadline,
            cancel,
            id: 0,
            caps: Value::Null,
            root: Url::from_directory_path(root).map_err(|_| anyhow::anyhow!("invalid root"))?,
            profile,
            ready: Arc::new(AtomicBool::new(!wait)),
        };
        thread::spawn(move || {
            for msg in rx {
                let body = msg.to_string();
                if write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body)
                    .and_then(|_| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        // Only responses enter the bounded queue. Service server requests even
        // between queries, and coalesce readiness into the latest state.
        let ready = Arc::clone(&s.ready);
        let replies = s.input.clone();
        thread::spawn(move || {
            loop {
                let msg = match frame(&mut stdout) {
                    Ok(msg) => msg,
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        break;
                    }
                };
                let Some(method) = msg["method"].as_str() else {
                    if tx.send(Ok(msg)).is_err() {
                        break;
                    }
                    continue;
                };
                if method == "experimental/serverStatus" {
                    ready.store(msg["params"]["quiescent"] == true, Ordering::Release);
                }
                if !msg["id"].is_null() {
                    let response = match method {
                        "workspace/configuration" => {
                            json!({"result":vec![Value::Null;msg["params"]["items"].as_array().map_or(0,Vec::len)]})
                        }
                        "window/workDoneProgress/create"
                        | "client/registerCapability"
                        | "client/unregisterCapability" => json!({"result":null}),
                        _ => json!({"error":{"code":-32601,"message":"unsupported client method"}}),
                    };
                    let mut reply = response;
                    reply["id"] = msg["id"].clone();
                    reply["jsonrpc"] = json!("2.0");
                    if replies.send(reply).is_err() {
                        break;
                    }
                }
            }
        });
        let init = s.call(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": s.root.as_str(),
                "workspaceFolders": [{"uri":s.root.as_str(),"name":"project"}],
                "initializationOptions": s.profile.options,
                "capabilities": {
                    "experimental":{"serverStatusNotification":true},
                    "window":{"workDoneProgress":true},
                    "general":{"positionEncodings":["utf-16"]},
                    "textDocument":{
                        "callHierarchy":{},
                        "documentSymbol":{"hierarchicalDocumentSymbolSupport":true}
                    }
                }
            }),
        )?;
        s.caps = init["capabilities"].clone();
        ensure!(
            s.caps["positionEncoding"].as_str().unwrap_or("utf-16") == "utf-16",
            "unsupported position encoding"
        );
        s.notify("initialized", json!({}))?;
        let waiting = Instant::now();
        while s.indexing() {
            if s.receive()
                .inspect_err(|e| {
                    s.log_rpc("workspaceReady", waiting, s.deadline, s.deadline, 1, e)
                })?
                .is_some()
            {
                bail!("unexpected response during initialization");
            }
        }
        s.reusable = true;
        Ok(s)
    }
    pub fn notify(&self, m: &str, p: Value) -> Result<()> {
        self.send(json!({"method":m,"params":p}))
    }
    fn send(&self, mut msg: Value) -> Result<()> {
        if let Some(package) = &self.profile.mapping {
            package.outgoing(&mut msg);
        }
        msg["jsonrpc"] = json!("2.0");
        loop {
            self.check()?;
            match self.input.try_send(msg) {
                Ok(()) => return Ok(()),
                Err(mpsc::TrySendError::Full(pending)) => {
                    msg = pending;
                    thread::sleep(Duration::from_millis(1));
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    bail!(Failure::Disconnected("server disconnected"))
                }
            }
        }
    }
    pub fn reset_deadline(&mut self, seconds: u64) {
        self.deadline = Instant::now() + Duration::from_secs(seconds)
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn check(&self) -> Result<()> {
        if let Some(client) = &self.client {
            ensure!(
                locked(client)?,
                Failure::Disconnected("client disconnected")
            );
        }
        ensure!(!self.cancel.load(Ordering::Relaxed), Failure::Cancelled);
        if Instant::now() >= self.deadline {
            bail!(Failure::Timeout(self.indexing()));
        }
        Ok(())
    }
    pub fn indexing(&self) -> bool {
        !self.ready.load(Ordering::Acquire)
    }
    fn receive(&mut self) -> Result<Option<Value>> {
        self.check()?;
        match self.output.recv_timeout(Duration::from_millis(10)) {
            Ok(msg) => msg.map(Some),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(_) => bail!(Failure::Disconnected("server disconnected")),
        }
    }
    fn log_rpc(
        &self,
        method: &'static str,
        start: Instant,
        deadline: Instant,
        overall: Instant,
        attempt: u8,
        e: &anyhow::Error,
    ) {
        (self.profile.log)(
            Rpc {
                method,
                language: self.language,
                request_id: self.id,
                attempt,
                rpc_code: e.downcast_ref::<RpcError>().and_then(|r| r.0),
                indexing: self.indexing(),
                elapsed_ms: start.elapsed().as_millis(),
                limit_ms: deadline.saturating_duration_since(start).as_millis(),
                remaining_ms: overall
                    .saturating_duration_since(Instant::now())
                    .as_millis(),
            },
            e,
        );
    }
    pub fn sync_swift_index(&mut self) -> Result<()> {
        // Older servers can still return partial results without this extension.
        match self.call("workspace/synchronize", json!({"index": true})) {
            Ok(_) => Ok(()),
            Err(e) if matches!(e.downcast_ref::<RpcError>(), Some(RpcError(Some(-32601)))) => {
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
    pub fn call(&mut self, m: &'static str, p: Value) -> Result<Value> {
        let start = Instant::now();
        let overall = self.deadline;
        if let Some(limit) = self.request_limit {
            self.deadline = overall.min(start + limit);
        }
        // Only repeat read-only lookups explicitly invalidated by the server.
        // Each attempt shares the original request and project deadlines.
        let retryable = matches!(
            m,
            "textDocument/references"
                | "textDocument/definition"
                | "textDocument/documentSymbol"
                | "textDocument/prepareCallHierarchy"
                | "callHierarchy/incomingCalls"
                | "callHierarchy/outgoingCalls"
        );
        let mut attempt = 1;
        let result = loop {
            let reply = self.exchange(m, &p);
            let Err(e) = &reply else { break reply };
            self.log_rpc(m, start, self.deadline, overall, attempt, e);
            let delay = Duration::from_millis(30 * attempt as u64);
            if !retryable
                || attempt >= 3
                || !matches!(
                    e.downcast_ref::<RpcError>().and_then(|r| r.0),
                    Some(-32801 | -32802)
                )
                || Instant::now() + delay >= self.deadline
                || self.cancelled()
            {
                break reply;
            }
            thread::sleep(delay);
            if let Err(e) = self.check() {
                break Err(e);
            }
            attempt += 1;
        };
        let expired = Instant::now() >= self.deadline;
        self.deadline = overall;
        if let Err(error) = &result
            && (expired || self.cancelled() || !error.is::<RpcError>())
        {
            self.reusable = false;
            // A cancellation must never block behind a stalled server.
            let _ = self.input.try_send(
                json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":self.id}}),
            );
        }
        result.with_context(|| format!("LSP {m}"))
    }
    fn exchange(&mut self, m: &str, p: &Value) -> Result<Value> {
        self.id += 1;
        let mut request = json!({"id":self.id,"method":m});
        if !p.is_null() {
            request["params"] = p.clone();
        }
        self.send(request)?;
        loop {
            if let Some(mut msg) = self.receive()?
                && msg["id"] == self.id
            {
                ensure!(
                    msg["error"].is_null(),
                    RpcError(msg["error"]["code"].as_i64())
                );
                if let Some(package) = &self.profile.mapping {
                    package.incoming(&mut msg);
                }
                return Ok(msg
                    .get_mut("result")
                    .map(Value::take)
                    .unwrap_or(Value::Null));
            }
        }
    }
}

#[test]
fn reject_unbounded_response_headers() {
    let frame_bytes = format!("X: {}\r\nContent-Length: 2\r\n\r\n{{}}", "a".repeat(65536));
    assert!(frame(&mut frame_bytes.as_bytes()).is_err());
}

// Probe a separately opened descriptor. The OS releases the lock even after a forced exit.
pub fn locked(file: &File) -> Result<bool> {
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(e.into()),
        Ok(()) => {
            file.unlock()?;
            Ok(false)
        }
    }
}
#[derive(serde::Serialize)]
pub struct Rpc {
    pub language: &'static str,
    pub method: &'static str,
    pub elapsed_ms: u128,
    pub limit_ms: u128,
    pub remaining_ms: u128,
    pub request_id: u64,
    pub rpc_code: Option<i64>,
    pub attempt: u8,
    pub indexing: bool,
}

/// Optional remapping between project and generated workspace URIs.
pub trait Mapping: Send + Sync {
    fn root(&self) -> &Path;
    fn outgoing(&self, message: &mut Value);
    fn incoming(&self, message: &mut Value);
}
pub struct Profile {
    pub wait: bool,
    pub options: Value,
    pub mapping: Option<Box<dyn Mapping>>,
    pub log: fn(Rpc, &anyhow::Error),
}
