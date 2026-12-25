//! A watcher can serve a validated, read-only graph without launching a server.
//! The requester still owns freshness checks, routing and final rendering.
use super::*;

fn address_for(base: &Path) -> Setup {
    service(base, "graph-cache-v1", &["codegraph".to_owned()])
}

fn supported(args: &Args) -> bool {
    !args.safe
        && !args.no_index
        && !args.effects
        && args.rust_native.is_none()
        && args.idle != Some(0)
        && matches!(args.mode, Mode::Callers | Mode::Callees | Mode::Impact)
        && args.targets.len() == 1
        && position(&args.targets[0]).is_some()
}

pub(crate) fn cached(
    index: &Index,
    base: &Path,
    ws: &workspace::Workspace,
    args: &Args,
) -> Option<query::Report> {
    if !supported(args)
        || args.live(&ws.1)
        || args.saved(&ws.1)
        || !index.watch_cacheable()
        || index.stale_native()
    {
        return None;
    }
    let setup = address_for(base);
    if !running(&setup) {
        return None;
    }
    let expected = index.publication();
    let (reply, _) = exchange(&setup, &(expected, ws, args), Duration::from_secs(1)).ok()?;
    let batch = reply.ok()?;
    if Index::generation(base).ok()? != expected {
        return None;
    }
    if args.timings {
        eprintln!(
            "codegraph graph_cache={} query_ms={:.3}",
            if batch.reused { "reused" } else { "loaded" },
            batch.query_ms
        );
    }
    Some(batch.report)
}

pub(super) struct Cache {
    _owner: File,
    queue: SessionDir,
    data: Option<(Index, Instant)>,
}

impl Cache {
    pub(super) fn open(base: &Path) -> Result<Self> {
        let path = endpoint(&address_for(base))?;
        let file = File::open(&path)?;
        file.try_lock()?;
        Ok(Self {
            _owner: file,
            queue: SessionDir(path),
            data: None,
        })
    }

    pub(super) fn clear(&mut self) {
        self.data = None;
    }

    pub(super) fn step(&mut self, base: &Path) -> Result<()> {
        if self
            .data
            .as_ref()
            .is_some_and(|(_, used)| used.elapsed() >= Duration::from_secs(60))
        {
            self.clear();
        }
        let Some(job) = next_job(&self.queue.0)? else {
            return Ok(());
        };
        let result = self.reply(base, &job);
        if result.is_err() {
            discard_job(&job);
        }
        result
    }

    fn reply(&mut self, base: &Path, job: &Path) -> Result<()> {
        let client = File::open(job.join("client.lock"))?;
        if !locked(&client)? {
            discard_job(job);
            return Ok(());
        }
        let file = job.join("request");
        let (expected, ws, args): (codegraph::Generation, workspace::Workspace, Args) =
            read(&file)?;
        fs::rename(file, job.join("claimed"))?;
        let start = Instant::now();
        let response: Reply = self
            .answer(base, expected, &ws, &args)
            .map(|(report, reused)| Batch {
                report,
                reused,
                startup_ms: 0.,
                query_ms: start.elapsed().as_secs_f64() * 1000.,
            })
            .ok_or_else(|| "graph unavailable".into());
        if locked(&client)? {
            let pending = job.join("output");
            fs::write(&pending, serde_json::to_vec(&response)?)?;
            fs::rename(pending, job.join("reply"))?;
        }
        Ok(())
    }

    fn answer(
        &mut self,
        base: &Path,
        expected: codegraph::Generation,
        ws: &workspace::Workspace,
        args: &Args,
    ) -> Option<(query::Report, bool)> {
        if !supported(args)
            || !(1..=2000).contains(&args.max_results)
            || !(1..=16).contains(&args.depth)
            || args.live(&ws.1)
            || args.saved(&ws.1)
            || Index::generation(base).ok()? != expected
        {
            return None;
        }
        let reused = self
            .data
            .as_ref()
            .is_some_and(|(i, _)| i.publication() == expected);
        if !reused {
            self.clear();
            let mut index = Index::current(base)
                .inspect_err(|e| logging::error("graph_cache_load", e))
                .ok()?;
            if index.publication() != expected || !index.watch_cacheable() {
                return None;
            }
            index
                .prepare_watch_cache()
                .inspect_err(|e| logging::error("graph_cache_decode", e))
                .ok()?;
            self.data = Some((index, Instant::now()));
        }
        let (index, used) = self.data.as_mut()?;
        *used = Instant::now();
        let target = &args.targets[0];
        let report = query::indexed(index, base, ws, target, args, None).unwrap_or_else(|| {
            let mut report = query::Report::default();
            report.recover(index, base, ws, target, args);
            report.errors.push(format!(
                "{target}: static analysis incomplete, LSP disabled"
            ));
            report
        });
        Some((report, reused))
    }
}
