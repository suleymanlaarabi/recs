//! Propagate concrete global paths through the lowered reference arguments.
use super::{Path, Plan, Signal, Write};
use crate::ir::FieldId;
use crate::native::low::*;
use crate::syntax::ast::DeclId;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

impl Plan {
    pub(super) fn bind_writes(&mut self, module: &Module<'_>, by_global: &[Vec<(&Path, Signal)>]) {
        // Only exact paths overlapping a watched global can carry a notification.
        // Collapse disjoint arguments to one entry, including locals and world rows.
        let classify = |global: DeclId, fields: Vec<FieldId>| {
            by_global[global.index()]
                .iter()
                .any(|(path, _)| path.overlaps(&fields))
                .then_some(Path { global, fields })
        };
        let mut borrows = vec![None; module.temps.len()];
        for step in &module.steps {
            if let Op::Borrow(out, place, _) = step.op {
                borrows[out.0] = Some(place);
            }
        }
        let mut routes = vec![BTreeSet::new(); module.local_types.len()];
        let mut edges = vec![Vec::new(); routes.len()];
        let mut pending = VecDeque::new();
        let enqueue = |param: usize,
                       route: Option<Path>,
                       routes: &mut [BTreeSet<Option<Path>>],
                       pending: &mut VecDeque<_>| {
            if routes[param].insert(route.clone()) {
                pending.push_back((param, route));
            }
        };
        for step in &module.steps {
            if let Op::Call(_, callee, ref args, _) = step.op {
                let function = module.functions[callee.index()].as_ref().unwrap();
                for (param, &arg) in function.parameters.clone().zip(&module.args[args.clone()]) {
                    let param = param as usize;
                    if module.storage[param] != Storage::Exclusive {
                        continue;
                    }
                    let place = borrows[arg.0].expect("exclusive argument");
                    let (base, fields) = root(module, place);
                    let route = match base {
                        Address::Global(global) => classify(global, fields),
                        Address::Local(local)
                            if module.storage[local.index()] == Storage::Exclusive =>
                        {
                            edges[local.index()].push((param, fields));
                            continue;
                        }
                        _ => None,
                    };
                    enqueue(param, route, &mut routes, &mut pending);
                }
            }
        }
        let extend = |route: &Path, fields: &[FieldId]| {
            let mut path = route.fields.clone();
            path.extend(fields);
            classify(route.global, path)
        };
        while let Some((from, route)) = pending.pop_front() {
            for (to, fields) in &edges[from] {
                let target = route.as_ref().and_then(|path| extend(path, fields));
                enqueue(*to, target, &mut routes, &mut pending);
            }
        }
        for step in &module.steps {
            let Op::Store(place, _) = step.op else {
                continue;
            };
            let (base, fields) = root(module, place);
            let mut signals = BTreeMap::<Signal, Vec<Path>>::new();
            let mut add = |target: Path| {
                for &(path, signal) in &by_global[target.global.index()] {
                    if path.overlaps(&target.fields) {
                        let addresses = signals.entry(signal).or_default();
                        if addresses.last() != Some(&target) {
                            addresses.push(target.clone());
                        }
                    }
                }
            };
            let total = match base {
                Address::Global(global) => {
                    if let Some(path) = classify(global, fields) {
                        add(path);
                    }
                    1
                }
                Address::Local(local) => {
                    let candidates = &routes[local.index()];
                    for route in candidates.iter().flatten() {
                        if let Some(target) = extend(route, &fields) {
                            add(target);
                        }
                    }
                    candidates.len()
                }
                Address::Field(..) => unreachable!(),
            };
            if !signals.is_empty() {
                let writes = signals
                    .into_iter()
                    .map(|(signal, mut compare)| {
                        if compare.len() == total {
                            compare.clear();
                        }
                        Write { signal, compare }
                    })
                    .collect();
                self.writes.insert(place.0, writes);
            }
        }
    }
}
fn root(module: &Module<'_>, mut place: PlaceId) -> (Address, Vec<FieldId>) {
    let mut fields = Vec::new();
    loop {
        match module.places[place.0].address {
            Address::Field(base, field) => {
                fields.push(field);
                place = base;
            }
            address => {
                fields.reverse();
                return (address, fields);
            }
        }
    }
}
