//! Cooperative background work. Return to the foreground queue between targets.
use super::*;

pub(super) struct Plan {
    args: Args,
    pending: Option<Vec<String>>,
    next: Instant,
}
impl Plan {
    pub fn new(mut args: Args) -> Self {
        args.mode = Mode::Impact;
        args.enrich = false;
        args.timeout = args.timeout.min(2);
        let pending = (!args.targets.is_empty()).then(|| {
            std::mem::take(&mut args.targets)
                .into_iter()
                .rev()
                .collect()
        });
        Self {
            args,
            pending,
            next: Instant::now(),
        }
    }
    pub fn step(&mut self, setup: &Setup, stamp: &workspace::Stamp, project: &mut Project) -> bool {
        if Instant::now() < self.next {
            return true;
        }
        self.next = Instant::now() + Duration::from_millis(250);
        self.try_step(setup, stamp, project)
            .inspect_err(|e| logging::error("enrichment", e))
            .unwrap_or(false)
    }
    fn try_step(
        &mut self,
        setup: &Setup,
        stamp: &workspace::Stamp,
        project: &mut Project,
    ) -> Result<bool> {
        let Some(base) = self.args.root.as_deref() else {
            return Ok(false);
        };
        let Ok(index) = Index::current(base) else {
            return Ok(true);
        };
        if self.pending.is_none() {
            let graph = index.graph()?;
            let mut ranked = Vec::new();
            for (id, f) in graph.definitions() {
                let path = &graph.files[id.0].path;
                if f.test
                    || language(path) != Some(setup.lang.as_str())
                    || !base.join(path).starts_with(&setup.root)
                {
                    continue;
                }
                let uncertain = graph.candidates(id).any(|(_, c)| c.to.is_none())
                    || graph.indirect_files(&f.name).next().is_some();
                if uncertain || index.unresolved_registration(&f.name) {
                    ranked.push((std::cmp::Reverse(graph.incoming(id).count()), f.label()));
                }
            }
            ranked.sort_unstable();
            self.pending = Some(ranked.into_iter().take(8).map(|(_, n)| n).rev().collect());
        }
        let Some(target) = self.pending.as_mut().and_then(Vec::pop) else {
            return Ok(false);
        };
        let ws = (setup.root.clone(), setup.lang.clone());
        if workspace::choose(base, &target, &self.args, Some(&index)).ok() != Some(ws.clone())
            || query::indexed(&index, base, &ws, &target, &self.args, None).is_some()
        {
            return Ok(true);
        }
        drop(index);
        self.args.targets = vec![target.clone()];
        let Some(store) =
            query::confirmed::Trees::open(base, &ws, &self.args, &setup.cmd, &self.args.targets)
        else {
            return Ok(true);
        };
        if store.read(&target).is_some() {
            return Ok(true);
        }
        let explicit = workspace::explicit_files(base, &self.args.targets);
        if workspace::stamp(&setup.root, &explicit, &setup.lang)? != *stamp {
            return Ok(false);
        }
        project.server.reset_deadline(self.args.timeout);
        let report = project.batch(&self.args);
        store.publish(base, &setup.root, &setup.cmd, &self.args.targets, &report);
        Ok(report.errors.is_empty())
    }
}
