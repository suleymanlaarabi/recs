//! Build the shapes that `mesh` declarations describe.
use super::super::values::property_distance;
use super::*;
use crate::geometry::{self, Custom, Failure, Fault, Grid, Matrix, Part, Section, Shape, V3};
use crate::ir::Constant;
use crate::semantic::{Data, Expect, NoConstant, SceneConstants};
use crate::syntax::engine::{MESH_PARTS as PARTS, PART_PROPERTIES as PLACEMENT};

const MAX_STEPS: u64 = 8_000_000;
const MAX_NESTING: usize = 48;

#[derive(Default)]
pub(super) struct Meshes {
    /// Results by mesh and arguments. A failed mesh was reported.
    built: HashMap<(Symbol, Vec<ExprId>), Option<Rc<Custom>>>,
    /// The meshes of the program, in the order of their numbers.
    placed: Vec<Rc<Custom>>,
    /// Meshes under construction, from the outermost.
    building: Vec<Name>,
    /// Globals that stand for `u` and `v` in a surface.
    axes: Option<[Name; 2]>,
    /// The global that stands for the index of a list.
    index: Option<Name>,
    full: bool,
    deep: bool,
    /// Declared names that a constant can read.
    constant: std::collections::HashSet<Symbol>,
}

/// Where a part comes from.
struct Origin {
    span: Span,
    /// Spans of its points or faces, when they are written one by one.
    elements: Vec<Span>,
    /// The part of the mesh itself that contains it.
    root: usize,
}

#[derive(Default)]
struct Build {
    parts: Vec<Part>,
    origins: Vec<Origin>,
    /// The source of each part of the mesh itself.
    roots: Vec<Span>,
    warnings: Vec<Diagnostic>,
}

/// What a part inherits from the meshes and groups around it.
#[derive(Clone)]
struct Around {
    matrix: Matrix,
    color: Option<[u8; 3]>,
    material: u8,
    occlusion: f64,
    bindings: Bindings,
    defaults: Vec<Entry>,
    root: Option<usize>,
}

fn vector<const N: usize>(data: &Data) -> Option<[f64; N]> {
    let Data::Items(items) = data else {
        return None;
    };
    let mut out = [0.; N];
    if items.len() != N {
        return None;
    }
    for (slot, item) in out.iter_mut().zip(items) {
        let Data::Number(v) = item else { return None };
        *slot = *v;
    }
    Some(out)
}

fn group_digits(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl<T: TokenStream> Parser<'_, T> {
    /// Evaluate a constant. Build the meshes whose size it reads first.
    pub(super) fn constant<R>(
        &mut self,
        expansion: &mut Expansion,
        mut evaluate: impl FnMut(&mut SceneConstants, &Source<'_>, &Ast<'_>) -> Result<R, NoConstant>,
    ) -> Option<R> {
        let source = self.linked;
        loop {
            match evaluate(&mut expansion.constants, &source, &self.ast) {
                Ok(value) => return Some(value),
                Err(NoConstant::Extent(extent)) => {
                    if let Err(fault) = self.measure(expansion, extent) {
                        self.diagnostics.push(fault);
                        return None;
                    }
                }
                Err(NoConstant::Invalid(diagnostics)) => {
                    for diagnostic in diagnostics {
                        self.diagnostics.push(diagnostic);
                    }
                    return None;
                }
            }
        }
    }

    fn data(&mut self, expansion: &mut Expansion, value: ExprId, expect: Expect) -> Option<Data> {
        self.constant(expansion, |constants, source, ast| {
            constants.data(source, ast, value, expect)
        })
    }

    fn fail(&mut self, span: Span, message: impl Into<std::borrow::Cow<'static, str>>) {
        self.diagnostics
            .push(Diagnostic::new("E209", span, message));
    }

    fn text(&self, name: Name) -> &str {
        if name.span.file == self.file {
            self.source.get(name.span.range()).unwrap_or("")
        } else {
            ""
        }
    }

    /// Read `Lamp.size` as the size of a mesh.
    pub(super) fn find_extents(&mut self, expansion: &mut Expansion) {
        if self.scenes.meshes.is_empty() {
            return;
        }
        for (_, node) in self.ast.declarations() {
            let name = match node.kind {
                Decl::Global {
                    mutable: false,
                    name,
                    ..
                }
                | Decl::Function {
                    constant: true,
                    name,
                    ..
                }
                | Decl::Struct { name, .. }
                | Decl::Enum { name, .. } => name,
                _ => continue,
            };
            expansion.meshes.constant.insert(name.symbol);
        }
        if self.ast.engine.is_none() {
            let mut spans: Vec<_> = expansion
                .prefabs
                .values()
                .filter(|scene| self.scenes.meshes.contains_key(&scene.name.symbol))
                .map(|scene| scene.name.span)
                .collect();
            spans.sort_by_key(|span| span.start);
            for span in spans {
                self.issue(span, "a mesh requires use engine;");
            }
            return;
        }
        let fields = ["min", "max", "size"].map(|field| self.symbols.get(field).copied());
        for index in 0..self.ast.expressions.len() {
            let Expr::Member { base, field } = self.ast.expressions[index].kind else {
                continue;
            };
            let Expr::Name(mesh) = self.ast.expression(base).kind else {
                continue;
            };
            if self.scenes.meshes.contains_key(&mesh.symbol) && fields.contains(&Some(field.symbol))
            {
                self.ast.expressions[index].kind = self.extent(Extent {
                    mesh,
                    args: Vec::new(),
                    field,
                    value: None,
                    fault: None,
                });
            }
        }
    }

    /// Sizes that follow a loop need one entity per iteration.
    pub(super) fn varying_extents(&mut self, expansion: &mut Expansion, first: usize) {
        for index in first..self.ast.extents.len() {
            for arg in &self.ast.extents[index].args {
                expansion.shape_axis = expansion
                    .shape_axis
                    .min(self.shape_axis(expansion, arg.value));
            }
        }
    }

    /// Give an extent its value.
    fn measure(&mut self, expansion: &mut Expansion, index: u32) -> Result<(), Diagnostic> {
        let extent = self.ast.extents[index as usize].clone();
        let span = extent.mesh.span;
        let invalid = || Diagnostic::new("E209", span, "the size of this mesh is not available");
        let Some((mesh, scene)) = expansion
            .prefabs
            .get(&extent.mesh.symbol)
            .filter(|scene| self.scenes.meshes.contains_key(&scene.name.symbol))
            .map(|scene| (scene.name, scene.clone()))
        else {
            return Err(Diagnostic::new("E209", span, "only a mesh has a size"));
        };
        // Errors of this mesh belong to the expression that reads it.
        let reported = std::mem::take(&mut self.diagnostics);
        let caller = Scene {
            args: extent.args,
            ..scene_of(extent.mesh)
        };
        let built = self.apart(expansion, |p, expansion| {
            let bindings = p.bind_params(&caller, &scene, &Bindings::default(), false, expansion);
            p.diagnostics
                .is_empty()
                .then(|| p.build_mesh(expansion, mesh, &bindings))
                .flatten()
        });
        let faults = std::mem::replace(&mut self.diagnostics, reported);
        let Some(built) = built else {
            return Err(faults.finish().into_iter().next().unwrap_or_else(invalid));
        };
        let (min, max) = (built.fine.min, built.fine.max);
        let value = if self.is(extent.field, "min") {
            min
        } else if self.is(extent.field, "max") {
            max
        } else {
            std::array::from_fn(|i| max[i] - min[i])
        };
        self.ast.extents[index as usize].value = Some(value);
        Ok(())
    }

    /// Report arguments that only exist at run time.
    pub(super) fn constant_arg(&mut self, expansion: &Expansion, arg: ExprId) -> bool {
        let mut names = Vec::new();
        self.ast.names_in([arg].into_iter(), &mut names);
        let fixed =
            |name: &Name| expansion.meshes.constant.contains(&name.symbol) || self.generated(*name);
        let Some(name) = names.iter().copied().find(|name| !fixed(name)) else {
            return true;
        };
        self.diagnostics.push(
            Diagnostic::new(
                "E209",
                name.span,
                format!("`{}` is not known when the mesh is built", self.text(name)),
            )
            .help(
                "a mesh is built at compile time: vary the transform or color of the entity, \
                 or make a prefab from smaller meshes",
            ),
        );
        false
    }

    /// Run outside the loop and constructor under expansion.
    fn apart<R>(
        &mut self,
        expansion: &mut Expansion,
        run: impl FnOnce(&mut Self, &mut Expansion) -> R,
    ) -> R {
        let in_set = std::mem::take(&mut expansion.in_set);
        let constructor = expansion.constructor.take();
        let result = run(self, expansion);
        expansion.in_set = in_set;
        expansion.constructor = constructor;
        result
    }

    /// The component that gives an entity the shape of a mesh, and the tag
    /// of the mesh when `--state` declares it.
    pub(super) fn place_mesh(
        &mut self,
        expansion: &mut Expansion,
        mesh: Name,
        bindings: &Bindings,
    ) -> Vec<Entry> {
        if expansion.in_set {
            let axis = bindings
                .values()
                .map(|&value| self.shape_axis(expansion, value))
                .min()
                .unwrap_or(u16::MAX);
            if axis != u16::MAX {
                // Each iteration needs its own mesh.
                expansion.shape_axis = expansion.shape_axis.min(axis);
                return Vec::new();
            }
        }
        let Some(built) = self.apart(expansion, |p, expansion| {
            p.build_mesh(expansion, mesh, bindings)
        }) else {
            return Vec::new();
        };
        self.ast.built.insert(mesh.symbol, built.clone());
        self.ast.placed.insert(mesh.symbol);
        let span = mesh.span;
        let tag = format!("{}{}", crate::inspect::PLACED, self.text(mesh));
        let mut entries = Vec::new();
        if let Some(&symbol) = self.symbols.get(tag.as_str()) {
            entries.push(Entry {
                span,
                key: WorldKey::Component(Name { symbol, span }),
                value: None,
            });
        }
        if built.fine.cube {
            // The box path draws it.
            entries.push(Entry {
                span,
                key: WorldKey::Component(self.known_name("BoxMesh", span)),
                value: None,
            });
            return entries;
        }
        let known = expansion
            .meshes
            .placed
            .iter()
            .position(|other| Rc::ptr_eq(other, &built));
        let index = known.unwrap_or_else(|| {
            expansion.meshes.placed.push(built);
            expansion.meshes.placed.len() - 1
        });
        if !expansion.meshes.full && known.is_none() {
            let placed = &expansion.meshes.placed;
            let bytes: usize = placed.iter().map(|mesh| mesh.fine.mesh.bytes()).sum();
            if placed.len() > geometry::MAX_MESHES {
                expansion.meshes.full = true;
                self.diagnostics.push(
                    Diagnostic::new(
                        "E209",
                        span,
                        "the program uses more than 256 distinct meshes",
                    )
                    .help("vary the transform or color of the entities instead of mesh arguments"),
                );
            } else if bytes > geometry::MAX_BYTES {
                expansion.meshes.full = true;
                self.fail(span, "the meshes of the program exceed 32 MiB");
            }
        }
        let shape = self.known_name("__Shape", span);
        let number = crate::ir::Engine::PRIMITIVES.len() + index;
        let value = self.node(span, Expr::Number(Number::Generated(number as u32)));
        let fields = self.ast.values.store([ValueField { name: None, value }]);
        let value = self.node(
            span,
            Expr::Record {
                ty: Some(shape),
                fields,
            },
        );
        entries.push(Entry {
            span,
            key: WorldKey::Component(shape),
            value: Some(value),
        });
        entries
    }

    fn build_mesh(
        &mut self,
        expansion: &mut Expansion,
        mesh: Name,
        bindings: &Bindings,
    ) -> Option<Rc<Custom>> {
        let params = expansion.prefabs.get(&mesh.symbol)?.params;
        let args: Option<Vec<ExprId>> = self
            .ast
            .fields(params)
            .iter()
            .map(|param| bindings.get(&param.name.symbol).copied())
            .collect();
        let key = (mesh.symbol, args?);
        if let Some(built) = expansion.meshes.built.get(&key) {
            return built.clone();
        }
        if expansion
            .meshes
            .building
            .iter()
            .any(|m| m.symbol == mesh.symbol)
        {
            self.fail(mesh.span, "a mesh cannot contain or measure itself");
            return None;
        }
        let steps = std::mem::take(&mut expansion.constants.steps);
        expansion.meshes.building.push(mesh);
        let built = self.shape(expansion, mesh, bindings);
        expansion.meshes.building.pop();
        expansion.constants.steps += steps;
        expansion.meshes.built.insert(key, built.clone());
        built
    }

    fn shape(
        &mut self,
        expansion: &mut Expansion,
        mesh: Name,
        bindings: &Bindings,
    ) -> Option<Rc<Custom>> {
        let items = self.scenes.meshes.get(&mesh.symbol)?.clone();
        let mut build = Build::default();
        let around = Around {
            matrix: Matrix::IDENTITY,
            color: None,
            material: 0,
            occlusion: 0.,
            bindings: bindings.clone(),
            defaults: Vec::new(),
            root: None,
        };
        self.parts(expansion, &mut build, &items, &around)?;
        if let Some(built) = self.built.iter().find(|built| built.parts == build.parts) {
            let built = built.clone();
            self.measured(mesh, &built, build);
            return Some(built);
        }
        let name = self.text(mesh).to_owned();
        let fine = match geometry::fine(&build.parts) {
            Ok(fine) => fine,
            Err(failure) => {
                self.refuse(mesh, &name, &build, failure);
                return None;
            }
        };
        let costs = self
            .costs(&build, &fine.share)
            .into_iter()
            .take(3)
            .map(|(span, count)| (self.label(span), span.start, count))
            .collect();
        let built = Rc::new(Custom {
            name,
            costs,
            steps: expansion.constants.steps,
            parts: std::mem::take(&mut build.parts),
            fine,
        });
        self.measured(mesh, &built, build);
        self.built.push(built.clone());
        Some(built)
    }

    fn measured(&mut self, mesh: Name, built: &Rc<Custom>, mut build: Build) {
        for overlap in &built.fine.overlaps {
            let [a, b] = overlap.parts.map(|part| &build.origins[part]);
            let [x, y, z] = overlap.offset;
            build.warnings.push(
                Diagnostic::new(
                    "W209",
                    b.span,
                    format!(
                        "this part flickers with another: both have a face in the same plane; \
                         move it by {{{x:.4}, {y:.4}, {z:.4}}}"
                    ),
                )
                .note(a.span, "the other part"),
            );
        }
        for warning in build.warnings {
            // Variants of a mesh repeat the same mistake.
            let known = &mut self.ast.warnings;
            if !known.iter().any(|other| other.primary == warning.primary) {
                known.push(warning);
            }
        }
        self.ast
            .built
            .entry(mesh.symbol)
            .or_insert_with(|| built.clone());
    }

    /// The triangles of the parts written in the mesh itself, from the most
    /// expensive.
    fn costs(&self, build: &Build, share: &[usize]) -> Vec<(Span, usize)> {
        let mut roots: Vec<(Span, usize)> = Vec::new();
        for (&count, origin) in share.iter().zip(&build.origins) {
            // A loop repeats its part.
            let span = build.roots[origin.root];
            match roots.iter_mut().find(|root| root.0 == span) {
                Some(root) => root.1 += count,
                None => roots.push((span, count)),
            }
        }
        roots.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
        roots
    }

    /// A part without its block.
    fn label(&self, span: Span) -> String {
        let text = &self.source[span.range()];
        text.split('{').next().unwrap_or("").trim().to_owned()
    }

    fn refuse(&mut self, mesh: Name, name: &str, build: &Build, failure: Failure) {
        match failure {
            Failure::Part(part, Fault { element, message }) => {
                let origin = &build.origins[part];
                let span = element
                    .and_then(|i| origin.elements.get(i).copied())
                    .unwrap_or(origin.span);
                self.fail(span, message);
            }
            Failure::Empty => self.fail(mesh.span, format!("mesh `{name}` has no visible part")),
            Failure::Triangles(share) => {
                let total: usize = share.iter().sum();
                let (span, most) = self.costs(build, &share)[0];
                let label = self.label(span);
                self.diagnostics.push(
                    Diagnostic::new(
                        "E209",
                        mesh.span,
                        format!(
                            "mesh `{name}` has {} triangles, the limit is {}; `{label}` \
                             contributes {} ({}%)",
                            group_digits(total),
                            group_digits(geometry::TRIANGLES[0]),
                            group_digits(most),
                            most * 100 / total,
                        ),
                    )
                    .note(span, "the most expensive part")
                    .help(if label == "Surface" {
                        "give that surface fewer folds, use Lathe or Sweep, or place it \
                         as a child in a prefab"
                    } else {
                        "place that part as a child in a prefab, or lower its facets \
                         or the number of copies"
                    }),
                );
            }
        }
    }

    fn parts(
        &mut self,
        expansion: &mut Expansion,
        build: &mut Build,
        items: &[Item],
        around: &Around,
    ) -> Option<()> {
        for item in items {
            match item {
                Item::Entity(part) => self.part(expansion, build, part, around)?,
                Item::Slot(name) => {
                    self.issue(name.span, "a mesh contains only parts");
                    return None;
                }
                Item::With(defaults, items) => {
                    let mut around = around.clone();
                    let mut values = defaults.clone();
                    for entry in &mut values {
                        entry.value = entry.value.map(|v| self.substitute(v, &around.bindings));
                    }
                    Self::overlay(&mut around.defaults, values);
                    self.parts(expansion, build, items, &around)?;
                }
                Item::If(condition, then, otherwise) => {
                    let chosen = if self.scene_condition(expansion, *condition, &around.bindings)? {
                        then
                    } else {
                        otherwise
                    };
                    self.parts(expansion, build, chosen, around)?;
                }
                Item::Repeat(var, iteration, items) => {
                    let values: Rc<[ExprId]> = match iteration {
                        Iteration::List(values) => values
                            .iter()
                            .map(|&value| self.substitute(value, &around.bindings))
                            .collect(),
                        Iteration::Array(base) => {
                            let base = self.substitute(*base, &around.bindings);
                            self.scene_array_items(expansion, base)?
                        }
                        Iteration::Range(from, to) => {
                            let start = self.range_bound(expansion, *from, &around.bindings)?;
                            let end = self.range_bound(expansion, *to, &around.bindings)?;
                            if end.saturating_sub(start) as usize > geometry::MAX_PARTS {
                                self.fail(var.span, PART_LIMIT);
                                return None;
                            }
                            (start..end)
                                .map(|i| self.node(var.span, Expr::Number(Number::Generated(i))))
                                .collect()
                        }
                        Iteration::Query { .. } => {
                            self.issue(
                                var.span,
                                "a mesh is fixed at compile time: a query cannot shape it",
                            );
                            return None;
                        }
                    };
                    let mut inner = around.clone();
                    for &value in values.iter() {
                        inner.bindings.insert(var.symbol, value);
                        self.parts(expansion, build, items, &inner)?;
                    }
                }
            }
        }
        Some(())
    }

    fn part(
        &mut self,
        expansion: &mut Expansion,
        build: &mut Build,
        part: &Scene,
        around: &Around,
    ) -> Option<()> {
        let kind = part.base.unwrap_or(part.name);
        if let Some(handler) = part.handlers.first() {
            self.issue(
                handler.event.span,
                "a part has no events; put them on the entity",
            );
            return None;
        }
        let group = self.is(kind, "Spatial");
        if !part.children.is_empty() && !group {
            self.diagnostics.push(
                Diagnostic::new("E209", kind.span, "a part has no children")
                    .help("write the parts one after the other, or group them in Spatial { ... }"),
            );
            return None;
        }
        let nested = self.scenes.meshes.get(&kind.symbol).cloned();
        let builtin = PARTS.iter().find(|(name, _)| self.is(kind, name));
        let own: &[&str] = match (&nested, builtin) {
            (Some(_), _) => &[],
            (None, Some((_, own))) => own,
            (None, None) => {
                self.unknown_part(expansion, kind);
                return None;
            }
        };
        let mut entries = around.defaults.clone();
        let mut written = self.ast.entries(part.entries).to_vec();
        for entry in &mut written {
            if entry
                .value
                .is_some_and(|v| self.scenes.reactive.contains(&v))
            {
                self.issue(entry.span, "a part cannot follow a value at run time");
                return None;
            }
            entry.value = entry.value.map(|v| self.substitute(v, &around.bindings));
        }
        for (i, entry) in written.iter().enumerate() {
            if written[..i]
                .iter()
                .any(|e| component(e).is_some() && component(e) == component(entry))
            {
                self.issue(entry.span, "duplicate property assignment");
                return None;
            }
        }
        Self::overlay(&mut entries, written);
        let mut values: Vec<(&'static str, ExprId, Span)> = Vec::new();
        let mut material = around.material;
        for entry in entries {
            if let WorldKey::Component(name) = entry.key
                && let Some(surface) = self
                    .ast
                    .surfaces
                    .iter()
                    .position(|surface| surface.component.symbol == name.symbol)
            {
                material = self.material(expansion, surface, name, entry)?;
                continue;
            }
            let known = PLACEMENT.iter().chain(own);
            let key = match entry.key {
                WorldKey::Component(name) => known
                    .copied()
                    .find(|key| self.is(name, key))
                    .ok_or(Some(name)),
                WorldKey::Pair { .. } => Err(None),
            };
            match (key, entry.value) {
                (Ok(key), Some(value)) => values.push((key, value, entry.span)),
                (Ok(_), None) => {
                    self.issue(entry.span, "expected a value for this property");
                    return None;
                }
                (Err(name), _) => {
                    self.unknown_property(entry.span, name, kind, own);
                    return None;
                }
            }
        }
        let find = |key: &str| values.iter().find(|v| v.0 == key).map(|v| (v.1, v.2));
        let steps = expansion.constants.steps;
        let (local, scale) = self.placement(expansion, find)?;
        let color = match find("color") {
            Some((value, _)) => {
                let expect = Expect::Record(self.known_name("Color", kind.span).symbol);
                let [r, g, b] = vector::<3>(&self.data(expansion, value, expect)?)?;
                Some([r as u8, g as u8, b as u8])
            }
            None => around.color,
        };
        let mut occlusion = around.occlusion;
        if let Some((value, span)) = find("occlusion") {
            occlusion = self.number(expansion, value)?;
            if !(0. ..=1.).contains(&occlusion) {
                self.issue(span, "occlusion must be between 0 and 1");
                return None;
            }
        }
        if group {
            let inner = Around {
                matrix: around.matrix.then(&Matrix::pose(local.0, local.1, scale)),
                color,
                material,
                occlusion,
                bindings: around.bindings.clone(),
                defaults: Vec::new(),
                // Its parts are named separately in reports.
                root: around.root,
            };
            return self.parts(expansion, build, &part.children, &inner);
        }
        let root = around.root.unwrap_or_else(|| {
            build.roots.push(part.span);
            build.roots.len() - 1
        });
        if let Some(items) = nested {
            if expansion
                .meshes
                .building
                .iter()
                .any(|m| m.symbol == kind.symbol)
            {
                self.fail(kind.span, "a mesh cannot contain or measure itself");
                return None;
            }
            if expansion.meshes.building.len() >= MAX_NESTING {
                if !std::mem::replace(&mut expansion.meshes.deep, true) {
                    self.issue(kind.span, "mesh nesting limit reached");
                }
                return None;
            }
            let mesh = expansion.prefabs.get(&kind.symbol)?.clone();
            let errors = self.diagnostics.count();
            let bindings = self.bind_params(part, &mesh, &around.bindings, false, expansion);
            if self.diagnostics.count() != errors {
                return None;
            }
            expansion.meshes.building.push(mesh.name);
            let inner = Around {
                matrix: around.matrix.then(&Matrix::pose(local.0, local.1, scale)),
                color,
                material,
                occlusion,
                bindings,
                defaults: Vec::new(),
                root: Some(root),
            };
            let result = self.parts(expansion, build, &items, &inner);
            expansion.meshes.building.pop();
            return result;
        }
        if !part.args.is_empty() {
            self.issue(kind.span, "arguments require a mesh with parameters");
            return None;
        }
        if build.parts.len() == geometry::MAX_PARTS {
            self.fail(kind.span, PART_LIMIT);
            return None;
        }
        let mut elements = Vec::new();
        let matrix = around.matrix.then(&Matrix::pose(local.0, local.1, scale));
        let mut facets = None;
        if let Some((value, span)) = find("facets") {
            let Data::Number(n) = self.data(expansion, value, Expect::U32)? else {
                return None;
            };
            if !(3. ..=64.).contains(&n) {
                self.issue(span, "facets must be between 3 and 64");
                return None;
            }
            facets = Some(n as u32);
        }
        let mut smooth = 30f64.to_radians();
        if let Some((value, span)) = find("smooth") {
            smooth = self.number(expansion, value)?;
            if !(0. ..=std::f64::consts::PI + 1e-6).contains(&smooth) {
                self.issue(span, "smooth must be an angle between 0deg and 180deg");
                return None;
            }
        }
        let shape = {
            let mut reader = Reader {
                expansion,
                elements: &mut elements,
                kind,
                values: &values,
            };
            self.part_shape(&mut reader, build, &matrix)?
        };
        // The bevel of a cube keeps its size whatever the scale.
        let (shape, matrix) = match shape {
            Shape::Cube { bevel, .. } if bevel != 0. => (
                Shape::Cube {
                    half: scale.map(|s| s.abs() * 0.5),
                    bevel,
                },
                around.matrix.then(&Matrix::pose(local.0, local.1, [1.; 3])),
            ),
            shape => (shape, matrix),
        };
        if occlusion > 0.
            && color.is_none()
            && !matches!(&shape, Shape::Polygons { colors, .. } if !colors.is_empty())
        {
            self.issue(
                kind.span,
                "occlusion darkens the color of a part: give it one",
            );
            return None;
        }
        if expansion.constants.steps > MAX_STEPS {
            let used = expansion.constants.steps - steps;
            self.fail(
                kind.span,
                format!(
                    "this mesh needs more than 8,000,000 constant steps; this part uses {}",
                    group_digits(used as usize)
                ),
            );
            return None;
        }
        build.parts.push(Part {
            shape,
            matrix,
            color,
            material,
            occlusion,
            facets,
            smooth,
        });
        build.origins.push(Origin {
            span: part.span,
            elements,
            root,
        });
        Some(())
    }

    /// The row of a surface with these values in the table of materials.
    fn material(
        &mut self,
        expansion: &mut Expansion,
        surface: usize,
        name: Name,
        entry: Entry,
    ) -> Option<u8> {
        let Some(value) = entry.value else {
            self.issue(entry.span, "expected the values of the surface: write {}");
            return None;
        };
        let data = self.data(expansion, value, Expect::Record(name.symbol))?;
        let known = self
            .ast
            .materials
            .iter()
            .position(|m| *m == (surface, data.clone()));
        let row = known.unwrap_or_else(|| {
            self.ast.materials.push((surface, data));
            self.ast.materials.len() - 1
        });
        if row >= 126 {
            self.fail(
                entry.span,
                "the parts of meshes have more than 126 different surfaces",
            );
            return None;
        }
        Some(row as u8 + 1)
    }

    fn unknown_part(&mut self, expansion: &Expansion, kind: Name) {
        let text = self.text(kind).to_owned();
        let known = expansion.prefabs.contains_key(&kind.symbol)
            || !scene_properties(|key| self.is(kind, key)).is_empty();
        if known {
            self.diagnostics.push(
                Diagnostic::new(
                    "E209",
                    kind.span,
                    format!("`{text}` cannot be part of a mesh"),
                )
                .help("declare a prefab with the mesh and this entity as children"),
            );
            return;
        }
        let names = PARTS.iter().map(|part| part.0.to_owned());
        let meshes: Vec<_> = expansion
            .prefabs
            .values()
            .filter(|scene| self.scenes.meshes.contains_key(&scene.name.symbol))
            .map(|scene| self.text(scene.name).to_owned())
            .collect();
        let message = match nearest(&text, names.chain(meshes)) {
            Some(name) => format!("unknown part `{text}`, did you mean `{name}`?"),
            None => format!("unknown part `{text}`"),
        };
        self.fail(kind.span, message);
    }

    fn unknown_property(&mut self, span: Span, name: Option<Name>, kind: Name, own: &[&str]) {
        let Some(name) = name else {
            self.issue(span, "a part has no relations; put them on the entity");
            return;
        };
        let text = self.text(name).to_owned();
        let kind = self.text(kind).to_owned();
        if text.starts_with(char::is_uppercase) {
            self.diagnostics.push(
                Diagnostic::new("E209", span, format!("`{text}` cannot be on a part"))
                    .help("put components on the entity that uses the mesh"),
            );
            return;
        }
        let names = PLACEMENT.iter().chain(own).map(|name| (*name).to_owned());
        let sides = ["sides", "segments", "slices", "divisions", "resolution"].contains(&&*text);
        let near = (sides && own.contains(&"facets")).then(|| "facets".to_owned());
        let message = match near.or_else(|| nearest(&text, names)) {
            Some(name) => format!("`{kind}` has no property `{text}`, did you mean `{name}`?"),
            None => format!("`{kind}` has no property `{text}`"),
        };
        self.fail(span, message);
    }

    fn number(&mut self, expansion: &mut Expansion, value: ExprId) -> Option<f64> {
        match self.data(expansion, value, Expect::F32)? {
            Data::Number(number) => Some(number),
            _ => None,
        }
    }

    fn vec3(&mut self, expansion: &mut Expansion, value: ExprId) -> Option<V3> {
        let span = self.ast.expression(value).span;
        let expect = Expect::Record(self.known_name("Vec3", span).symbol);
        vector(&self.data(expansion, value, expect)?)
    }

    /// The position and rotation of a part, then its scale.
    fn placement(
        &mut self,
        expansion: &mut Expansion,
        find: impl Fn(&str) -> Option<(ExprId, Span)>,
    ) -> Option<((V3, [f64; 4]), V3)> {
        let position = match find("position") {
            Some((value, _)) => self.vec3(expansion, value)?,
            None => [0.; 3],
        };
        let mut rotation = [0., 0., 0., 1.];
        if let Some((mut value, span)) = find("rotation") {
            if let Expr::Record { ty: None, fields } = self.ast.expression(value).kind
                && let angles = self.ast.values(fields)
                && angles.len() == 3
                && angles[0].name.is_none()
            {
                let angles = angles.iter().map(|v| v.value).collect();
                value = self.call_scene(span, "rotation_euler", angles);
            }
            let expect = Expect::Record(self.known_name("Quat", span).symbol);
            rotation = vector(&self.data(expansion, value, expect)?)?;
        }
        if let Some((value, _)) = find("look_at") {
            let target = self.vec3(expansion, value)?;
            let [eye, target] = [position, target].map(|p| p.map(|v| v as f32));
            rotation = crate::semantic::engine::look_at(eye, target, [0., 1., 0.]).map(f64::from);
        }
        let length = rotation.iter().map(|v| v * v).sum::<f64>().sqrt();
        rotation = rotation.map(|v| v / length);
        let scale = match find("scale") {
            Some((value, _)) => match self.ast.expression(value).kind {
                Expr::Record { .. } | Expr::Extent(_) => self.vec3(expansion, value)?,
                _ => [self.number(expansion, value)?; 3],
            },
            None => [1.; 3],
        };
        Some(((position, rotation), scale))
    }

    fn part_shape(
        &mut self,
        reader: &mut Reader<'_>,
        build: &mut Build,
        matrix: &Matrix,
    ) -> Option<Shape> {
        let kind = reader.kind;
        let is = |p: &Self, name| p.is(kind, name);
        Some(if is(self, "Cube") {
            Shape::Cube {
                half: [0.5; 3],
                bevel: self.scalar(reader, "bevel", Some(0.))?,
            }
        } else if is(self, "Cylinder") {
            Shape::Cylinder
        } else if is(self, "Sphere") {
            Shape::Sphere
        } else if is(self, "Cone") {
            Shape::Cone
        } else if is(self, "Torus") {
            Shape::Torus
        } else if is(self, "TriangularPrism") {
            Shape::Prism
        } else if is(self, "Lathe") {
            Shape::Lathe {
                profile: self.points(reader, "profile")?,
                curve: self.flag(reader, "curve")?,
            }
        } else if is(self, "Extrude") {
            Shape::Extrude {
                outline: self.points(reader, "outline")?,
                depth: self.scalar(reader, "depth", None)?,
                bevel: self.scalar(reader, "bevel", Some(0.))?,
                curve: self.flag(reader, "curve")?,
            }
        } else if is(self, "Sweep") {
            let section = match (reader.find("radius"), reader.find("outline")) {
                (Some(_), None) => Section::Radius(self.scalar(reader, "radius", None)?),
                (None, Some(_)) => Section::Outline(self.points(reader, "outline")?),
                _ => {
                    self.issue(kind.span, "a Sweep needs either a radius or an outline");
                    return None;
                }
            };
            reader.elements.clear();
            Shape::Sweep {
                path: self.points(reader, "path")?,
                section,
                closed: self.flag(reader, "closed")?,
                curve: self.flag(reader, "curve")?,
            }
        } else if is(self, "Polygons") {
            let points = self.points(reader, "points")?;
            reader.elements.clear();
            let (value, _) = self.required(reader, "faces")?;
            let mut faces = Vec::new();
            for (data, _) in self.list(reader, value, Expect::I32)? {
                let Data::Number(index) = data else {
                    return None;
                };
                faces.push(index as i32);
            }
            // Mistakes in the shape name a face, not a color.
            let elements = reader.elements.len();
            let mut colors = Vec::new();
            if let Some((value, span)) = reader.find("colors") {
                let ty = self.known_name("Color", span);
                for (data, _) in self.list(reader, value, Expect::Record(ty.symbol))? {
                    colors.push(vector::<3>(&data)?.map(|v| v as u8));
                }
                reader.elements.truncate(elements);
            }
            Shape::Polygons {
                points,
                faces,
                colors,
            }
        } else {
            let (value, span) = self.required(reader, "at")?;
            let grid = self.surface(reader.expansion, value, matrix)?;
            if let Some(miss) = grid.1 {
                build.warnings.push(Diagnostic::new(
                    "W209",
                    span,
                    format!(
                        "this surface bends more than 64 by 64 cells can follow; \
                         the error reaches {miss:.3}"
                    ),
                ));
            }
            Shape::Surface(grid.0)
        })
    }

    fn required(&mut self, reader: &Reader<'_>, key: &'static str) -> Option<(ExprId, Span)> {
        let found = reader.find(key);
        if found.is_none() {
            let kind = self.text(reader.kind).to_owned();
            self.fail(reader.kind.span, format!("`{kind}` needs `{key}`"));
        }
        found
    }

    fn scalar(
        &mut self,
        reader: &mut Reader<'_>,
        key: &'static str,
        default: Option<f64>,
    ) -> Option<f64> {
        if let (None, Some(default)) = (reader.find(key), default) {
            return Some(default);
        }
        let (value, _) = self.required(reader, key)?;
        self.number(reader.expansion, value)
    }

    fn flag(&mut self, reader: &mut Reader<'_>, key: &'static str) -> Option<bool> {
        let Some((value, _)) = reader.find(key) else {
            return Some(false);
        };
        match self.data(reader.expansion, value, Expect::Bool)? {
            Data::Bool(flag) => Some(flag),
            _ => None,
        }
    }

    fn points<const N: usize>(
        &mut self,
        reader: &mut Reader<'_>,
        key: &'static str,
    ) -> Option<Vec<[f64; N]>> {
        let (value, span) = self.required(reader, key)?;
        let ty = self.known_name(if N == 2 { "Vec2" } else { "Vec3" }, span);
        let items = self.list(reader, value, Expect::Record(ty.symbol))?;
        let mut out = Vec::with_capacity(items.len());
        for (data, span) in items {
            let Some(point) = vector(&data) else {
                self.fail(
                    span,
                    if N == 2 {
                        "expected a list of Vec2 points"
                    } else {
                        "expected a list of Vec3 points"
                    },
                );
                return None;
            };
            out.push(point);
        }
        Some(out)
    }

    /// The items of an array. Literals get the type that the part expects.
    fn list(
        &mut self,
        reader: &mut Reader<'_>,
        value: ExprId,
        expect: Expect,
    ) -> Option<Vec<(Data, Span)>> {
        let mut out = Vec::new();
        self.collect_list(reader.expansion, value, expect, &mut out)?;
        if out.len() > 4096 {
            let span = self.ast.expression(value).span;
            self.issue(span, "a part has at most 4,096 points");
            return None;
        }
        reader.elements.extend(out.iter().map(|item| item.1));
        Some(out)
    }

    fn collect_list(
        &mut self,
        expansion: &mut Expansion,
        value: ExprId,
        expect: Expect,
        out: &mut Vec<(Data, Span)>,
    ) -> Option<()> {
        let none = Bindings::default();
        match self.ast.expression(value).kind {
            Expr::Group(value) => self.collect_list(expansion, value, expect, out),
            Expr::Array(items) => {
                for item in self.ast.args(items).to_vec() {
                    let data = self.data(expansion, item, expect)?;
                    out.push((data, self.ast.expression(item).span));
                }
                Some(())
            }
            Expr::If {
                condition,
                then,
                otherwise,
            } => {
                let chosen = self.scene_condition(expansion, condition, &none)?;
                self.collect_list(
                    expansion,
                    if chosen { then } else { otherwise },
                    expect,
                    out,
                )
            }
            Expr::ArrayFor {
                index,
                start,
                end,
                item,
            } => {
                let (start, end) = (
                    self.range_bound(expansion, start, &none)?,
                    self.range_bound(expansion, end, &none)?,
                );
                if end.saturating_sub(start) > 4096 {
                    self.issue(index.span, "a part has at most 4,096 points");
                    return None;
                }
                let span = self.ast.expression(item).span;
                // These need the value of the index before they have a type.
                let shaped = self.ast.any_expression(vec![item], |kind| {
                    matches!(
                        kind,
                        Expr::ArrayFor { .. } | Expr::Repeat { .. } | Expr::Extent(_)
                    )
                });
                if !shaped {
                    let axis = match expansion.meshes.index {
                        Some(axis) => axis,
                        None => *expansion.meshes.index.insert(self.axis(span, "u32")),
                    };
                    let reference = self.node(index.span, Expr::Name(axis));
                    let mut bindings = Bindings::default();
                    bindings.insert(index.symbol, reference);
                    let item = self.substitute(item, &bindings);
                    let points: Vec<_> = (start..end)
                        .map(|i| [Constant::Int(i128::from(i))])
                        .collect();
                    let errors = self.diagnostics.is_empty();
                    let samples = self.constant(expansion, |constants, source, ast| {
                        constants.samples(source, ast, item, expect, [axis.symbol], &points)
                    });
                    let Some(samples) = samples else {
                        if errors && self.diagnostics.is_empty() {
                            self.fail(span, "expected a constant value");
                        }
                        return None;
                    };
                    out.extend(samples.into_iter().map(|data| (data, span)));
                    return Some(());
                }
                for i in start..end {
                    let number = self.node(index.span, Expr::Number(Number::Generated(i)));
                    let ty = self.known_name("u32", index.span);
                    let number = self.node(index.span, Expr::Cast { value: number, ty });
                    let mut bindings = Bindings::default();
                    bindings.insert(index.symbol, number);
                    let item = self.substitute(item, &bindings);
                    out.push((self.data(expansion, item, expect)?, span));
                }
                Some(())
            }
            _ => {
                let span = self.ast.expression(value).span;
                let Data::Items(items) = self.data(expansion, value, Expect::Any)? else {
                    self.issue(span, "expected a constant array");
                    return None;
                };
                out.extend(items.into_iter().map(|item| (item, span)));
                Some(())
            }
        }
    }

    /// Declare a constant that takes the coordinates of sampled points.
    fn axis(&mut self, span: Span, ty: &'static str) -> Name {
        let ty = TypeRef {
            span,
            name: self.known_name(ty, span),
            mode: PassMode::Value,
            dims: List::default(),
            buffer: false,
        };
        let name = self.fresh(span);
        let value = self.node(span, Expr::Number(Number::Generated(0)));
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Global {
                mutable: false,
                name,
                ty: Some(ty),
                value,
            },
        });
        name
    }

    /// Sample a surface with the fewest cells that follow it, and the error
    /// that remains when the largest grid is not enough.
    fn surface(
        &mut self,
        expansion: &mut Expansion,
        value: ExprId,
        matrix: &Matrix,
    ) -> Option<(Grid, Option<f64>)> {
        const FIRST: usize = 8;
        const LAST: usize = 64;
        let span = self.ast.expression(value).span;
        let axes = match expansion.meshes.axes {
            Some(axes) => axes,
            None => {
                let axes = [(); 2].map(|()| self.axis(span, "f32"));
                expansion.meshes.axes = Some(axes);
                axes
            }
        };
        let mut bindings = Bindings::default();
        for (key, axis) in ["u", "v"].into_iter().zip(axes) {
            if let Some(&symbol) = self.symbols.get(key) {
                let reference = self.node(span, Expr::Name(axis));
                bindings.insert(symbol, reference);
            }
        }
        let value = self.substitute(value, &bindings);
        let expect = Expect::Record(self.known_name("Vec3", span).symbol);
        let symbols = axes.map(|axis| axis.symbol);
        // Every point is a sixty-fourth of the way at most.
        let mut known: HashMap<[usize; 2], V3> = HashMap::default();
        let mut steps = [FIRST; 2];
        loop {
            let stride = steps.map(|n| LAST / n);
            let missing: Vec<[usize; 2]> = (0..=steps[0])
                .flat_map(|u| (0..=steps[1]).map(move |v| [u * stride[0], v * stride[1]]))
                .filter(|at| !known.contains_key(at))
                .collect();
            let points: Vec<_> = missing
                .iter()
                .map(|at| at.map(|i| Constant::F32(i as f32 / LAST as f32)))
                .collect();
            let samples = self.constant(expansion, |constants, source, ast| {
                constants.samples(source, ast, value, expect, symbols, &points)
            });
            let Some(samples) = samples else {
                if self.diagnostics.is_empty() {
                    self.issue(span, "expected a constant Vec3 made from u and v");
                }
                return None;
            };
            for (at, data) in missing.into_iter().zip(samples) {
                let point: V3 = vector(&data)?;
                if point.iter().any(|v| !v.is_finite()) {
                    let [u, v] = at.map(|i| i as f32 / LAST as f32);
                    self.fail(
                        span,
                        format!("this surface is not finite at u = {u}, v = {v}"),
                    );
                    return None;
                }
                known.insert(at, point);
            }
            let grid = Grid {
                steps,
                points: (0..=steps[0])
                    .flat_map(|u| (0..=steps[1]).map(move |v| [u * stride[0], v * stride[1]]))
                    .map(|at| known[&at])
                    .collect(),
            };
            let error = grid.radius(matrix) * geometry::tolerance(0);
            // A midpoint is four times closer to the surface than its chord.
            let misses = [0, 1].map(|axis| grid.deviation(axis, 2, matrix) * 0.25);
            let mut grown = steps;
            for axis in 0..2 {
                if misses[axis] > error && steps[axis] < LAST {
                    grown[axis] *= 2;
                }
            }
            if grown == steps {
                // The next level may have to accept its own error.
                let worst = misses[0].max(misses[1]);
                let rough = worst > grid.radius(matrix) * geometry::tolerance(1);
                return Some((grid, rough.then_some(worst)));
            }
            steps = grown;
        }
    }

    /// Check the meshes that nothing uses, measure the remaining sizes and
    /// number the shapes.
    pub(super) fn finish_meshes(&mut self, expansion: &mut Expansion) {
        if self.scenes.meshes.is_empty() || self.ast.engine.is_none() {
            return;
        }
        let mut meshes: Vec<_> = expansion
            .prefabs
            .values()
            .filter(|scene| self.scenes.meshes.contains_key(&scene.name.symbol))
            .cloned()
            .collect();
        meshes.sort_by_key(|scene| scene.name.span.start);
        for scene in meshes {
            let name = scene.name;
            let used = expansion
                .meshes
                .built
                .keys()
                .any(|(mesh, _)| *mesh == name.symbol);
            let params = self.ast.fields(scene.params);
            if used || params.iter().any(|param| param.default.is_none()) {
                continue;
            }
            let bindings = self.bind_params(
                &scene_of(name),
                &scene,
                &Bindings::default(),
                false,
                expansion,
            );
            self.build_mesh(expansion, name, &bindings);
        }
        // After the meshes, which report their own errors.
        for index in 0..self.ast.extents.len() {
            if self.ast.extents[index].value.is_none()
                && let Err(fault) = self.measure(expansion, index as u32)
            {
                self.ast.extents[index].fault = Some(Box::new(fault));
            }
        }
        self.box_table(&expansion.meshes.placed);
        self.ast.meshes = expansion.meshes.placed.as_slice().into();
    }

    /// Give `mesh_bounds` the box of every shape.
    fn box_table(&mut self, placed: &[Rc<Custom>]) {
        if placed.is_empty() {
            return;
        }
        let Some(table) = self.symbols.get("__engine_boxes").copied() else {
            return;
        };
        let Some(index) = self
            .ast
            .declarations
            .iter()
            .position(|d| matches!(d.kind, Decl::Global { name, .. } if name.symbol == table))
        else {
            return;
        };
        let span = self.ast.declarations[index].span;
        let bounds = self.known_name("MeshBounds", span);
        let boxes: Vec<_> = placed
            .iter()
            .map(|mesh| {
                let corners = [("min", mesh.fine.min), ("max", mesh.fine.max)];
                let fields = corners.map(|(field, value)| {
                    let name = self.known_name(field, span);
                    self.ast.extents.push(Extent {
                        mesh: bounds,
                        args: Vec::new(),
                        field: name,
                        value: Some(value),
                        fault: None,
                    });
                    let extent = Expr::Extent(self.ast.extents.len() as u32 - 1);
                    ValueField {
                        name: Some(name),
                        value: self.node(span, extent),
                    }
                });
                let fields = self.ast.values.store(fields);
                self.node(
                    span,
                    Expr::Record {
                        ty: Some(bounds),
                        fields,
                    },
                )
            })
            .collect();
        let count = self.node(span, Expr::Number(Number::Generated(boxes.len() as u32)));
        let items = self.ast.args.store(boxes);
        let list = self.node(span, Expr::Array(items));
        let dims = self.ast.args.store([count]);
        if let Decl::Global {
            ty: Some(ty),
            value,
            ..
        } = &mut self.ast.declarations[index].kind
        {
            ty.dims = dims;
            *value = list;
        }
    }
}

const PART_LIMIT: &str = "a mesh has at most 1,024 parts";

fn scene_of(name: Name) -> Scene {
    Scene {
        span: name.span,
        name,
        base: None,
        params: List::default(),
        args: Vec::new(),
        entries: List::default(),
        children: Vec::new(),
        aliases: Vec::new(),
        exposed: Vec::new(),
        handlers: Vec::new(),
    }
}

/// The closest of `names`, unless they are all far.
fn nearest(text: &str, names: impl Iterator<Item = String>) -> Option<String> {
    names
        .map(|name| (property_distance(text.as_bytes(), name.as_bytes()), name))
        .min()
        .filter(|(distance, name)| *distance <= (name.len().max(text.len()) / 2).max(1))
        .map(|(_, name)| name)
}

/// The properties of one part.
struct Reader<'a> {
    expansion: &'a mut Expansion,
    elements: &'a mut Vec<Span>,
    kind: Name,
    values: &'a [(&'static str, ExprId, Span)],
}

impl Reader<'_> {
    fn find(&self, key: &str) -> Option<(ExprId, Span)> {
        self.values.iter().find(|v| v.0 == key).map(|v| (v.1, v.2))
    }
}
