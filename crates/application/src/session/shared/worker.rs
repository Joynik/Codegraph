use super::*;

struct Slot {
    setup: Setup,
    monitor: Monitor,
    cache: Option<(workspace::Stamp, Project)>,
    _owner: File,
    queue: SessionDir,
    used: Instant,
    plan: Option<enrich::Plan>,
    partial: bool,
}

impl Slot {
    fn open(
        base: &Path,
        args: &Args,
        (root, lang): &workspace::Workspace,
        refresh: &query::semantic::Refresh,
    ) -> Result<Self> {
        let mut selected = args.clone();
        selected.lang = Some(lang.into());
        let cmd = Config::load(base, args.config.as_deref())?.command(lang, root)?;
        let setup = service(root, lang, &cmd);
        let dir = endpoint(&setup)?;
        let lock = File::open(&dir)?;
        if crate::profiles::policy(lang).shared_owner && locked(&lock)? {
            let marker = dir.join("watch-request");
            // The private worker releases its server between jobs. A crashed
            // watcher leaves no live lock that could evict the next worker.
            let request = tempfile::NamedTempFile::new_in(&dir)?;
            request.as_file().lock()?;
            let _request = request.persist(&marker)?;
            let deadline = Instant::now() + Duration::from_secs(args.timeout);
            while locked(&lock)? && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            fs::remove_file(marker)?;
        }
        lock.try_lock()?;
        let mut monitor = Monitor::new(&selected, &setup).context("unsupported server")?;
        let mut stamp = workspace::stamp(root, &[], lang)?;
        let mut p = Project::start(root, lang, &cmd, args, None)?;
        stamp.record_initial_lock(root, lang)?;
        let warm = refresh
            .warm(&mut p, &stamp, &selected)
            .inspect_err(|e| logging::error("semantic_index", e));
        let partial = warm.is_err();
        monitor.inputs = warm.ok().flatten();
        Ok(Self {
            setup,
            monitor,
            cache: Some((stamp, p)),
            _owner: lock,
            queue: SessionDir(dir),
            used: Instant::now(),
            plan: args.enrich.then(|| enrich::Plan::new(selected)),
            partial,
        })
    }
    fn idle_at(&self, now: Instant, idle: Duration) -> bool {
        self.cache.is_some() && now.saturating_duration_since(self.used) >= idle
    }

    fn step(&mut self, now: Instant, idle: Duration) -> Result<bool> {
        let active = self.cache.is_some();
        if let Some(job) = next_job(&self.queue.0)? {
            if handle_job(&self.setup, &mut self.cache, &job)?.is_some() {
                self.used = Instant::now();
            }
        } else if self.idle_at(now, idle) {
            self.cache.take();
        } else if self.used.elapsed() >= Duration::from_millis(150)
            && let Some(plan) = &mut self.plan
            && let Some((stamp, p)) = &mut self.cache
            && !plan.step(&self.setup, stamp, p)
        {
            self.plan = None;
        }
        if self.cache.as_ref().is_none_or(|(_, p)| !p.server.reusable) {
            self.cache.take();
            self.plan = None;
        }
        Ok(active != self.cache.is_some())
    }
}

impl State {
    fn server_timeout(&self, args: &Args, lang: &str) -> Duration {
        Duration::from_secs(
            self.idle_timeout
                .get(lang)
                .copied()
                .unwrap_or_else(|| args.server_idle(lang)),
        )
    }
}

fn live(dir: &Path, id: &str, lease: &Lease) -> bool {
    if let Some(pid) = lease.pid {
        // SAFETY: signal zero only tests existence. No PID from a file receives a signal.
        return pid > 0 && unsafe { libc::kill(pid, 0) } == 0;
    }
    let Some(timeout) = lease.seconds else {
        return false;
    };
    path(dir, id)
        .metadata()
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().unwrap_or_default() < Duration::from_secs(timeout))
}

pub fn serve() -> Result<()> {
    let mut args: Args = Deserialize::deserialize(&mut serde_json::Deserializer::from_reader(
        std::io::stdin().lock(),
    ))?;
    let base = args.root.clone().context("missing project")?;
    let owner = watch_file(&base, "watch-owner")?;
    owner.try_lock()?;
    let dir = Index::session_dir(&base)?;
    let stop = signals()?;
    let cancel_dir = dir.clone();
    let signal = stop.clone();
    let next_check = std::cell::Cell::new(Instant::now());
    let ended = std::cell::Cell::new(false);
    crate::native::watch_stop(move || {
        if Instant::now() >= next_check.get() {
            next_check.set(Instant::now() + Duration::from_millis(100));
            ended.set(!cancel_dir.is_dir() || clients(&cancel_dir).is_ok_and(|v| v.is_empty()));
        }
        signal.load(Ordering::Relaxed) || ended.get()
    });
    logging::configure(&base, args.config.as_deref(), args.operation);
    args.lang = None;
    let mut graph_cache = graph::Cache::open(&base)
        .inspect_err(|e| logging::error("graph_cache_open", e))
        .ok();
    let mut changes = indexer::Changes::new(&base);
    println!("ready");
    std::io::stdout().flush()?;
    let mut slots = BTreeMap::<workspace::Workspace, Slot>::new();
    let mut state = State {
        pid: std::process::id(),
        ..State::default()
    };
    let mut first = true;
    let mut retry = None;
    let mut failures = 0;
    let mut next = Instant::now();
    let mut idle = None;
    let mut final_checks = BTreeMap::new();
    let mut native_scope = None;
    let mut native_watch = crate::native::Watch::default();
    loop {
        if !dir.is_dir() {
            break;
        }
        let mut dirty = false;
        let mut warm = Vec::new();
        let mut expiring = false;
        if Instant::now() >= next {
            next = Instant::now() + Duration::from_millis(100);
            let gate = gate(&base)?;
            let mut current = BTreeMap::new();
            let checked = std::mem::take(&mut final_checks);
            for (id, lease) in clients(&dir)? {
                if stop.load(Ordering::Relaxed) {
                    fs::remove_file(path(&dir, &id))?;
                    continue;
                }
                if !live(&dir, &id, &lease) {
                    // Give each idle registration one last scan outside the gate.
                    // Only a matching refresh or fresh client activity renews it.
                    if lease.kind != "idle" || checked.get(&id) == Some(&lease.token) {
                        fs::remove_file(path(&dir, &id))?;
                        continue;
                    }
                    final_checks.insert(id.clone(), lease.token);
                    expiring = true;
                }
                current.insert(id, lease);
            }
            if current.is_empty() {
                drop(slots);
                let _ = fs::remove_file(dir.join("session-state"));
                drop(owner);
                drop(gate);
                return Ok(());
            }
            for (id, lease) in &current {
                if state
                    .clients
                    .get(id)
                    .is_none_or(|old| old.token != lease.token)
                {
                    warm.extend(lease.languages.iter().cloned());
                    dirty = true;
                }
            }
            dirty |= state.clients.len() != current.len();
            if dirty {
                // Keep a language available until every active lease permits expiry.
                idle = current
                    .values()
                    .filter(|lease| lease.kind == "idle")
                    .filter_map(|lease| lease.seconds)
                    .filter(|seconds| *seconds > 0)
                    .min()
                    .map(Duration::from_secs);
                state.idle_timeout.clear();
                for lease in current.values() {
                    for (lang, &seconds) in &lease.idle_timeout {
                        let limit = state.idle_timeout.entry(lang.clone()).or_default();
                        *limit = (*limit).max(seconds);
                    }
                }
            }
            state.clients = current;
        }
        // Server timeouts run every tick, while leases are checked less often.
        // Use one instant so a server cannot expire between the scan and step.
        let tick = Instant::now();
        #[cfg(feature = "dart-native")]
        native_watch.expire(tick);
        expiring |= idle.is_some()
            && slots
                .iter()
                .any(|((_, lang), slot)| slot.idle_at(tick, state.server_timeout(&args, lang)));
        let retry_due = retry.is_some_and(|t| tick >= t);
        let dart_only = codegraph::native::active("dart")
            && state
                .clients
                .values()
                .all(|client| client.languages.len() == 1 && client.languages[0] == "dart");
        let due = changes.ready(&base, &args, idle, expiring, dart_only) || retry_due;
        if first || dirty || due {
            let mut wanted: Vec<_> = state
                .clients
                .values()
                .flat_map(|c| c.languages.iter().cloned())
                .collect();
            let options = match settings::options(&base, args.config.as_deref()) {
                Ok(options) => options,
                Err(e) if first => return Err(e),
                Err(e) => {
                    // An editor may temporarily leave invalid settings. Keep the lease
                    // and monitor alive, but stop servers until their policy is known.
                    if !state.failed || dirty || !slots.is_empty() {
                        logging::error("watch_settings", &e);
                        drop(native_scope.take());
                        native_watch = Default::default();
                        if let Some(cache) = &mut graph_cache {
                            cache.clear();
                        }
                        slots.clear();
                        state.servers.clear();
                        state.errors.clear();
                        state.workspace_errors.clear();
                        state.workspace_count = 0;
                        state.degraded.clear();
                        state.failed = true;
                        state.partial = true;
                        state.revision += 1;
                        state.updated = 0;
                        save(&dir, &dir.join("session-state"), &state)?;
                    }
                    retry = Some(Instant::now() + Duration::from_millis(500));
                    thread::sleep(Duration::from_millis(25));
                    continue;
                }
            };
            let policy_changed = args.policies != options.policies;
            if policy_changed {
                slots.retain(|(_, lang), _| args.policies.get(lang) == options.policies.get(lang));
                failures = 0;
            }
            args.policies.clone_from(&options.policies);
            drop(native_scope.take());
            native_scope = Some(native_watch.select(&base, &args, &options));
            wanted.retain(|lang| args.live(lang));
            wanted.sort();
            wanted.dedup();
            slots.retain(|(_, lang), slot| {
                wanted.contains(lang) && (slot.cache.is_some() || !warm.contains(lang))
            });
            let was_failed = state.failed;
            let mut refreshed = std::collections::BTreeSet::new();
            let (changed, skipped) =
                match Index::refresh_tracking(&base, false, false, Some(&mut refreshed)) {
                    Ok(n) => {
                        state.failed = false;
                        n
                    }
                    Err(e) => {
                        logging::error("index_refresh", &e);
                        state.failed = true;
                        if first {
                            return Err(e);
                        }
                        (None, 0)
                    }
                };
            if (changed.is_some() || policy_changed || state.failed)
                && let Some(cache) = &mut graph_cache
            {
                cache.clear();
            }
            let mut discovery = args.clone();
            if wanted.len() == 1 {
                discovery.lang = Some(wanted[0].clone());
            }
            if args.parent_workspace {
                discovery.root = None;
            }
            let roots = if wanted.is_empty() {
                Vec::new()
            } else {
                workspace::for_servers(&base, &discovery)?
            };
            slots.retain(|ws, _| roots.contains(ws));
            let new: Vec<_> = roots
                .iter()
                .filter(|ws| wanted.contains(&ws.1) && !slots.contains_key(*ws))
                .collect();
            let refresh = query::semantic::Refresh::default();
            let results = parallel(&new, |ws| Slot::open(&base, &args, ws, &refresh));
            state.errors.clear();
            state.workspace_errors.clear();
            for (ws, result) in new.into_iter().zip(results) {
                match result {
                    Ok(slot) => {
                        slots.insert(ws.clone(), slot);
                    }
                    Err(e) => {
                        logging::error("warmup", &e);
                        state
                            .workspace_errors
                            .entry(ws.1.clone())
                            .or_default()
                            .insert(ws.0.clone(), format!("{e:#}"));
                    }
                }
            }
            // Live servers renew only on successful semantic refresh.
            refreshed.retain(|lang| !state.failed && !args.live(lang));
            for ((root, lang), slot) in &mut slots {
                // A failed first publication still has the current syntax generation.
                if retry_due && slot.partial {
                    slot.monitor.generation = None;
                }
                slot.monitor.next = Instant::now();
                match slot.monitor.update(&slot.setup, &mut slot.cache, &refresh) {
                    Ok(true) => {
                        slot.used = Instant::now();
                        slot.partial = false;
                        refreshed.insert(lang.clone());
                    }
                    Err(e) => {
                        logging::error("semantic_refresh", &e);
                        if slot.cache.is_none() {
                            state
                                .workspace_errors
                                .entry(lang.clone())
                                .or_default()
                                .insert(root.clone(), format!("{e:#}"));
                        }
                        slot.partial = true;
                    }
                    Ok(false) => {}
                }
            }
            if first {
                for slot in slots.values_mut() {
                    slot.used = Instant::now();
                }
            }
            if first || changed.is_some() || !refreshed.is_empty() {
                renew_clients(&dir, &state, first, &refreshed);
            }
            let mut degraded: Vec<_> = slots
                .iter()
                .filter(|(_, slot)| slot.partial)
                .map(|((_, lang), _)| lang.clone())
                .collect();
            for (lang, errors) in &state.workspace_errors {
                if slots
                    .keys()
                    .any(|(root, l)| l == lang && !errors.contains_key(root))
                {
                    degraded.push(lang.clone());
                } else if let Some(error) = errors.values().next() {
                    state.errors.insert(lang.clone(), error.clone());
                }
            }
            for (lang, mode) in &args.policies {
                if *mode == analysis::Policy::Native && !codegraph::native::active(lang) {
                    degraded.push(lang.clone());
                }
            }
            degraded.sort();
            degraded.dedup();
            let partial = skipped > 0 || !degraded.is_empty() || !state.errors.is_empty();
            let published = first
                || policy_changed
                || state.workspace_count != slots.len()
                || changed.is_some()
                || !refreshed.is_empty()
                || degraded != state.degraded
                || partial != state.partial
                || state.failed != was_failed;
            dirty |= published;
            state.workspace_count = slots.len();
            state.degraded = degraded;
            state.partial = partial;
            // Unrelated watch events must not spend or postpone pending retries.
            retry = if !state.failed && !partial {
                failures = 0;
                None
            } else if retry.is_some() && !retry_due {
                retry
            } else if failures < 2 {
                failures += 1;
                Some(Instant::now() + Duration::from_millis(300 * failures))
            } else {
                None
            };
            if published {
                state.revision += 1;
                state.updated = changed.unwrap_or_default();
            }
            first = false;
        }
        if !state.failed
            && let Some(cache) = &mut graph_cache
            && let Err(e) = cache.step(&base)
        {
            logging::error("graph_cache_request", &e);
        }
        for ((_, lang), slot) in &mut slots {
            dirty |= slot.step(tick, state.server_timeout(&args, lang))?;
        }
        if dirty {
            state.servers.clear();
            for ((_, lang), slot) in &slots {
                let status = state
                    .servers
                    .entry(lang.clone())
                    .or_insert_with(|| "idle".into());
                if slot.cache.is_some() {
                    *status = "ready".into();
                }
            }
            save(&dir, &dir.join("session-state"), &state)?;
        }
        thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

fn renew_clients(
    dir: &Path,
    state: &State,
    first: bool,
    refreshed: &std::collections::BTreeSet<String>,
) {
    for (id, lease) in &state.clients {
        let active = lease.languages.is_empty()
            || lease
                .languages
                .iter()
                .any(|lang| refreshed.contains(lang.as_str()));
        if lease.seconds.is_some() && (first || (lease.kind == "idle" && active)) {
            touch_client(dir, id);
        }
    }
}

#[test]
fn indexing_activity_renews_idle_clients_only() {
    let d = tempfile::tempdir().unwrap();
    let mut state = State::default();
    for kind in ["idle", "hook"] {
        let client = Lease {
            kind: kind.into(),
            pid: None,
            seconds: Some(3),
            languages: vec![],
            idle_timeout: Default::default(),
            token: 1,
        };
        let file = path(d.path(), kind);
        save(d.path(), &file, &client).unwrap();
        File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        state.clients.insert(kind.into(), client);
    }
    renew_clients(d.path(), &state, false, &Default::default());
    assert!(live(d.path(), "idle", &state.clients["idle"]));
    assert!(!live(d.path(), "hook", &state.clients["hook"]));
}
