//! Where the handles of a closed-world program come from: the tables that
//! first held the entities that a value can name.
use super::{EntitySource, World, entity_source};
use crate::ir::{
    Constant, ConstantId, Flow, Hir, Operation, Origin, Place, StaticKey, Type, ValueId,
};
use crate::syntax::ast::{DeclId, Unary};
use std::collections::{BTreeMap, BTreeSet};

/// A variable or a field that stores handles. A field stands for the ones of
/// all the values of its type.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Store {
    Local(usize),
    Global(usize),
    Field(usize),
}

#[derive(Clone, Copy)]
enum Input {
    Value(ValueId),
    Constant(ConstantId),
}

/// Every value that the program stores, by the place that receives it.
pub(in crate::native) struct Sources {
    inputs: BTreeMap<Store, Vec<Input>>,
    /// Places also written by the runtime or through a reference.
    open: BTreeSet<Store>,
}

impl Sources {
    pub fn collect(hir: &Hir) -> Self {
        let mut out = Self {
            inputs: BTreeMap::new(),
            open: BTreeSet::new(),
        };
        out.records(hir);
        out.values(hir);
        out.flows(hir);
        out.runtime(hir);
        out
    }

    fn put(&mut self, hir: &Hir, store: Store, input: Input) {
        if holds(hir, store) {
            self.inputs.entry(store).or_default().push(input);
        }
    }

    fn records(&mut self, hir: &Hir) {
        let literals = hir.values.iter().filter_map(|value| match value.operation {
            Operation::Literal(ref constant) => Some(constant),
            _ => None,
        });
        for constant in hir.constants.iter().chain(literals) {
            let Constant::Record { owner, fields } = constant else {
                continue;
            };
            let members = hir.declarations[owner.index()].fields.clone();
            for (field, at) in members.zip(fields.clone()) {
                let value = hir.constant_fields[at as usize];
                self.put(hir, Store::Field(field as usize), Input::Constant(value));
            }
        }
        for &(field, value) in &hir.record_fields {
            self.put(hir, Store::Field(field.index()), Input::Value(value));
        }
    }

    fn values(&mut self, hir: &Hir) {
        for value in &hir.values {
            match value.operation {
                Operation::Call(function, ref args) => {
                    let parameters = hir.declarations[function.index()].parameters.clone();
                    for (parameter, arg) in parameters.zip(args.clone()) {
                        let arg = hir.operands[arg as usize];
                        self.put(hir, Store::Local(parameter as usize), Input::Value(arg));
                    }
                }
                Operation::Unary(Unary::BorrowMut, target) => {
                    self.open.extend(store(hir, target));
                }
                _ => {}
            }
        }
    }

    fn flows(&mut self, hir: &Hir) {
        // An assignment through another name can reach any place.
        let mut hidden = false;
        for flow in &hir.flows {
            match flow.kind {
                Flow::Bind(local, value, _) => {
                    self.put(hir, Store::Local(local.index()), Input::Value(value));
                }
                Flow::Assign { target, value, .. } => match store(hir, target) {
                    Some(Store::Local(local))
                        if !matches!(
                            hir.locals[local].place,
                            Place::Addressable { alias: false, .. }
                        ) =>
                    {
                        hidden |= holds(hir, Store::Local(local));
                    }
                    Some(at) => self.put(hir, at, Input::Value(value)),
                    None => hidden |= handles(hir, hir.values[target.index()].ty),
                },
                Flow::Emit(event, ref values, _) => {
                    let fields = hir.declarations[event.index()].fields.clone();
                    for (field, at) in fields.zip(values.clone()) {
                        let value = hir.operands[at as usize];
                        self.put(hir, Store::Field(field as usize), Input::Value(value));
                    }
                }
                _ => {}
            }
        }
        if hidden {
            self.open.extend((0..hir.fields.len()).map(Store::Field));
            self.open.extend((0..hir.locals.len()).map(Store::Local));
            self.open
                .extend((0..hir.declarations.len()).map(Store::Global));
        }
    }

    /// The runtime fills the types of the engine, the events of membership, the
    /// saved components, and the values that change between repeated entities.
    fn runtime(&mut self, hir: &Hir) {
        let saved = !hir.persist.world.is_empty();
        for (index, field) in hir.fields.iter().enumerate() {
            if saved || hir.library_names.contains_key(&field.owner.index()) {
                self.open.insert(Store::Field(index));
            }
        }
        for event in hir.membership_events.values().flatten().flatten() {
            self.open_fields(hir, *event);
        }
        for varying in hir.instances.iter().flat_map(|set| &set.varying) {
            let (StaticKey::Component(id) | StaticKey::Pair(id, _)) =
                hir.initial_entries[varying.entry as usize].key;
            self.open_fields(hir, id);
        }
    }

    fn open_fields(&mut self, hir: &Hir, owner: DeclId) {
        for field in hir.declarations[owner.index()].fields.clone() {
            self.open.insert(Store::Field(field as usize));
            let mut ty = hir.fields[field as usize].ty;
            while let Type::Array(id) = ty {
                ty = hir.arrays[id.index()].element;
            }
            if let Type::Record(id) = ty {
                self.open_fields(hir, id);
            }
        }
    }

    /// The tables that first held the entities that `value` can name, or `None`
    /// when they are unknown. `spawned` gives the table of a spawn.
    pub fn tables(
        &self,
        hir: &Hir,
        world: &World,
        bindings: &[Option<ValueId>],
        spawned: impl Fn(ValueId) -> Option<usize>,
        value: ValueId,
    ) -> Option<BTreeSet<usize>> {
        let mut tables = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut pending = vec![Input::Value(value)];
        while let Some(input) = pending.pop() {
            let value = match input {
                Input::Constant(id) => {
                    constant(hir, world, &hir.constants[id.index()], &mut tables)?;
                    continue;
                }
                Input::Value(value) => value,
            };
            if hir.values[value.index()].ty == Type::Entity {
                match entity_source(hir, bindings, value) {
                    EntitySource::Static(entity) => {
                        tables.insert(world.locations[entity.index()]?.table);
                        continue;
                    }
                    EntitySource::Row(local) => {
                        let Origin::Query(query, _) = hir.locals[local.index()].origin else {
                            return None;
                        };
                        tables.extend(world.matches(hir, query));
                        continue;
                    }
                    EntitySource::Spawn(value) => {
                        tables.insert(spawned(value)?);
                        continue;
                    }
                    EntitySource::Dynamic => {}
                }
            }
            match hir.values[value.index()].operation {
                Operation::Literal(ref literal) => constant(hir, world, literal, &mut tables)?,
                Operation::Array(ref items) => pending.extend(
                    items
                        .clone()
                        .map(|at| Input::Value(hir.operands[at as usize])),
                ),
                Operation::Repeat(item) => pending.push(Input::Value(item)),
                Operation::Default(field) => {
                    pending.push(Input::Constant(hir.fields[field.index()].prepared?));
                }
                Operation::Local(_)
                | Operation::Global(_)
                | Operation::Field(..)
                | Operation::Index { .. } => {
                    let at = store(hir, value)?;
                    if self.open.contains(&at) || !holds(hir, at) {
                        return None;
                    }
                    if !seen.insert(at) {
                        continue;
                    }
                    match at {
                        Store::Local(local) => {
                            // Only a binding or a call gives a value to the others.
                            if !matches!(
                                (hir.locals[local].origin, hir.locals[local].place),
                                (
                                    Origin::Owned | Origin::Parameter(_),
                                    Place::Addressable { alias: false, .. }
                                )
                            ) {
                                return None;
                            }
                            pending.extend(self.inputs.get(&at)?);
                        }
                        Store::Global(global) => {
                            pending.push(Input::Constant(hir.declarations[global].initial_value?));
                            pending.extend(self.inputs.get(&at).into_iter().flatten());
                        }
                        // Nothing makes a value of the type: no entity is named.
                        Store::Field(_) => {
                            pending.extend(self.inputs.get(&at).into_iter().flatten());
                        }
                    }
                }
                _ => return None,
            }
        }
        Some(tables)
    }
}

/// The variable or the field that a place is, or is an element of.
fn store(hir: &Hir, mut place: ValueId) -> Option<Store> {
    loop {
        return match hir.values[place.index()].operation {
            Operation::Index { base, .. } => {
                place = base;
                continue;
            }
            Operation::Local(local) => Some(Store::Local(local.index())),
            Operation::Global(global) => Some(Store::Global(global.index())),
            Operation::Field(_, field) => Some(Store::Field(field.index())),
            _ => None,
        };
    }
}

/// Whether a type is a handle or an array of them.
fn handles(hir: &Hir, mut ty: Type) -> bool {
    while let Type::Array(id) = ty {
        ty = hir.arrays[id.index()].element;
    }
    ty == Type::Entity
}

fn holds(hir: &Hir, store: Store) -> bool {
    match store {
        Store::Local(local) => handles(hir, hir.locals[local].ty),
        Store::Global(global) => hir.declarations[global]
            .result
            .is_some_and(|ty| handles(hir, ty)),
        Store::Field(field) => handles(hir, hir.fields[field].ty),
    }
}

fn constant(
    hir: &Hir,
    world: &World,
    value: &Constant,
    tables: &mut BTreeSet<usize>,
) -> Option<()> {
    match value {
        Constant::Entity(entity) => {
            tables.insert(world.locations[entity.index()]?.table);
        }
        Constant::Array { items, .. } => {
            for at in items.clone() {
                let item = hir.constant_fields[at as usize];
                constant(hir, world, &hir.constants[item.index()], tables)?;
            }
        }
        _ => return None,
    }
    Some(())
}
