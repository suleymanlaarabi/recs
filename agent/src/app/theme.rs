//! The design system: one palette, two fonts, one scale of spacing, and the
//! few pieces that every screen shares. Colors live in `theme.json`.
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size, Theme, ThemeRegistry, h_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, AssetSource, Div, FontWeight, Hsla, SharedString, div, px, rems};
use std::borrow::Cow;

pub use gpui_kit::assets::IconName;

/// The width of a column of text that stays easy to read.
pub const COLUMN: f32 = 760.0;
pub const RAIL: f32 = 52.0;
pub const BAR: f32 = 48.0;

gpui_kit::assets::icon_assets!(
    Extra,
    [
        ArrowUp,
        BookOpen,
        Brain,
        Bug,
        Check,
        ChevronDown,
        ChevronRight,
        Circle,
        CircleCheck,
        CircleDashed,
        CircleX,
        CodeXml,
        Copy,
        Crosshair,
        Download,
        Ellipsis,
        Eye,
        FileText,
        FolderOpen,
        Gamepad2,
        Globe,
        Grid2x2,
        House,
        Image,
        ListChecks,
        ListX,
        LogIn,
        LogOut,
        Maximize2,
        Minimize2,
        Minus,
        Monitor,
        Music,
        Package,
        Pause,
        Pencil,
        PersonStanding,
        Play,
        Plus,
        Redo2,
        RotateCcwClock,
        RotateCw,
        Scale,
        ShieldCheck,
        SlidersHorizontal,
        Sparkles,
        Square,
        SquareDashed,
        StepForward,
        Trash,
        TriangleAlert,
        Undo2,
        Wrench,
        X
    ]
);

/// The icons of Forge, then those that the components draw.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        match Extra.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut all = Extra.list(path)?;
        all.extend(gpui_kit::assets::Assets.list(path)?);
        Ok(all)
    }
}

pub fn init(cx: &mut App) {
    let fonts: [&'static [u8]; 4] = [
        include_bytes!("../../fonts/InstrumentSans-Regular.ttf"),
        include_bytes!("../../fonts/InstrumentSans-Medium.ttf"),
        include_bytes!("../../fonts/InstrumentSans-SemiBold.ttf"),
        include_bytes!("../../fonts/JetBrainsMono-Regular.ttf"),
    ];
    cx.text_system()
        .add_fonts(fonts.map(Cow::Borrowed).into())
        .expect("the fonts are in the binary");
    ThemeRegistry::global_mut(cx)
        .load_themes_from_str(include_str!("theme.json"))
        .expect("the theme is in the binary");
    let theme = ThemeRegistry::global(cx).themes()["Forge"].clone();
    Theme::update(cx, |current| current.apply_config(&theme));
}

/// A name or a title.
pub fn title(text: impl Into<SharedString>, size: f32) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(size))
        .line_height(rems(size / 16.0 * 1.3))
        .child(text.into())
}

pub fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

pub fn icon(name: IconName, color: Hsla) -> AnyElement {
    Icon::new(name)
        .with_size(Size::Size(px(16.0)))
        .text_color(color)
        .flex_none()
        .into_any_element()
}

/// A quiet button that is only an icon. Its name is in the tooltip.
pub fn tool(
    id: impl Into<gpui_kit::ElementId>,
    name: IconName,
    what: impl Into<SharedString>,
) -> Button {
    let what = what.into();
    Button::new(id)
        .ghost()
        .icon(Icon::new(name))
        .accessibility_label(what.clone())
        .tooltip(what)
}

/// An icon, then text that wraps beside it.
pub fn line(name: IconName, color: Hsla, text: impl Into<SharedString>) -> Div {
    h_flex()
        .items_start()
        .gap_2()
        .child(div().pt(px(3.0)).child(icon(name, color)))
        .child(div().flex_1().min_w_0().child(text.into()))
}
