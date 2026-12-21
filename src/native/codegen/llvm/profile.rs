//! Emit diagnostics at host boundaries without splitting compiled kernels.
use super::{Gen, cg::*};
use crate::ir::{Hir, Phase};
use crate::native::diagnostics::declaration;
use crate::syntax::ast::DeclId;
use std::collections::HashMap;

pub(in crate::native::codegen) const ABI: &[u8] = b"profile-v3";

pub(super) struct Plan<'a> {
    hir: &'a Hir,
    pub(super) caller: Option<DeclId>,
    indices: HashMap<Series, u32>,
}

impl<'a> Plan<'a> {
    pub fn new(hir: &'a Hir) -> Self {
        Self {
            hir,
            caller: None,
            indices: HashMap::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Series {
    Startup,
    Shutdown,
    Frame,
    Phase(Option<DeclId>),
    Step(DeclId),
    Cadence(DeclId),
    Work(DeclId),
    Function(DeclId, crate::source::Span, Option<DeclId>),
    Fused(DeclId, DeclId),
    Publication(DeclId),
}

impl Gen<'_> {
    pub(super) fn profile_declarations(&mut self) {
        if self.profile.is_none() {
            return;
        }
        self.func("recs_profile_init", VOID, &[], 0);
        self.runtime("recs_profile_bind", VOID, &[PVOID, PVOID, PVOID, U32]);
        self.runtime("recs_profile_begin", VOID, &[U32]);
        self.runtime("recs_profile_end", VOID, &[]);
        self.runtime("recs_profile_next_frame", VOID, &[]);
        self.runtime("recs_profile_shutdown", VOID, &[]);
        self.runtime("recs_profile_write", I32, &[]);
        self.runtime("recs_profile_add", VOID, &[U32, U64]);
        self.runtime("recs_profile_query_counts", VOID, &[U64, U64, U64]);
    }

    pub(super) fn profile_storage(&mut self) {
        let Some(profile) = &self.profile else { return };
        let mut labels = vec![String::new(); profile.indices.len()];
        for (&series, &index) in &profile.indices {
            let at = |id| declaration(self.source, profile.hir, id);
            let name = match series {
                Series::Startup => r#""kind":"phase","name":"Startup""#.into(),
                Series::Shutdown => r#""kind":"phase","name":"Shutdown""#.into(),
                Series::Frame => r#""kind":"frame""#.into(),
                Series::Phase(None) => r#""kind":"phase","name":"Update""#.into(),
                Series::Phase(Some(id)) => format!(r#""kind":"phase","source":{}"#, at(id)),
                Series::Step(id) => format!(r#""kind":"step","source":{}"#, at(id)),
                Series::Cadence(id) => format!(r#""kind":"cadence_step","source":{}"#, at(id)),
                Series::Function(id, span, caller) => {
                    let caller = caller.map_or_else(|| "null".into(), at);
                    let site = crate::native::diagnostics::site(self.source, span);
                    format!(
                        r#""kind":"function","source":{},"call_site":{{{site}}},"caller":{caller}"#,
                        at(id)
                    )
                }
                Series::Work(id) => format!(r#""kind":"invocation","source":{}"#, at(id)),
                Series::Publication(id) => format!(r#""kind":"publication","source":{}"#, at(id)),
                Series::Fused(first, second) => format!(
                    r#""kind":"invocation","kernel":"recs_fused_{}","systems":[{},{}]"#,
                    first.index(),
                    at(first),
                    at(second)
                ),
            };
            labels[index as usize] = name;
        }
        self.define("recs_profile_init", &[], |g| {
            let len = labels.len() as u64;
            let mut labels: Vec<_> = labels.iter().map(|label| g.cstr(label).v).collect();
            let init = g.const_array(PCHAR, &mut labels);
            let array = g.array(PCHAR, len);
            let labels = g.global("recs_profile_labels", array, Some(init));
            g.constant(labels);
            // 4 lifecycle stages, 2 clocks, 5 scalars and 256 histogram buckets.
            let series = g.array(U64, 4 * 2 * (5 + 256) * len);
            let counts = g.global("recs_profile_series", series, None);
            let labels = g.addr(labels);
            let labels = g.cast(labels, PVOID);
            let counts = g.addr(counts);
            let counts = g.cast(counts, PVOID);
            let metric_counts = g.array(U64, 4 * METRICS * len);
            let metrics = g.global("recs_profile_metrics", metric_counts, None);
            let metrics = g.addr(metrics);
            let metrics = g.cast(metrics, PVOID);
            g.call("recs_profile_bind", &[labels, counts, metrics, g.u32(len)]);
        });
    }

    pub(super) fn profile_call(&mut self, name: &str) {
        if self.profile.is_some() {
            self.call(name, &[]);
        }
    }

    pub(super) fn profile_begin(&mut self, series: Series) {
        if let Some(profile) = &mut self.profile {
            let next = profile.indices.len() as u32;
            let index = *profile.indices.entry(series).or_insert(next);
            self.call("recs_profile_begin", &[self.u32(index.into())]);
        }
    }

    pub(super) fn profile_end(&mut self) {
        self.profile_call("recs_profile_end");
    }

    pub(super) fn profile_work(&mut self, id: DeclId, run: impl FnOnce(&mut Self)) {
        self.profile_begin(Series::Work(id));
        run(self);
        self.profile_end();
    }

    pub(super) fn profile_phase_begin(&mut self, phase: Phase) {
        self.profile_begin(match phase {
            Phase::Startup => Series::Startup,
            Phase::Shutdown => Series::Shutdown,
            Phase::Update => Series::Phase(None),
            Phase::Custom(id) => Series::Phase(Some(id)),
        });
    }

    pub(super) fn profile_query_row(&mut self, counter: &str) {
        if self.profile_function {
            let count = self.var(counter);
            self.inc(count);
        }
    }

    pub(super) fn profile_count_scan(&mut self, rows: V) {
        if self.profile_function {
            for name in [CANDIDATES, YIELDED] {
                let count = self.var(name);
                let total = self.add(self.load(count), rows);
                self.store(count, total);
            }
        }
    }

    pub(super) fn profile_flush_function(&mut self) {
        let args = LOCAL_COUNTERS.map(|name| self.get(name));
        self.call("recs_profile_query_counts", &args);
    }

    pub(super) fn profile_add(&mut self, metric: u32, count: V) {
        if self.profile.is_some() {
            self.call("recs_profile_add", &[self.u32(metric.into()), count]);
        }
    }
}

pub(super) const COMMANDS: u32 = 0;
pub(super) const EVENT_DELIVERIES: u32 = 1;
pub(super) const PUBLISHED_EVENTS: u32 = 2;
pub(super) const MIGRATIONS: u32 = 3;
pub(super) const CHANGES: u32 = 4;
pub(super) const GROWTH: u32 = 8;
pub(super) const GROWTH_BYTES: u32 = 9;
pub(super) const GROWTH_STATIC_COPY: u32 = 10;
const METRICS: u64 = 11;

pub(super) const CANDIDATES: &str = "profile_candidates";
pub(super) const YIELDED: &str = "profile_yielded";
pub(super) const POINT_PROBES: &str = "profile_point_probes";
pub(super) const LOCAL_COUNTERS: [&str; 3] = [CANDIDATES, YIELDED, POINT_PROBES];
