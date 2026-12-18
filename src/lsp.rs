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
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use url::Url;

fn frame(input: &mut impl BufRead) -> Result<Value> {
    let mut len = None;
    loop {
        let mut s = String::new();
        ensure!(input.read_line(&mut s)? > 0, "server closed stdout");
        if s.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = s.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = Some(v.trim().parse::<usize>()?)
        }
    }
    let n = len.context("missing Content-Length")?;
    ensure!(n <= 64 * 1024 * 1024, "oversize LSP response");
    let mut bytes = vec![0; n];
    input.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub struct Server {
    pub client: Option<std::fs::File>,
    child: Child,
    input: Sender<Value>,
    output: Receiver<Result<Value>>,
    deadline: Instant,
    cancel: Arc<AtomicBool>,
    id: u64,
    pub caps: Value,
    pub root: Url,
    ready: bool,
}
impl Drop for Server {
    fn drop(&mut self) {
        // The child owns a new process group. Never signal the caller's group.
        let group = -(self.child.id() as i32);
        // SAFETY: kill only takes integer arguments. The child is still unreaped.
        unsafe {
            libc::kill(group, libc::SIGKILL);
        }
        let _ = self.child.wait();
    }
}
impl Server {
    pub fn start(
        cmd: &[String],
        root: &Path,
        rust: bool,
        seconds: u64,
        client: Option<std::fs::File>,
    ) -> Result<Self> {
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
        let program = cmd.first().context("empty server command")?;
        let mut child = Command::new(program)
            .args(&cmd[1..])
            .current_dir(root)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("start {program}"))?;
        let (input, rx) = mpsc::channel::<Value>();
        let (tx, output) = mpsc::channel();
        let mut stdin = child.stdin.take().context("stdin")?;
        let mut stdout = BufReader::new(child.stdout.take().context("stdout")?);
        let mut s = Self {
            client,
            child,
            input,
            output,
            deadline: Instant::now() + Duration::from_secs(seconds),
            cancel,
            id: 0,
            caps: Value::Null,
            root: Url::from_directory_path(root).map_err(|_| anyhow::anyhow!("invalid root"))?,
            ready: !rust,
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
        thread::spawn(move || {
            loop {
                let msg = frame(&mut stdout);
                let stop = msg.is_err();
                if tx.send(msg).is_err() || stop {
                    break;
                }
            }
        });
        let options = if rust {
            json!({"checkOnSave":false,"cargo":{"buildScripts":{"enable":false}},"procMacro":{"enable":false}})
        } else {
            Value::Null
        };
        let init = s.call(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": s.root.as_str(),
                "workspaceFolders": [{"uri":s.root.as_str(),"name":"project"}],
                "initializationOptions": options,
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
        while !s.ready {
            s.receive()?;
        }
        Ok(s)
    }
    pub fn notify(&self, m: &str, p: Value) -> Result<()> {
        self.send(json!({"method":m,"params":p}))
    }
    fn send(&self, mut msg: Value) -> Result<()> {
        msg["jsonrpc"] = json!("2.0");
        self.input.send(msg).context("server disconnected")
    }
    pub fn reset_deadline(&mut self, seconds: u64) {
        self.deadline = Instant::now() + Duration::from_secs(seconds)
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn check(&self) -> Result<()> {
        if let Some(client) = &self.client {
            ensure!(crate::session::locked(client)?, "client disconnected");
        }
        ensure!(!self.cancel.load(Ordering::Relaxed), "cancelled");
        if Instant::now() >= self.deadline {
            bail!(if self.ready {
                "timeout"
            } else {
                "timeout: indexing incomplete"
            })
        }
        Ok(())
    }
    pub fn indexing(&self) -> bool {
        !self.ready
    }
    fn receive(&mut self) -> Result<Option<Value>> {
        loop {
            self.check()?;
            let msg = match self.output.recv_timeout(Duration::from_millis(40)) {
                Ok(v) => v?,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => bail!("server disconnected"),
            };
            let Some(method) = msg["method"].as_str() else {
                return Ok(Some(msg));
            };
            if method == "experimental/serverStatus" {
                self.ready = msg["params"]["quiescent"] == true;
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
                self.send(reply)?;
            }
            return Ok(None);
        }
    }
    pub fn call(&mut self, m: &str, p: Value) -> Result<Value> {
        self.id += 1;
        self.send(json!({"id":self.id,"method":m,"params":p}))?;
        loop {
            if let Some(msg) = self.receive()?
                && msg["id"] == self.id
            {
                if msg["error"]["code"] == -32601 {
                    bail!("unsupported {m}")
                }
                ensure!(msg["error"].is_null(), "{m}: {}", msg["error"]);
                return Ok(msg["result"].clone());
            }
        }
    }
}
