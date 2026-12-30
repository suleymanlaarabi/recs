//! Declares every name of the program and lays out its members, before any body is checked.
use super::*;

fn declaration_kind(decl: Decl) -> DeclarationKind {
    match decl {
        Decl::Struct { .. } => DeclarationKind::Component,
        Decl::Tag { .. } => DeclarationKind::Tag,
        Decl::Relation {
            exclusive, acyclic, ..
        } => DeclarationKind::Relation { exclusive, acyclic },
        Decl::Event { .. } | Decl::MembershipEvent { .. } => DeclarationKind::Event,
        Decl::Global { mutable, .. } => DeclarationKind::Global { mutable },
        Decl::QueryLocal { .. } => DeclarationKind::Global { mutable: true },
        Decl::Entity { .. } => DeclarationKind::Entity,
        Decl::Prefab { .. } => DeclarationKind::Prefab,
        Decl::Function { .. } => DeclarationKind::Function,
        Decl::Query { .. } => DeclarationKind::Query,
        Decl::State { .. } => DeclarationKind::State,
        Decl::Enum { .. } => DeclarationKind::Enum,
        Decl::Phase { .. } => DeclarationKind::Phase,
        Decl::System { .. } => DeclarationKind::System,
        Decl::Handler { .. } => DeclarationKind::Handler,
        Decl::Derive { .. } => DeclarationKind::Derive,
        Decl::Projection { .. } => DeclarationKind::Projection,
    }
}

pub(super) fn decl_name(decl: Decl) -> Option<Name> {
    Some(match decl {
        Decl::Struct { name, .. }
        | Decl::Tag { name }
        | Decl::Relation { name, .. }
        | Decl::Event { name, .. }
        | Decl::Global { name, .. }
        | Decl::Entity { name, .. }
        | Decl::Prefab { name, .. }
        | Decl::Function { name, .. }
        | Decl::Query { name, .. }
        | Decl::State { name, .. }
        | Decl::Enum { name, .. }
        | Decl::Phase { name, .. }
        | Decl::System { name, .. }
        | Decl::Derive { name, .. }
        | Decl::Projection { name, .. } => name,
        Decl::Handler { name, .. } => return name,
        Decl::QueryLocal { .. } | Decl::MembershipEvent { .. } => return None,
    })
}

impl Checker<'_, '_> {
    /// Parameter types and pass modes of a function.
    pub(super) fn signature(&self, id: DeclId) -> Vec<(Type, Origin)> {
        self.hir.declarations[id.index()]
            .parameters
            .clone()
            .map(|param| {
                let local = &self.hir.locals[param as usize];
                (local.ty, local.origin)
            })
            .collect()
    }

    /// Functions of one name need distinct parameter types.
    pub(super) fn check_overloads(&mut self) {
        let mut sets: Vec<_> = self.overloads.values().cloned().collect();
        sets.sort_by_key(|set| set[0].index());
        for set in sets {
            for (index, &id) in set.iter().enumerate() {
                let types: Vec<_> = self.signature(id).into_iter().map(|(ty, _)| ty).collect();
                if let Some(&first) = set[..index].iter().find(|&&other| {
                    self.signature(other)
                        .into_iter()
                        .map(|(ty, _)| ty)
                        .eq(types.iter().copied())
                }) {
                    let span = self.hir.declarations[id.index()].name.unwrap();
                    let previous = self.hir.declarations[first.index()].name.unwrap();
                    self.diagnostics.push(
                        Diagnostic::new(
                            "E301",
                            span,
                            "a function of this name already takes these parameter types",
                        )
                        .note(previous, "first declared here"),
                    );
                }
            }
        }
    }

    /// Admits the declarations that the scene expansion added since the
    /// checker last saw the AST. They are generated constants, entities and
    /// spawn functions, resolved on demand.
    pub(super) fn admit(&mut self) {
        let ast = self.ast;
        let symbols = ast.symbol_count();
        self.symbols.resize(symbols, None);
        self.scope.names.resize(symbols, None);
        let start = self.visits.len();
        let count = ast.declarations().len();
        self.visits.resize(count, Visit::New);
        self.hir.declarations.resize_with(count, Default::default);
        for index in start..count {
            let id = DeclId::from_index(index);
            let node = ast.declaration(id);
            self.hir.declaration_info.push(Node {
                span: node.span,
                kind: declaration_kind(node.kind),
            });
            if let Some(name) = decl_name(node.kind) {
                self.hir.declarations[id.index()].name = Some(name.span);
                if self.find(name).is_none() {
                    self.symbols[name.symbol.index()] = Some(id);
                }
            }
        }
    }

    pub(super) fn collect(&mut self) {
        let ast = self.ast;
        self.hir.warnings.clone_from(&ast.warnings);
        if let Some(engine) = self.hir.engine.as_mut() {
            engine.curves.clone_from(&ast.curves);
            engine.tweens.clone_from(&ast.tweens);
            engine.shapes = ast.meshes.clone();
            engine.surfaces = ast
                .surfaces
                .iter()
                .map(|surface| {
                    let next = |offset| DeclId::from_index(surface.paint.index() + offset);
                    crate::ir::Surface {
                        component: DeclId::from_index(surface.shade.index() - 1),
                        shade: surface.shade,
                        paint: surface.paint,
                        sheer: false,
                        works: [next(3), next(4)],
                    }
                })
                .collect();
            engine.materials.clone_from(&ast.materials);
            for surface in &engine.surfaces {
                let passes = 2 | Engine::SURFACES_DIRTY | Engine::PAINT;
                engine.resources.insert(surface.component, passes);
            }
        }
        for (id, node) in ast.declarations() {
            let kind = declaration_kind(node.kind);
            self.hir.declaration_info.push(Node {
                span: node.span,
                kind,
            });
            if let Decl::Function {
                name,
                operator: Some(_),
                ..
            } = node.kind
            {
                // Operators are found by their operand types, never by name.
                self.hir.declarations[id.index()].name = Some(name.span);
                continue;
            }
            if let Some(name) = decl_name(node.kind) {
                self.hir.declarations[id.index()].name = Some(name.span);
                let builtin = ast.spelling(self.source, name.symbol).unwrap();
                if self.source.text().get(name.span.range()) != Some(builtin) {
                    let track = ast.tweens.iter().find(|tween| tween.tick == id);
                    let name = track.map_or(builtin.into(), |tween| {
                        let path = tween
                            .path
                            .iter()
                            .filter_map(|&s| ast.spelling(self.source, s));
                        format!("animate {}", path.collect::<Vec<_>>().join("."))
                    });
                    self.hir.library_names.insert(id.index(), name.into());
                }
                if self.ast.engine.is_some()
                    && id.index() < self.ast.engine_start
                    && builtin.starts_with("__engine_")
                {
                    self.error("E301", name.span, "name is reserved by the engine");
                    continue;
                }
                if self.ast.engine.is_some() && id.index() >= self.ast.engine_start {
                    let function = crate::syntax::engine::native_function(builtin);
                    let work = match builtin {
                        "__engine_ui_dispatch" => Some(Engine::UI_DISPATCH),
                        "__engine_ui" => Some(Engine::UI),
                        "__engine_ui_results_work" => Some(Engine::UI_RESULTS),
                        "__engine_sync" => Some(Engine::SYNC),
                        "__engine_topology" => Some(Engine::TOPOLOGY),
                        "__engine_transforms" => Some(Engine::TRANSFORMS),
                        "__engine_visibility" => Some(Engine::VISIBILITY),
                        "__engine_restyle" => Some(Engine::RESTYLE),
                        "__engine_surfaces" => Some(Engine::SURFACES),
                        "__engine_meshes" => Some(Engine::MESHES),
                        "__engine_lights" => Some(Engine::LIGHTS),
                        "__engine_views" => Some(Engine::VIEWS),
                        "__engine_events" => Some(Engine::EVENTS),
                        "__engine_close" => Some(Engine::CLOSE),
                        "__engine_snapshot_input" => Some(Engine::INPUT),
                        "__engine_snapshot_size" => Some(Engine::SIZE),
                        _ => None,
                    };
                    let window = builtin == "Window";
                    let engine = self.hir.engine.as_mut().unwrap();
                    if window {
                        engine.window = Some(id);
                    }
                    if let Some(function) = function {
                        engine.functions.insert(id, function);
                        if let Some(key) = function.strip_prefix("__engine_primary_") {
                            engine.primary_keys.insert(key, id);
                        }
                    }
                    if let Some(index) = work {
                        engine.host_work[index] = Some(id);
                    }
                    if let Some(index) = Engine::PRIMITIVES
                        .iter()
                        .position(|&(_, tag)| tag == builtin)
                    {
                        engine.meshes[index] = Some(id);
                        engine.resources.insert(id, 2);
                    }
                    match builtin {
                        "__color_lerp" => engine.color_math[0] = Some(id),
                        "__color_scale" => engine.color_math[1] = Some(id),
                        "__engine_texel" => engine.texel = Some(id),
                        "Material" => engine.material = Some(id),
                        "__Shape" => engine.shape = Some(id),
                        "SpawnParticleBurst" => engine.burst = Some(id),
                        "PlaySound" => engine.play_sound = Some(id),
                        "SpatialSound" => engine.spatial_sound = Some(id),
                        "AudioListener" => engine.audio_listener = Some(id),
                        "Transform3d" => engine.transform = Some(id),
                        "Text3d" => engine.text3d = Some(id),
                        "Visible" => engine.visible = Some(id),
                        "CameraCanvas" => engine.canvas = Some(id),
                        "Camera3d" => engine.camera = Some(id),
                        "View" => engine.view = Some(id),
                        "DirectionalLight" => engine.light = Some(id),
                        "PointLight" => engine.point_light = Some(id),
                        "Water" => engine.water = Some(id),
                        "ParticleEmitter" => engine.particles = Some(id),
                        "ParticleVolume" => engine.volume = Some(id),
                        "ShelterBox" => engine.shelter = Some(id),
                        "Fog" => engine.fog = Some(id),
                        "ContactShadow" => engine.contact = Some(id),
                        "Trail" => engine.trail = Some(id),
                        "Avatar" => engine.avatar = Some(id),
                        "MeshData" => engine.mesh_data = Some(id),
                        "MeshPose" => engine.mesh_pose = Some(id),
                        "Outline" => engine.outline = Some(id),
                        "ShapeOf" => engine.shape_of = Some(id),
                        "SpotLight" => engine.spot_light = Some(id),
                        "Bloom" => engine.bloom = Some(id),
                        "NoShadowCast" => engine.no_shadow_cast = Some(id),
                        "Color" => engine.color = Some(id),
                        "RenderLayers" => engine.layers = Some(id),
                        "UiFlex" => engine.ui_flex = Some(id),
                        "UiPosition" => engine.ui_position = Some(id),
                        "UiNode" => engine.ui_node = Some(id),
                        "UiRoot" => engine.ui_root = Some(id),
                        "UiLength" => engine.ui_length = Some(id),
                        "UiPaint" => engine.ui_paint = Some(id),
                        "__engine_pixels" => engine.pixels = Some(id),
                        "__engine_paint" => engine.paint = Some(id),
                        "UiLayout" => engine.ui_results[0] = Some(id),
                        "UiClip" => engine.ui_results[1] = Some(id),
                        "HoverEnter" => engine.ui_hover_events[0] = Some(id),
                        "HoverLeave" => engine.ui_hover_events[1] = Some(id),
                        "UiRowSource" => engine.ui_row_source = Some(id),
                        "UiScroll" => engine.ui_scroll = Some(id),
                        "UiControl" => engine.ui_control = Some(id),
                        "__UiWidget" => engine.ui_widget = Some(id),
                        "UiText" => engine.ui_text = Some(id),
                        "UiImage" => engine.ui_image = Some(id),
                        "UiIcon" => engine.ui_icon = Some(id),
                        "WindowInput" => engine.window_input = Some(id),
                        "WindowSize" => engine.window_size = Some(id),
                        _ => {}
                    }
                    let flags = match builtin {
                        "Window" | "KeepAlive" => 1,
                        "UiLayout" | "UiClip" => 0,
                        "__UiLook" | "__UiExplicit" | "__UiWidget" | "__UiTablePort" => {
                            Engine::UI_DIRTY
                        }
                        name if name.starts_with("Ui") => Engine::UI_DIRTY,
                        "Visible" => Engine::VISIBLE_DIRTY,
                        "Color" | "Bloom" | "NoShadowCast" | "Text3d" | "__Shape" => 2,
                        "Water" | "Trail" | "ParticleEmitter" | "ParticleVolume" | "ShelterBox"
                        | "Avatar" | "Animator" | "MeshData" | "MeshPose" | "Outline"
                        | "ShapeOf" => Engine::SURFACES_DIRTY,
                        "DirectionalLight" | "PointLight" | "SpotLight" | "Fog"
                        | "ContactShadow" => 4,
                        "View" | "CameraDisplay" => 8,
                        "CameraCanvas" | "Camera3d" => 9,
                        "RenderLayers" => 2 | 4 | 8 | Engine::SURFACES_DIRTY,
                        "Transform3d" => 2 | 4 | 8 | Engine::SURFACES_DIRTY,
                        _ => 0,
                    };
                    if flags != 0 {
                        engine.resources.insert(id, flags);
                    }
                }
                if (self.ast.engine.is_some() && asset(builtin).is_some())
                    || primitive(builtin).is_some()
                    || matches!(
                        builtin,
                        "min"
                            | "max"
                            | "sqrt"
                            | "sin"
                            | "cos"
                            | "atan2"
                            | "copy"
                            | "print"
                            | "println"
                            | "time"
                            | "Startup"
                            | "Update"
                            | "Shutdown"
                    )
                {
                    self.error("E301", name.span, "name is reserved by the language");
                } else if let Some(first) = self.find(name)
                    && let Decl::Function { operator: None, .. } = node.kind
                    && let Decl::Function { operator: None, .. } = ast.declaration(first).kind
                {
                    self.overloads
                        .entry(name.symbol)
                        .or_insert_with(|| vec![first])
                        .push(id);
                } else if let Some(first) = self.find(name)
                    && self.ast.engine.is_some()
                    && first.index() < self.ast.engine_start
                    && id.index() >= self.ast.engine_start
                {
                    // The engine keeps its name, so only the other one is wrong.
                    let taken = decl_name(ast.declaration(first).kind).unwrap().span;
                    self.error(
                        "E301",
                        taken,
                        format!("`{builtin}` is a name of the engine: choose another one"),
                    );
                    self.symbols[name.symbol.index()] = Some(id);
                } else if let Some(first) = self.find(name) {
                    self.duplicate(
                        name.span,
                        decl_name(ast.declaration(first).kind).unwrap().span,
                    );
                } else {
                    self.symbols[name.symbol.index()] = Some(id);
                }
            }
        }
        self.hir.time_scale = ast
            .time_scale
            .and_then(|symbol| self.symbols[symbol.index()]);
        for &(alias, ty) in &ast.place_aliases {
            self.symbols[alias.index()] = self.symbols[ty.index()];
        }
        if let Some(engine) = self.hir.engine.as_mut().filter(|e| e.hierarchy()) {
            for (id, node) in ast.declarations() {
                if let Some(name) = decl_name(node.kind)
                    && matches!(
                        ast.spelling(self.source, name.symbol),
                        Some("ChildOf" | "Transform3d")
                    )
                {
                    if matches!(node.kind, Decl::Relation { .. }) {
                        engine.parent = Some(id);
                    }
                    engine.resources.insert(id, Engine::TREE);
                }
            }
        }
        if let Some(engine) = self.hir.engine.as_mut() {
            engine.ui_sites.clone_from(&ast.ui_sites);
            for (id, node) in ast.declarations() {
                if let Some(name) = decl_name(node.kind)
                    && ast.ui_sources.contains(&name.symbol)
                {
                    *engine.resources.entry(id).or_default() |= Engine::UI_COLLECTION;
                }
            }
        }
        // Variants come first: a field type such as `[T; Enum]` needs their count.
        for (id, node) in ast.declarations() {
            let (Decl::Enum { variants, .. } | Decl::State { variants, .. }) = node.kind else {
                continue;
            };
            let variants = ast.variants(variants);
            if matches!(node.kind, Decl::Enum { .. }) && variants.len() > 256 {
                self.error(
                    "E345",
                    variants[256].span,
                    "an enum has at most 256 variants",
                );
            }
            let start = self.hir.variants.len() as u32;
            for (index, name) in variants.iter().enumerate() {
                self.member(id, *name, index as u32);
                self.hir.variants.push(name.span);
                let text = self.spelling(*name).into();
                self.hir.variant_names.push(text);
            }
            self.hir.declarations[id.index()].variants = start..self.hir.variants.len() as u32;
        }
        for (id, node) in ast.declarations() {
            let start = self.hir.fields.len() as u32;
            match node.kind {
                Decl::Struct { fields, .. }
                | Decl::Relation { fields, .. }
                | Decl::Event { fields, .. } => {
                    for (at, field) in ast.fields(fields).iter().enumerate() {
                        // A buffer belongs to its component and starts empty.
                        let ty = if field.ty.buffer && matches!(node.kind, Decl::Struct { .. }) {
                            let element = self.value_type_ref(field.ty, false);
                            self.buffer_type(field.ty.span, element)
                        } else {
                            self.type_ref(field.ty, false)
                        };
                        let fid = self.field(id, field.name, ty);
                        if matches!(ty, Type::Buffer(_)) {
                            self.hir.fields[fid.index()].has_default = true;
                            self.buffer_fields.push(fid);
                        }
                        if let Some(mut expr) = field.default {
                            // `most: f32 = value` takes what the record gives to `value`.
                            while let Expr::Name(name) = ast.expression(expr).kind
                                && let Some(from) = ast.fields(fields)[..at]
                                    .iter()
                                    .position(|other| other.name.symbol == name.symbol)
                            {
                                let first = fid.index() - at;
                                self.mirrors
                                    .entry(fid.index() as u32)
                                    .or_insert((first + from) as u32);
                                let Some(default) = ast.fields(fields)[from].default else {
                                    self.diagnostics.push(
                                        Diagnostic::new(
                                            "E304",
                                            name.span,
                                            "this field has no default to fall back on",
                                        )
                                        .help("give it one: value: f32 = 3, most: f32 = value"),
                                    );
                                    break;
                                };
                                expr = default;
                            }
                            self.pending_defaults.push((fid, expr));
                            self.hir.fields[fid.index()].has_default = true;
                        }
                    }
                }
                Decl::Projection { fields, .. } => {
                    for field in ast.values(fields) {
                        let id = self.field(id, field.name.unwrap(), Type::Error);
                        self.projection_exprs[id.index()] = Some(field.value);
                    }
                }
                // An array length may have resolved a constant already.
                Decl::Function { result, .. } | Decl::Global { ty: result, .. }
                    if self.hir.declarations[id.index()].result.is_none() =>
                {
                    self.hir.declarations[id.index()].result = result.map(|ty| {
                        if ty.buffer && matches!(node.kind, Decl::Global { mutable: true, .. }) {
                            let element = self.value_type_ref(ty, false);
                            self.buffer_type(ty.span, element)
                        } else if matches!(node.kind, Decl::Global { mutable: false, .. }) {
                            self.constant_type(ty)
                        } else {
                            self.type_ref(ty, false)
                        }
                    });
                }
                _ => {}
            }
            if let Decl::MembershipEvent { query, .. } = node.kind {
                self.field(id, query, Type::Entity);
            }
            self.hir.declarations[id.index()].fields = start..self.hir.fields.len() as u32;
            if let Decl::QueryLocal { name, ty, .. } = node.kind {
                let element = self.type_ref(ty, false);
                self.hir.declarations[id.index()].name = Some(name.span);
                self.hir.declarations[id.index()].result = Some(self.buffer_type(ty.span, element));
            }
        }
        for (id, node) in ast.declarations() {
            if let Decl::Function {
                params,
                constant,
                inline,
                ..
            } = node.kind
            {
                self.hir.declarations[id.index()].constant_function = constant;
                self.has_constant_functions |= constant;
                self.hir.declarations[id.index()].inline_function = inline;
                let start = self.hir.locals.len() as u32;
                self.scope.enter();
                for param in ast.fields(params) {
                    if constant && !matches!(param.ty.mode, PassMode::Value) {
                        self.error(
                            "E311",
                            param.ty.name.span,
                            "constant functions take parameters by value",
                        );
                    }
                    let ty = self.type_ref(param.ty, true);
                    let place = Place::Addressable {
                        mutable: matches!(param.ty.mode, PassMode::Exclusive),
                        alias: !matches!(param.ty.mode, PassMode::Value),
                    };
                    self.bind(param.name, ty, place, Origin::Parameter(param.ty.mode));
                }
                self.scope.leave();
                self.hir.declarations[id.index()].parameters = start..self.hir.locals.len() as u32;
            }
        }
        for (id, node) in ast.declarations() {
            if let Decl::Function {
                name,
                operator: Some(op),
                params,
                result,
                ..
            } = node.kind
            {
                self.declare_operator(id, name, op, ast.fields(params), result.is_some());
            }
        }
    }

    fn declare_operator(
        &mut self,
        id: DeclId,
        name: Name,
        op: Binary,
        params: &[ast::Field],
        has_result: bool,
    ) {
        let types: Vec<Type> = self.hir.declarations[id.index()]
            .parameters
            .clone()
            .map(|param| self.hir.locals[param as usize].ty)
            .collect();
        if !has_result {
            self.error("E343", name.span, "an operator needs a result type")
        }
        for param in params {
            if !matches!(param.ty.mode, PassMode::Value) {
                self.error(
                    "E343",
                    param.ty.name.span,
                    "operator parameters are passed by value",
                );
            }
        }
        let (left, right) = match (op, types.as_slice()) {
            (Binary::Subtract, &[operand]) => (operand, None),
            (_, &[left, right]) => (left, Some(right)),
            _ => {
                let expected = if op == Binary::Subtract {
                    "one or two parameters"
                } else {
                    "two parameters"
                };
                self.error("E343", name.span, format!("this operator takes {expected}"));
                return;
            }
        };
        if left == Type::Error || right == Some(Type::Error) {
            return;
        }
        let user_type = |ty: Type| matches!(ty, Type::Record(_));
        if !user_type(left) && !right.is_some_and(user_type) {
            self.error(
                "E343",
                name.span,
                "an operator needs a struct operand; built-in operators cannot be redefined",
            );
            return;
        }
        let op = if right.is_none() {
            Binary::Subtract
        } else {
            op
        };
        if let Some(&first) = self.operators.get(&(op, left, right)) {
            let previous = self.hir.declarations[first.index()].name.unwrap();
            self.duplicate(name.span, previous);
            return;
        }
        self.operators.insert((op, left, right), id);
    }

    pub(super) fn member(&mut self, id: DeclId, name: Name, index: u32) {
        use std::collections::hash_map::Entry;
        match self.members.entry((id, name.symbol)) {
            Entry::Vacant(entry) => {
                entry.insert(index);
            }
            Entry::Occupied(entry) => {
                let previous = if let Decl::State { variants, .. } | Decl::Enum { variants, .. } =
                    self.ast.declaration(id).kind
                {
                    self.ast.variants(variants)[*entry.get() as usize].span
                } else {
                    self.hir.fields[*entry.get() as usize].span
                };
                self.duplicate(name.span, previous);
            }
        }
    }

    pub(super) fn field(&mut self, id: DeclId, name: Name, ty: Type) -> FieldId {
        let index = self.hir.fields.len() as u32;
        self.member(id, name, index);
        self.hir.fields.push(ir::Field {
            owner: id,
            ty,
            span: name.span,
            default: None,
            has_default: false,
            prepared: None,
            projection_value: None,
        });
        self.projection_exprs.push(None);
        FieldId(index)
    }
}
