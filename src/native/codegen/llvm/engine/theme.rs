//! Map the built-in theme to the engine ABI. Validate one instance of each
//! nested type. The C arrays for button, badge and tabs variants correspond to
//! named RECS records with four consecutive recipes.
use super::super::Gen;
use super::super::cg::*;
use crate::ir::Type;
use std::collections::BTreeSet;

impl Gen<'_> {
    pub(in super::super) fn theme_call(&mut self, theme: Type, place: L, id: V, builtin: bool) {
        let (palette, palette_ty) = self.engine_member(theme, place, 0);
        let (font, font_ty) = self.engine_member(theme, place, 1);
        let (family, _) = self.engine_member(font_ty, font, 0);
        let (metrics, metrics_ty) = self.engine_member(theme, place, 2);
        let (recipes, recipes_ty) = self.engine_member(theme, place, 3);
        if !self.services.theme_checked {
            let mut checked = BTreeSet::new();
            let target = self.named("ui_theme");
            for (ty, name) in [
                (palette_ty, "palette"),
                (metrics_ty, "metrics"),
                (recipes_ty, "recipes"),
            ] {
                let field = self.field_ty(target, name);
                self.theme_layout(ty, name, field, &mut checked);
            }
            self.services.theme_checked = true;
        }
        // RECS owns a string before its numeric fields. The engine keeps a
        // pointer after them and copies authored family names into node storage.
        let typography = self.named("ui_typography");
        let numbers = self.temp(typography);
        self.clear(numbers);
        for i in 1..13 {
            let (field, _) = self.engine_member(font_ty, font, i);
            let value = self.load(field);
            let target = self.field_at(numbers, i - 1);
            self.assign(target, value);
        }
        let data = self.load(self.member(family, "data"));
        let length = self.load(self.member(family, "length"));
        let args = [
            id,
            self.bool(builtin),
            self.addr(palette),
            self.addr(numbers),
            self.addr(metrics),
            self.addr(recipes),
            data,
            length,
        ];
        self.call("ui_set_theme", &args);
    }

    /// The type of a named field.
    pub(in super::super) fn field_ty(&self, ty: Ty, field: &str) -> Ty {
        let Kind::Struct(id) = *self.kind(ty) else {
            panic!("not a struct")
        };
        self.ir.structs[id as usize]
            .fields
            .iter()
            .find(|(name, _)| name == field)
            .unwrap_or_else(|| panic!("no field {field}"))
            .1
    }

    /// A field by position.
    pub(in super::super) fn field_at(&self, place: L, index: usize) -> L {
        let Kind::Struct(id) = *self.kind(place.t) else {
            panic!("not a struct")
        };
        let name = self.ir.structs[id as usize].fields[index].0.clone();
        self.member(place, &name)
    }

    /// Check that a RECS record has the layout of an engine theme part.
    fn theme_layout(
        &mut self,
        ty: Type,
        target: &str,
        target_ty: Ty,
        checked: &mut BTreeSet<usize>,
    ) {
        let Type::Record(owner) = ty else {
            unreachable!("theme records")
        };
        if !checked.insert(owner.index()) {
            return;
        }
        let name = target.rsplit('.').next().unwrap();
        let fields = match name {
            "palette" => {
                "canvas surface raised border text muted accent on_accent focus success on_success warning on_warning danger on_danger"
            }
            "metrics" => {
                "control_height compact_height icon_size border_width focus_width focus_offset panel_radius control_radius panel_padding control_padding gap overlay_shadow"
            }
            "recipes" => {
                "panel button input checkbox toggle slider badge progress separator modal menu tooltip divider row swatch tabs"
            }
            "button" | "badge" | "tabs" => "[0] [1] [2] [3]",
            "panel" => "base hover focus_visible pressed disabled checked invalid",
            "base" => "background color border shadow radius padding gap height font",
            "font" => "size weight line_height",
            "padding" | "width" => "v",
            "border" if target.ends_with(".base.border") => "width color",
            "shadow" | "overlay_shadow" => "x y blur color",
            "hover" | "focus_visible" | "pressed" | "disabled" | "checked" | "invalid" => {
                "background color opacity outline mask shadow"
            }
            "canvas" => "r g b a",
            _ => unreachable!("unexpected theme record {target}"),
        };
        let layout = self.module.layouts.get(ty);
        assert!(!layout.owned, "theme {target} owns storage");
        assert_eq!(
            layout.size,
            self.size_of(target_ty),
            "theme size of {target}"
        );
        let members = self.module.records[owner.index()].clone();
        // An array of four floats stands for four float members.
        let parts: Vec<(String, Ty, u64)> = if fields == "v" {
            let element = self.pointee(self.field_ty(target_ty, "v"));
            let size = self.size_of(element);
            (0..4)
                .map(|i| (format!("{target}.v[{i}]"), element, i * size))
                .collect()
        } else if fields.starts_with('[') {
            let element = self.pointee(target_ty);
            let size = self.size_of(element);
            (0..4)
                .map(|i| (format!("{target}[{i}]"), element, i * size))
                .collect()
        } else {
            fields
                .split_whitespace()
                .map(|field| {
                    let t = self.field_ty(target_ty, field);
                    (
                        format!("{target}.{field}"),
                        t,
                        self.offset_of(target_ty, field),
                    )
                })
                .collect()
        };
        assert_eq!(members.len(), parts.len(), "theme fields of {target}");
        for (raw, (path, part, at)) in members.zip(parts) {
            let expected = self.module.layouts.offsets[raw as usize];
            assert_eq!(u64::from(expected), at, "theme offset of {path}");
            let field = self.module.field_types[raw as usize];
            if matches!(field, Type::Record(_)) {
                self.theme_layout(field, &path, part, checked);
            } else {
                let recs = self.rty(field);
                assert_eq!(recs, part, "theme type of {path}");
            }
        }
    }
}
