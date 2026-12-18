//! Query diagnostics are opt-in and independent of redacted error logs.
use super::*;
use std::{
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    time::{SystemTime, UNIX_EPOCH},
};

const DAY_LIMIT: u64 = 8 * 1024 * 1024;
pub struct Entry {
    base: PathBuf,
    start: Instant,
    include_response: bool,
    retention_days: u64,
    pub data: Value,
}
impl Entry {
    pub fn begin(base: &Path, args: &Args, opts: &settings::Options) -> Option<Self> {
        if args.safe {
            if !matches!(
                args.mode,
                Mode::Impact | Mode::Callers | Mode::Callees | Mode::Ipc | Mode::Relations
            ) {
                return None;
            }
            return Some(Self {
                base: base.into(),
                start: Instant::now(),
                include_response: false,
                retention_days: settings::safe_journal_days(base)?,
                data: json!({
                    "version": env!("CARGO_PKG_VERSION"), "command": args.mode.to_possible_value()?.get_name(),
                    "safe": true, "index": "memory", "agent": args.agent, "effects": args.effects,
                    "task_success": null, "assessment": "failed"
                }),
            });
        }
        if !opts.journal
            || matches!(
                args.mode,
                Mode::Index
                    | Mode::Init
                    | Mode::Start
                    | Mode::Stop
                    | Mode::Status
                    | Mode::Doctor
                    | Mode::Skill
            )
        {
            return None;
        }
        let mode = args.mode.to_possible_value()?;
        let targets: Vec<_> = args
            .targets
            .iter()
            .map(|s| {
                if let Some((path, l, c)) = position(s) {
                    format!(
                        "{}:{l}:{c}",
                        path.strip_prefix(base)
                            .ok()
                            .or_else(|| path.is_relative().then_some(path))
                            .or_else(|| path.file_name().map(Path::new))
                            .unwrap_or(Path::new("file"))
                            .display()
                    )
                } else {
                    s.clone()
                }
            })
            .collect();
        let session = std::env::var_os("CODEGRAPH_SESSION")
            .filter(|id| !id.is_empty())
            .map(|id| format!("{:016x}", xxhash_rust::xxh3::xxh3_64(id.as_encoded_bytes())));
        Some(Self {
            base: base.into(),
            start: Instant::now(),
            include_response: opts.include_responses,
            retention_days: opts.retention_days.map_or(7, |n| n.get()),
            data: json!({
                "session_hash":session,"pid":std::process::id(),"version":env!("CARGO_PKG_VERSION"),"command":mode.get_name(),"targets":targets,
                "safe":false,"operation_id":args.operation,"agent":args.agent,"effects":args.effects,"compact":args.compact,"json":args.json,
                "lang":args.lang,"depth":args.depth,"max_tokens":args.max_tokens,"max_results":args.max_results,
                "context":args.context,"tests":args.tests,"include_possible":args.include_possible,
                "task_success":null,"assessment":"failed"
            }),
        })
    }
    pub fn phase(&mut self, name: &str, start: Instant) {
        self.data[name] = json!(start.elapsed().as_micros());
    }
    pub fn response(&mut self, rendered: &str) {
        self.data["response_bytes"] = json!(rendered.len());
        if self.include_response {
            if rendered.len() <= 256 * 1024 {
                self.data["response"] = json!(rendered);
            } else {
                self.data["response_omitted"] = json!("over_256_KiB");
            }
        }
    }
    pub fn finish(mut self, result: &Result<bool>) -> Result<()> {
        self.phase("elapsed_us", self.start);
        self.data["exit_code"] = json!(match result {
            Ok(true) => 0,
            Ok(false) => 2,
            Err(_) => 1,
        });
        if let Err(err) = result {
            self.data["reason"] = json!(logging::kind(err));
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
        self.data["timestamp_ms"] = json!(now.as_millis());
        let day = now.as_secs() / 86400;
        let state = if self.data["safe"] == true {
            let path = self.base.join(".codegraph");
            settings::private_dir(&path)?;
            path
        } else {
            settings::state(&self.base)?
        };
        let dir = state.join("journal");
        settings::private_dir(&dir)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&dir)?;
        lock.try_lock()?;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(n) = name.to_str().and_then(|s| {
                s.strip_prefix("queries-")?
                    .strip_suffix(".jsonl")?
                    .parse::<u64>()
                    .ok()
            }) && day.saturating_sub(n) >= self.retention_days
                && entry.file_type()?.is_file()
            {
                fs::remove_file(entry.path())?;
            }
        }
        let mut file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(format!("queries-{day}.jsonl")))?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.uid() == lock.metadata()?.uid()
                && meta.mode() & 0o077 == 0
                && meta.nlink() == 1,
            "unsafe journal file"
        );
        let mut line = serde_json::to_vec(&self.data)?;
        line.push(b'\n');
        ensure!(
            meta.len().saturating_add(line.len() as u64) <= DAY_LIMIT,
            "journal full"
        );
        file.write_all(&line)?;
        Ok(())
    }
}
