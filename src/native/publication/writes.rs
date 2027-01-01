//! Propagate concrete global paths through the lowered reference arguments.
use super::{Path, Plan, Signal, Write};
use crate::ir::{BufferOp, FieldId, Hir, Origin, Type};
use crate::native::low::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
enum Target {
    Global(Path),
    Data(Path),
}

impl Target {
    fn path(&self) -> &Path {
        match self {
            Self::Global(path) | Self::Data(path) => path,
        }
    }

    fn index<'a>(
        &self,
        global: &'a [&[(&Path, Signal)]],
        data: &'a [&[(&Path, Signal)]],
    ) -> &'a [(&'a Path, Signal)] {
        let index = self.path().global.index();
        match self {
            Self::Global(_) => global[index],
            Self::Data(_) => data[index],
        }
    }
}

impl Plan {
    pub(super) fn bind_writes(
        &mut self,
        hir: &Hir,
        module: &Module<'_>,
        by_global: &[Vec<(&Path, Signal)>],
        by_data: &[Vec<(&Path, Signal)>],
    ) {
        let by_global: Vec<_> = by_global.iter().map(Vec::as_slice).collect();
        let by_data: Vec<_> = by_data.iter().map(Vec::as_slice).collect();
        let persistent: BTreeSet<_> = hir.persist.fields.iter().map(|f| f.id.index()).collect();
        let world: BTreeSet<_> = hir
            .persist
            .world
            .iter()
            .map(|f| f.component.index())
            .collect();
        let pairs: BTreeSet<_> = hir.persist.relations.iter().map(|r| r.0).collect();
        let classify = |target: Target| {
            (world.contains(&target.path().global.index())
                || pairs.contains(&target.path().global.index())
                || persistent.contains(&target.path().global.index())
                || target
                    .index(&by_global, &by_data)
                    .iter()
                    .any(|(path, _)| path.overlaps(&target.path().fields)))
            .then_some(target)
        };
        let data = |local: crate::ir::LocalId, fields: Vec<FieldId>| {
            let local = &hir.locals[local.index()];
            match (local.origin, local.ty) {
                (Origin::Query(..) | Origin::Presence(_), Type::Record(global)) => {
                    classify(Target::Data(Path { global, fields }))
                }
                _ => None,
            }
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
                       route: Option<Target>,
                       routes: &mut [BTreeSet<Option<Target>>],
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
                        Address::Global(global) => {
                            classify(Target::Global(Path { global, fields }))
                        }
                        Address::Local(local)
                            if matches!(hir.locals[local.index()].origin, Origin::Parameter(_)) =>
                        {
                            edges[local.index()].push((param, fields));
                            continue;
                        }
                        Address::Local(local) => data(local, fields),
                        Address::Field(..) | Address::Index(..) => unreachable!(),
                    };
                    enqueue(param, route, &mut routes, &mut pending);
                }
            }
        }
        let extend = |route: &Target, fields: &[FieldId]| {
            let mut route = route.clone();
            let path = match &mut route {
                Target::Global(path) | Target::Data(path) => path,
            };
            path.fields.extend(fields);
            classify(route)
        };
        while let Some((from, route)) = pending.pop_front() {
            for (to, fields) in &edges[from] {
                let target = route.as_ref().and_then(|path| extend(path, fields));
                enqueue(*to, target, &mut routes, &mut pending);
            }
        }
        for step in &module.steps {
            let place = match step.op {
                Op::Store(place, _) => place,
                Op::Buffer { base, op, .. } if op.writes() && op != BufferOp::Reserve => base,
                _ => continue,
            };
            let (base, fields) = root(module, place);
            let mut signals = BTreeMap::<Signal, (bool, Vec<Path>)>::new();
            let mut add = |target: Target| {
                if let Target::Data(path) = &target
                    && pairs.contains(&path.global.index())
                {
                    self.persist_pair_writes
                        .insert(place.0, path.global.index());
                }
                if world.contains(&target.path().global.index()) {
                    self.persist_writes
                        .entry(place.0)
                        .or_default()
                        .insert(usize::MAX);
                }
                if persistent.contains(&target.path().global.index()) {
                    let path = target.path();
                    self.persist_writes
                        .entry(place.0)
                        .or_default()
                        .extend(hir.persist.parts(path.global, &path.fields));
                }
                for &(path, signal) in target.index(&by_global, &by_data) {
                    if path.overlaps(&target.path().fields) {
                        let (data, addresses) = signals.entry(signal).or_default();
                        match &target {
                            Target::Global(path) if addresses.last() != Some(path) => {
                                addresses.push(path.clone());
                            }
                            Target::Data(_) => *data = true,
                            _ => {}
                        }
                    }
                }
            };
            let total = match base {
                Address::Global(global) => {
                    if let Some(path) = classify(Target::Global(Path { global, fields })) {
                        add(path);
                    }
                    1
                }
                Address::Local(local) => {
                    if let Some(path) = data(local, fields.clone()) {
                        add(path);
                    }
                    let candidates = &routes[local.index()];
                    for route in candidates.iter().flatten() {
                        if let Some(target) = extend(route, &fields) {
                            add(target);
                        }
                    }
                    candidates.len()
                }
                Address::Field(..) | Address::Index(..) => unreachable!(),
            };
            if !signals.is_empty() {
                let writes = signals
                    .into_iter()
                    .map(|(signal, (data, mut compare))| {
                        if data || compare.len() == total {
                            compare.clear();
                        }
                        Write {
                            signal,
                            compare,
                            data,
                        }
                    })
                    .collect();
                self.writes.insert(place.0, writes);
            }
        }
    }
}
pub(in crate::native) fn root(module: &Module<'_>, mut place: PlaceId) -> (Address, Vec<FieldId>) {
    let mut fields = Vec::new();
    loop {
        match module.places[place.0].address {
            Address::Field(base, field) => {
                fields.push(field);
                place = base;
            }
            // A write to any element writes the array.
            Address::Index(base, _) => {
                fields.clear();
                place = base;
            }
            address => {
                fields.reverse();
                return (address, fields);
            }
        }
    }
}
