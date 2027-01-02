//! What the compiler knows of the declarations of `engine.ecs`. Each table gives
//! a name once: the rest of the compiler matches on the enums, so a new row is an
//! error wherever it is not handled yet.
use super::*;

/// One enum per family of functions that `codegen/llvm/engine/calls.rs` writes,
/// and `EngineFunction` for all of them.
macro_rules! functions {
    ($($(#[$doc:meta])* $family:ident { $($id:ident = $name:literal),* $(,)? })*) => {
        $(
            $(#[$doc])*
            #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
            pub(crate) enum $family { $($id),* }
        )*

        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub(crate) enum EngineFunction { $($family($family)),* }

        impl EngineFunction {
            pub fn named(name: &str) -> Option<Self> {
                Some(match name {
                    $($($name => Self::$family($family::$id),)*)*
                    _ => return None,
                })
            }

            #[cfg(test)]
            const NAMES: &[&str] = &[$($($name),*),*];
        }
    };
}

functions! {
    /// The hierarchy of entities.
    Tree {
        Despawn = "despawn_tree",
    }
    /// Virtual tables and the order of rows.
    Table {
        Reorder = "reorder",
        Extent = "__engine_table_extent",
        RowsBegin = "__engine_rows_begin",
        RowsAdd = "__engine_rows_add",
        RowsNumber = "__engine_rows_number",
        RowsNext = "__engine_rows_next",
        RowsAttach = "__engine_rows_attach",
    }
    /// Events, requests and results of the interface.
    Ui {
        Default = "__engine_ui_default",
        Edit = "__engine_ui_edit",
        Number = "__engine_ui_number",
        Match = "__engine_ui_match",
        Offset = "__engine_ui_offset",
        Focus = "__engine_ui_focus",
        Index = "__engine_ui_index",
        Inspect = "__engine_ui_inspect",
        Aim = "__engine_ui_aim",
        Aimed = "__engine_ui_aimed",
        Frame = "__engine_ui_frame",
        Framed = "__engine_ui_framed",
        Command = "__engine_ui_command",
        Prevent = "__engine_ui_prevent",
        Step = "__engine_ui_step",
        Action = "__engine_ui_action",
        Full = "__engine_ui_full",
        Delta = "__engine_ui_delta",
        DeltaParent = "__engine_ui_delta_parent",
        NextResult = "__engine_ui_next_result",
        WidgetRequest = "__engine_ui_widget_request",
        Layout = "__engine_ui_layout",
        Clip = "__engine_ui_clip",
        Node = "__engine_ui_node",
        Theme = "__engine_ui_theme",
        ThemeDefault = "__engine_ui_theme_default",
    }
    /// Copies one component into an element of the interface.
    UiPart {
        FocusLeft = "__engine_ui_focus_left",
        FocusRight = "__engine_ui_focus_right",
        FocusUp = "__engine_ui_focus_up",
        FocusDown = "__engine_ui_focus_down",
        Site = "__engine_ui_site",
        Scroll = "__engine_ui_scroll",
        Control = "__engine_ui_control",
        Hover = "__engine_ui_hover",
        FocusVisible = "__engine_ui_focusvisible",
        Pressed = "__engine_ui_pressed",
        Disabled = "__engine_ui_disabled",
        Checked = "__engine_ui_checked",
        Invalid = "__engine_ui_invalid",
        Root = "__engine_ui_root",
        Look = "__engine_ui_look",
        Widget = "__engine_ui_widget",
        Selection = "__engine_ui_selection",
        RowSource = "__engine_ui_row_source",
        Explicit = "__engine_ui_explicit",
        Field = "__engine_ui_field",
        Background = "__engine_ui_background",
        Foreground = "__engine_ui_foreground",
        Border = "__engine_ui_border",
        Shadow = "__engine_ui_shadow",
        Radius = "__engine_ui_radius",
        Font = "__engine_ui_font",
        Text = "__engine_ui_text",
        Image = "__engine_ui_image",
        Icon = "__engine_ui_icon",
    }
    /// Publishes one component to the renderer.
    Scene {
        Local = "__engine_local",
        Tint = "__engine_tint",
        Glow = "__engine_glow",
        Surface = "__engine_surface",
        Parent = "__engine_parent",
        Show = "__engine_show",
        Canvas = "__engine_canvas",
        Display = "__engine_display",
        Window = "__engine_window",
        Water = "__engine_water",
        Trail = "__engine_trail",
        Particles = "__engine_particles",
        Volume = "__engine_volume",
        Shelter = "__engine_shelter",
        Contact = "__engine_contact",
        Fog = "__engine_fog",
        Avatar = "__engine_avatar",
        Animate = "__engine_animate",
        Dynamic = "__engine_dynamic",
        Instance = "__engine_instance",
        MeshPose = "__engine_mesh_pose",
        Outline = "__engine_outline",
        Mesh = "__engine_mesh",
        Text = "__engine_text",
        Light = "__engine_light",
        Point = "__engine_point",
        Spot = "__engine_spot",
        View = "__engine_view",
    }
    /// The state of a window.
    Window {
        KeepAlive = "__engine_keep_alive",
        CloseRequested = "__engine_close_requested",
        Input = "window_input",
        Wheel = "scene_wheel",
        Size = "window_size",
    }
    /// A key or a button. `Primary` reads the first window.
    Button {
        PrimaryKeyDown = "__engine_primary_key_down",
        PrimaryKeyPressed = "__engine_primary_key_pressed",
        PrimaryKeyReleased = "__engine_primary_key_released",
        KeyDown = "key_down",
        KeyPressed = "key_pressed",
        KeyReleased = "key_released",
        MouseDown = "mouse_down",
        MousePressed = "mouse_pressed",
        MouseReleased = "mouse_released",
        SceneDown = "scene_down",
        ScenePressed = "scene_pressed",
        SceneReleased = "scene_released",
    }
    /// The target of an exclusive relation, or the entity.
    Follow {
        Parent = "pose_parent",
        Shape = "__engine_shape_of",
    }
    /// Pure functions, also evaluated by the compiler.
    Rotation {
        Euler = "rotation_euler",
        LookAt = "look_at",
    }
    /// Questions about a `MeshData`.
    MeshQuery {
        Hit = "__engine_mesh_hit",
        Near = "__engine_mesh_near",
        Box = "__engine_mesh_box",
    }
    /// Reads an embedded model.
    MeshFile {
        Load = "__engine_mesh_load",
        Bone = "__engine_mesh_bone",
    }
    /// Changes a `MeshData`.
    MeshTool {
        Cut = "mesh_cut",
        Refine = "mesh_refine",
        Rims = "__engine_mesh_rims",
        Relax = "mesh_relax",
        Append = "mesh_append",
        Tube = "mesh_tube",
        Point = "__engine_mesh_point",
        At = "__engine_mesh_at",
        Bake = "__engine_mesh_bake",
    }
    /// Reads an embedded picture.
    Picture {
        Texel = "__engine_texel",
    }
}

impl Button {
    /// The form of a keyboard function that reads the first window.
    pub fn primary(self) -> Option<Self> {
        Some(match self {
            Self::KeyDown => Self::PrimaryKeyDown,
            Self::KeyPressed => Self::PrimaryKeyPressed,
            Self::KeyReleased => Self::PrimaryKeyReleased,
            _ => return None,
        })
    }
}

/// A plain enum whose variants have a name in `engine.ecs`.
macro_rules! declarations {
    ($(#[$doc:meta])* $table:ident { $($id:ident = $name:literal),* $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub(crate) enum $table { $($id),* }

        impl $table {
            const NAMES: &[&str] = &[$($name),*];

            pub fn named(name: &str) -> Option<Self> {
                Some(match name {
                    $($name => Self::$id,)*
                    _ => return None,
                })
            }
        }
    };
}

declarations! {
    /// The systems that the renderer runs itself.
    Work {
        Sync = "__engine_sync",
        Meshes = "__engine_meshes",
        Lights = "__engine_lights",
        Views = "__engine_views",
        Events = "__engine_events",
        Close = "__engine_close",
        Input = "__engine_snapshot_input",
        Size = "__engine_snapshot_size",
        Topology = "__engine_topology",
        Transforms = "__engine_transforms",
        Restyle = "__engine_restyle",
        Surfaces = "__engine_surfaces",
        Ui = "__engine_ui",
        UiResults = "__engine_ui_results_work",
        UiDispatch = "__engine_ui_dispatch",
        Visibility = "__engine_visibility",
    }
}

declarations! {
    /// The other declarations that the compiler treats apart.
    Known {
        ColorLerp = "__color_lerp",
        ColorScale = "__color_scale",
        Texel = "__engine_texel",
        Material = "Material",
        Shape = "__Shape",
        SpawnParticleBurst = "SpawnParticleBurst",
        PlaySound = "PlaySound",
        SpatialSound = "SpatialSound",
        AudioListener = "AudioListener",
        Transform3d = "Transform3d",
        Text3d = "Text3d",
        Visible = "Visible",
        CameraCanvas = "CameraCanvas",
        Camera3d = "Camera3d",
        View = "View",
        DirectionalLight = "DirectionalLight",
        PointLight = "PointLight",
        Water = "Water",
        ParticleEmitter = "ParticleEmitter",
        ParticleVolume = "ParticleVolume",
        ShelterBox = "ShelterBox",
        Fog = "Fog",
        ContactShadow = "ContactShadow",
        Trail = "Trail",
        Avatar = "Avatar",
        MeshData = "MeshData",
        MeshPose = "MeshPose",
        Outline = "Outline",
        ShapeOf = "ShapeOf",
        SpotLight = "SpotLight",
        Bloom = "Bloom",
        NoShadowCast = "NoShadowCast",
        Color = "Color",
        RenderLayers = "RenderLayers",
        UiFlex = "UiFlex",
        UiPosition = "UiPosition",
        UiNode = "UiNode",
        UiRoot = "UiRoot",
        UiLength = "UiLength",
        UiPaint = "UiPaint",
        Pixels = "__engine_pixels",
        Paint = "__engine_paint",
        UiLayout = "UiLayout",
        UiClip = "UiClip",
        HoverEnter = "HoverEnter",
        HoverLeave = "HoverLeave",
        UiRowSource = "UiRowSource",
        UiScroll = "UiScroll",
        UiControl = "UiControl",
        UiWidget = "__UiWidget",
        UiText = "UiText",
        UiImage = "UiImage",
        UiIcon = "UiIcon",
        WindowInput = "WindowInput",
        WindowSize = "WindowSize",
        Window = "Window",
        KeepAlive = "KeepAlive",
        UiLook = "__UiLook",
        UiExplicit = "__UiExplicit",
        UiTablePort = "__UiTablePort",
        Animator = "Animator",
        CameraDisplay = "CameraDisplay",
    }
}

impl Known {
    /// What a change of this component makes the renderer rebuild.
    pub fn dirties(self) -> u16 {
        match self {
            Self::ColorLerp
            | Self::ColorScale
            | Self::Texel
            | Self::Material
            | Self::SpawnParticleBurst
            | Self::PlaySound
            | Self::SpatialSound
            | Self::AudioListener
            | Self::Pixels
            | Self::Paint
            | Self::UiLayout
            | Self::UiClip
            | Self::HoverEnter
            | Self::HoverLeave
            | Self::WindowInput
            | Self::WindowSize => 0,
            Self::Shape | Self::Text3d | Self::Bloom | Self::NoShadowCast | Self::Color => {
                Engine::MESHES_DIRTY
            }
            Self::Transform3d | Self::RenderLayers => Engine::PLACED_DIRTY,
            Self::Visible => Engine::VISIBLE_DIRTY,
            Self::CameraCanvas | Self::Camera3d => Engine::SYNC_MASK | Engine::VIEWS_DIRTY,
            Self::View | Self::CameraDisplay => Engine::VIEWS_DIRTY,
            Self::DirectionalLight
            | Self::PointLight
            | Self::Fog
            | Self::ContactShadow
            | Self::SpotLight => Engine::LIGHTS_DIRTY,
            Self::Water
            | Self::ParticleEmitter
            | Self::ParticleVolume
            | Self::ShelterBox
            | Self::Trail
            | Self::Avatar
            | Self::MeshData
            | Self::MeshPose
            | Self::Outline
            | Self::ShapeOf
            | Self::Animator => Engine::SURFACES_DIRTY,
            Self::UiFlex
            | Self::UiPosition
            | Self::UiNode
            | Self::UiRoot
            | Self::UiLength
            | Self::UiPaint
            | Self::UiRowSource
            | Self::UiScroll
            | Self::UiControl
            | Self::UiWidget
            | Self::UiText
            | Self::UiImage
            | Self::UiIcon
            | Self::UiLook
            | Self::UiExplicit
            | Self::UiTablePort => Engine::UI_DIRTY,
            Self::Window | Self::KeepAlive => Engine::SYNC_MASK,
        }
    }
}

/// The declaration behind each row of a table. A program without `use engine` or
/// with a part of the libraries lacks some.
pub(crate) struct Slots<const N: usize>([Option<DeclId>; N]);

impl<const N: usize> Default for Slots<N> {
    fn default() -> Self {
        Self([None; N])
    }
}

#[derive(Default)]
pub(crate) struct Engine {
    pub surfaces: Vec<Surface>,
    /// The resource fields that surfaces read, in the order of their words.
    pub world: Vec<(DeclId, super::Type)>,
    /// Some surface reads the time.
    pub animated: bool,
    /// The surfaces of mesh parts, by number, with their values.
    pub materials: Vec<(usize, crate::semantic::Data)>,
    pub bindings: Vec<UiBinding>,
    pub meshes: [Option<DeclId>; Self::PRIMITIVES.len()],
    /// The meshes of the program. Their numbers follow the primitives.
    pub shapes: std::rc::Rc<[std::rc::Rc<crate::geometry::Custom>]>,
    pub parent: Option<DeclId>,
    pub anchor: Option<Span>,
    pub ui_sites: Vec<Span>,
    pub resources: std::collections::HashMap<DeclId, u16>,
    pub functions: std::collections::HashMap<DeclId, EngineFunction>,
    known: Slots<{ Known::NAMES.len() }>,
    works: Slots<{ Work::NAMES.len() }>,
}

#[cfg_attr(
    not(feature = "native"),
    allow(dead_code, reason = "shared frontend data used by native lowering")
)]
impl Engine {
    /// `anchor` is the `use engine` of the program.
    pub fn new(anchor: Option<Span>) -> Self {
        Self {
            anchor,
            ..Self::default()
        }
    }

    /// The mesh that a `__Shape` value names.
    pub fn shape_of(
        &self,
        constants: &[Constant],
        fields: &[ConstantId],
        value: ConstantId,
    ) -> Option<usize> {
        let Constant::Record { fields: range, .. } = &constants[value.index()] else {
            return None;
        };
        match constants[fields[range.start as usize].index()] {
            Constant::Int(id) => usize::try_from(id).ok(),
            _ => None,
        }
    }

    /// The bounding sphere of a mesh of the program, zero for primitives.
    pub fn sphere(&self, mesh: usize) -> [f32; 4] {
        mesh.checked_sub(Self::PRIMITIVES.len())
            .and_then(|index| self.shapes.get(index))
            .map_or([0.; 4], |shape| {
                let [x, y, z] = shape.fine.center;
                [x, y, z, shape.fine.radius]
            })
    }

    pub const LOCAL_LIGHTS: u16 = 1;
    pub const SHADOWS: u16 = 2;
    pub const WATER: u16 = 8;
    pub const PARTICLES: u16 = 32;
    pub const CANVAS: u16 = 64;
    pub const VISIBLE: u16 = 128;
    pub const TRAIL: u16 = 16;
    pub const BLOOM: u16 = 4;
    pub const FOG: u16 = 256;
    pub const CONTACTS: u16 = 512;
    pub const PRIMITIVES: [(&str, &str); 6] = [
        ("Cube", "BoxMesh"),
        ("Cylinder", "CylinderMesh"),
        ("Sphere", "SphereMesh"),
        ("Torus", "TorusMesh"),
        ("Cone", "ConeMesh"),
        ("TriangularPrism", "TriangularPrismMesh"),
    ];

    // Window, meshes, lights, views, local transforms and tree topology.
    pub const SYNC_MASK: u16 = 1;
    pub const MESHES_DIRTY: u16 = 2;
    pub const LIGHTS_DIRTY: u16 = 4;
    pub const VIEWS_DIRTY: u16 = 8;
    /// Everything that has a place.
    pub const PLACED_DIRTY: u16 =
        Self::MESHES_DIRTY | Self::LIGHTS_DIRTY | Self::VIEWS_DIRTY | Self::SURFACES_DIRTY;
    pub const LOCAL: u16 = 16;
    pub const TREE: u16 = 32 | Self::LOCAL | 14 | Self::SURFACES_DIRTY;
    /// Water, trails and particles: rebuilt apart from mesh instances.
    pub const SURFACES_DIRTY: u16 = 256;
    /// A store into Visible: refresh flags, then propagate them.
    pub const VISIBLE_DIRTY: u16 = 4096;
    /// A surface: send its values to the table of materials.
    pub const PAINT: u16 = 8192;
    pub const UI_COLLECTION: u16 = 2048;
    pub const UI_DIRTY: u16 = 512;
    /// A store into Color or Bloom: patch the instance's style in place.
    pub const STYLE: u16 = 128;

    /// The declaration of `engine.ecs`, when the program has it.
    pub fn id(&self, known: Known) -> Option<DeclId> {
        self.known.0[known as usize]
    }

    pub fn work(&self, work: Work) -> Option<DeclId> {
        self.works.0[work as usize]
    }

    /// The declaration of a function of the engine.
    pub fn declared(&self, function: EngineFunction) -> Option<DeclId> {
        let mut all = self.functions.iter();
        all.find(|&(_, &other)| other == function)
            .map(|(&id, _)| id)
    }

    /// Record a declaration of `engine.ecs` that the compiler knows by name.
    pub fn declare(&mut self, id: DeclId, name: &str) {
        if let Some(function) = EngineFunction::named(name) {
            self.functions.insert(id, function);
        }
        if let Some(work) = Work::named(name) {
            self.works.0[work as usize] = Some(id);
        }
        let primitive = Self::PRIMITIVES.iter().position(|&(_, tag)| tag == name);
        let known = Known::named(name);
        if let Some(index) = primitive {
            self.meshes[index] = Some(id);
        }
        if let Some(known) = known {
            self.known.0[known as usize] = Some(id);
        }
        let dirties = match known {
            Some(known) => known.dirties(),
            None if primitive.is_some() => Self::MESHES_DIRTY,
            None if name.starts_with("Ui") => Self::UI_DIRTY,
            None => 0,
        };
        if dirties != 0 {
            self.resources.insert(id, dirties);
        }
    }

    /// Whether the renderer runs this system itself.
    pub fn is_host_work(&self, id: DeclId) -> bool {
        self.works.0.contains(&Some(id)) || self.surfaces.iter().any(|s| s.works.contains(&id))
    }

    /// The surface with this component, by number.
    pub fn surface(&self, component: DeclId) -> Option<usize> {
        self.surfaces.iter().position(|s| s.component == component)
    }

    pub fn hierarchy(&self) -> bool {
        self.work(Work::Topology).is_some()
    }

    pub fn snapshot(&self, id: DeclId) -> bool {
        self.id(Known::WindowInput) == Some(id)
            || self.id(Known::WindowSize) == Some(id)
            || self.id(Known::UiRowSource) == Some(id)
            || [Known::UiLayout, Known::UiClip]
                .map(|known| self.id(known))
                .contains(&Some(id))
    }

    pub fn snapshot_observed(&self, hir: &Hir, work: Work) -> bool {
        let id = if work == Work::Input {
            self.id(Known::WindowInput)
        } else {
            self.id(Known::WindowSize)
        };
        self.component_observed(hir, id)
    }

    pub fn component_observed(&self, hir: &Hir, id: Option<DeclId>) -> bool {
        if id.is_none() {
            return false;
        }
        hir.terms.iter().any(|term| {
            Some(term.span) != self.anchor
                && matches!(term.selector, Match::Component(component) if Some(component) == id)
        }) || hir.analysis.effects.iter().any(|effect| {
            Some(effect.span) != self.anchor
                && matches!(effect.kind, EffectKind::Access(index, _) | EffectKind::Observe(index)
                    if hir.analysis.accesses[index.index()].root.resource() == id)
        })
    }

    pub fn changes(&self, hir: &Hir, work: DeclId) -> u16 {
        hir.effects(hir.analysis.bodies[work.index()].effects.clone())
            .fold(0, |flags, effect| {
                let EffectKind::Access(path, AccessMode::Write) = effect.kind else {
                    return flags;
                };
                let resource = hir.analysis.accesses[path.index()].root.resource();
                let mask = resource
                    .and_then(|id| self.resources.get(&id))
                    .copied()
                    .unwrap_or(0);
                flags
                    | if mask == Self::TREE {
                        Self::LOCAL
                    } else {
                        mask
                    }
            })
    }

    pub fn rotation(&self, id: DeclId) -> Option<Rotation> {
        match self.functions.get(&id)? {
            EngineFunction::Rotation(rotation) => Some(*rotation),
            _ => None,
        }
    }

    pub fn input_kind(&self, function: DeclId) -> u8 {
        use Button::*;
        match self.functions.get(&function) {
            Some(EngineFunction::Button(button)) => match button {
                KeyDown | KeyPressed | KeyReleased => 1,
                PrimaryKeyDown | PrimaryKeyPressed | PrimaryKeyReleased => 1,
                MouseDown | MousePressed | MouseReleased => 2,
                SceneDown | ScenePressed | SceneReleased => 2,
            },
            Some(EngineFunction::Window(window)) => match window {
                Window::Input | Window::Wheel => 4,
                Window::Size => 8,
                Window::KeepAlive | Window::CloseRequested => 0,
            },
            _ => 0,
        }
    }

    /// The input that functions of the engine library read for the program,
    /// such as the window size in `project_to_view`.
    pub fn library_input(&self, hir: &Hir) -> u8 {
        let effects = &hir.analysis.effects;
        effects.iter().fold(0, |bits, effect| {
            let (EffectKind::EngineInput, Some((call, mut from))) = (effect.kind, effect.via)
            else {
                return bits;
            };
            if Some(hir.values[call.index()].span) == self.anchor {
                return bits;
            }
            while let Some((_, next)) = effects[from.index()].via {
                from = next;
            }
            let Site::Value(site) = effects[from.index()].site else {
                return bits;
            };
            match hir.values[site.index()].operation {
                Operation::Call(function, _) => bits | self.input_kind(function),
                _ => bits,
            }
        })
    }

    /// Whether a component or relation belongs to the program alone: adding or
    /// removing it changes no link, pose, material or view.
    pub fn ignores(&self, hir: &Hir, id: DeclId) -> bool {
        self.resources.get(&id).is_none_or(|&mask| mask == 0)
            && !hir.library_names.contains_key(&id.index())
    }

    pub fn can_open_window(&self, hir: &Hir) -> bool {
        let Some(window) = self.id(Known::Window) else {
            return false;
        };
        Self::can_have_component(hir, window)
    }

    pub fn render_effects(&self, hir: &Hir) -> u16 {
        let local = [self.id(Known::PointLight), self.id(Known::SpotLight)]
            .into_iter()
            .flatten()
            .any(|id| Self::can_have_component(hir, id));
        let shadows = [
            (self.id(Known::DirectionalLight), 3),
            (self.id(Known::SpotLight), 5),
        ]
        .into_iter()
        .any(|(id, field)| {
            id.is_some_and(|id| {
                Self::field_can_match(hir, id, field, |value| {
                    !matches!(value, Constant::Bool(false))
                })
            })
        });
        let bloom = self.id(Known::Bloom).is_some_and(|id| {
            Self::field_can_match(hir, id, 1, |value| !matches!(value, Constant::F32(0.0)))
        });
        (u16::from(local) * Self::LOCAL_LIGHTS)
            | (u16::from(shadows) * Self::SHADOWS)
            | (u16::from(
                self.id(Known::Water)
                    .is_some_and(|id| Self::can_have_component(hir, id)),
            ) * Self::WATER)
            | (u16::from(
                self.id(Known::Trail)
                    .is_some_and(|id| Self::can_have_component(hir, id)),
            ) * Self::TRAIL)
            | (u16::from(
                self.id(Known::SpawnParticleBurst).is_some_and(|id| {
                    hir.flows
                        .iter()
                        .any(|node| matches!(node.kind, Flow::Emit(event, _, _) if event == id))
                }) || [
                    self.id(Known::ParticleEmitter),
                    self.id(Known::ParticleVolume),
                ]
                .into_iter()
                .flatten()
                .any(|id| Self::can_have_component(hir, id)),
            ) * Self::PARTICLES)
            | (u16::from(
                self.id(Known::Visible)
                    .is_some_and(|id| Self::can_have_component(hir, id)),
            ) * Self::VISIBLE)
            | (u16::from(
                self.id(Known::CameraCanvas)
                    .is_some_and(|id| Self::can_have_component(hir, id)),
            ) * Self::CANVAS)
            | (u16::from(
                self.id(Known::ContactShadow)
                    .is_some_and(|id| Self::can_have_component(hir, id)),
            ) * Self::CONTACTS)
            | (u16::from(
                self.id(Known::Fog)
                    .is_some_and(|id| Self::can_have_component(hir, id)),
            ) * Self::FOG)
            | (u16::from(bloom) * Self::BLOOM)
    }

    fn field_can_match(
        hir: &Hir,
        component: DeclId,
        offset: usize,
        matches: impl Fn(&Constant) -> bool,
    ) -> bool {
        let field = FieldId(hir.declarations[component.index()].fields.start + offset as u32);
        Self::can_have_matching_component(hir, component, Some(field), |entry| {
            let Some(value) = entry.value else {
                return true;
            };
            let Constant::Record { fields, .. } = &hir.constants[value.index()] else {
                return true;
            };
            matches(&hir.constants[hir.constant_fields[fields.start as usize + offset].index()])
        })
    }

    pub fn can_have_component(hir: &Hir, component: DeclId) -> bool {
        Self::can_have_matching_component(hir, component, None, |_| true)
    }

    fn can_have_matching_component(
        hir: &Hir,
        component: DeclId,
        field: Option<FieldId>,
        matches: impl Fn(&InitialEntry) -> bool,
    ) -> bool {
        let has_component = |index: usize| {
            let entries = hir.declarations[index].initial_entries.clone();
            hir.initial_entries[entries.start as usize..entries.end as usize]
                .iter()
                .any(|entry| entry.key == StaticKey::Component(component) && matches(entry))
        };
        hir.declaration_info.iter().enumerate().any(|(index, decl)| {
            matches!(decl.kind, DeclarationKind::Entity) && has_component(index)
        }) || hir.analysis.bodies.iter()
            .filter(|body| body.boundary.is_some())
            .flat_map(|body| hir.effects(body.effects.clone()))
            .any(|effect| match effect.kind {
                EffectKind::Structure(Structural::Reserve(prefab)) => {
                    prefab.is_some_and(|id| has_component(id.index()))
                        || matches!(effect.site, Site::Value(value) if
                            matches!(&hir.values[value.index()].operation, Operation::Spawn(_, entries) if
                                hir.entries[entries.start as usize..entries.end as usize]
                                    .iter().any(|entry| entry.key == Key::Component(component))))
                }
                EffectKind::Structure(Structural::Add(access)) => {
                    hir.analysis.accesses[access.index()].root.resource() == Some(component)
                }
                EffectKind::Access(access, AccessMode::Write) if field.is_some() => {
                    let path = &hir.analysis.accesses[access.index()];
                    path.root.resource() == Some(component)
                        && path.fields.first().is_none_or(|written| Some(*written) == field)
                }
                _ => false,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name with a typing error would leave the function with its placeholder body.
    #[test]
    fn every_name_is_declared_by_the_engine() {
        let source = crate::syntax::engine::SOURCE;
        let known = [EngineFunction::NAMES, Work::NAMES, Known::NAMES];
        for name in known.into_iter().flatten() {
            let declared = [
                "fn",
                "system",
                "struct",
                "tag",
                "event",
                "relation",
                "exclusive relation",
            ]
            .iter()
            .any(|kind| {
                source
                    .match_indices(&format!("{kind} {name}"))
                    .any(|(at, text)| {
                        !source[at + text.len()..]
                            .starts_with(|c: char| c == '_' || c.is_alphanumeric())
                    })
            });
            assert!(declared, "{name}");
        }
    }
}
