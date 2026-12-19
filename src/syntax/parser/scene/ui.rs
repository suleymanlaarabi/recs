use super::*;

impl<T: TokenStream> Parser<'_, T> {
    fn ui_record(&mut self, span: Span, name: &'static str, values: &[ExprId]) -> ExprId {
        let ty = Some(self.known_name(name, span));
        let fields = self.ast.values.store(
            values
                .iter()
                .map(|&value| ValueField { name: None, value })
                .collect::<Vec<_>>(),
        );
        self.node(span, Expr::Record { ty, fields })
    }

    fn ui_paint(&mut self, value: ExprId) -> ExprId {
        let Node { span, kind } = *self.ast.expression(value);
        let span = if span.file == self.file {
            span
        } else {
            self.ast.ui.unwrap()
        };
        if let Expr::Record {
            ty: Some(name),
            fields,
        } = kind
            && self.is(name, "Color")
        {
            let ty = Some(self.known_name("UiPaint", span));
            return self.node(span, Expr::Record { ty, fields });
        }
        value
    }

    fn ui_nonnegative(&mut self, value: ExprId) {
        let node = self.ast.expression(value);
        if matches!(node.kind, Expr::Unary{op:Unary::Negate,arg} if matches!(self.ast.expression(arg).kind,Expr::Number(_)))
        {
            self.issue(node.span, "this UI value must be nonnegative");
        }
    }

    fn ui_edges(&mut self, value: ExprId, ty: &'static str, negative: bool) -> ExprId {
        let Node { span, kind } = *self.ast.expression(value);
        let span = if span.file == self.file {
            span
        } else {
            self.ast.ui.unwrap()
        };
        let args = match kind {
            Expr::Record { ty: None, fields }
                if self.ast.values(fields).iter().all(|v| v.name.is_none()) =>
            {
                self.ast
                    .values(fields)
                    .iter()
                    .map(|v| v.value)
                    .collect::<Vec<_>>()
            }
            Expr::Record { .. } => return value,
            _ => vec![value],
        };
        if !negative {
            for &arg in &args {
                self.ui_nonnegative(arg);
            }
        }
        let count = if ty == "UiGap" { 2 } else { 4 };
        // Preserve single evaluation even when a dynamic argument has effects.
        let helper = match (ty, args.len()) {
            ("UiEdges", 1) => Some("__engine_all_edges"),
            ("UiEdges", 2) => Some("__engine_edges"),
            ("UiCorners", 1) => Some("__engine_corners"),
            ("UiGap", 1) => Some("__engine_gaps"),
            _ => None,
        };
        if let Some(helper) = helper {
            return self.call_scene(span, helper, args);
        }
        if args.len() != count {
            self.issue(span, "invalid number of values for UI shorthand");
            return value;
        }
        self.ui_record(span, ty, &args)
    }

    pub(super) fn ui_value(
        &mut self,
        component: Name,
        field: Option<Name>,
        value: ExprId,
    ) -> ExprId {
        let Node { span, kind } = *self.ast.expression(value);
        let span = if span.file == self.file {
            span
        } else {
            self.ast.ui.unwrap()
        };
        let Some(field) = field else {
            let border = self.is(component, "UiBorder");
            if (border || self.is(component, "UiShadow"))
                && let Expr::Record { ty: None, fields } = kind
            {
                let mut args = self
                    .ast
                    .values(fields)
                    .iter()
                    .map(|v| v.value)
                    .collect::<Vec<_>>();
                if args.len() != if border { 2 } else { 4 } {
                    self.issue(span, "invalid border or shadow shorthand");
                    return value;
                }
                if border {
                    args[0] = self.ui_edges(args[0], "UiEdges", false);
                } else {
                    self.ui_nonnegative(args[2]);
                }
                let last = args.last_mut().unwrap();
                *last = self.ui_paint(*last);
                return self.ui_record(span, if border { "UiBorder" } else { "UiShadow" }, &args);
            }
            return value;
        };
        let is = |key| self.is(field, key);
        if self.is(component, "UiSize") && !is("aspect_ratio")
            || self.is(component, "UiPosition") && !is("position") && !is("z_index")
            || self.is(component, "UiFlexItem") && is("basis")
        {
            if let Expr::Name(name) = kind
                && (self.is(name, "Auto") || self.is(name, "None"))
            {
                if self.is(name, "None") != (is("max_width") || is("max_height"))
                    || is("min_width")
                    || is("min_height")
                {
                    self.issue(span, "invalid length keyword");
                }
                return self.ui_record(span, "UiLength", &[]);
            }
            let offset = self.is(component, "UiPosition");
            if matches!(kind,Expr::Record{ty:Some(n),..} if self.is(n,"UiLength")) {
                return value;
            }
            if let Expr::Call { callee, args } = kind
                && matches!(self.ast.expression(callee).kind,Expr::Name(n) if self.is(n,"percent"))
            {
                if !offset && let [v] = self.ast.args(args) {
                    self.ui_nonnegative(*v);
                }
                return value;
            }
            if !offset {
                self.ui_nonnegative(value);
            }
            return value;
        }
        if self.is(component, "UiSpacing") {
            return self.ui_edges(value, "UiEdges", is("margin"));
        }
        if self.is(component, "UiRadius") {
            return self.ui_edges(value, "UiCorners", false);
        }
        if self.is(component, "UiFlex") && is("gap") {
            return self.ui_edges(value, "UiGap", false);
        }
        if ["UiBackground", "UiForeground", "UiImage"]
            .iter()
            .any(|c| self.is(component, c))
            && (is("color") || is("tint"))
        {
            return self.ui_paint(value);
        }
        if ![
            "UiFlex",
            "UiFlexItem",
            "UiAppearance",
            "UiPosition",
            "UiFont",
            "UiImage",
            "UiText",
            "UiSize",
        ]
        .iter()
        .any(|c| self.is(component, c))
        {
            return value;
        }
        if let Expr::Name(name) = kind {
            let code = if is("weight") && self.is(name, "Bold") {
                Some(700)
            } else if is("weight") && self.is(name, "Normal") {
                Some(400)
            } else if is("aspect_ratio") && self.is(name, "None") {
                Some(0)
            } else {
                None
            };
            if let Some(code) = code {
                return self.node(span, Expr::Number(Number::Generated(code)));
            }
        }
        if is("aspect_ratio")
            && matches!(kind, Expr::Number(_))
            && self
                .source
                .get(span.range())
                .is_some_and(|s| s.parse::<f32>() == Ok(0.0))
        {
            self.issue(span, "aspect_ratio must be positive or None");
            return value;
        }
        if is("aspect_ratio") || is("grow") || is("shrink") || is("size") || is("line_height") {
            self.ui_nonnegative(value);
        }
        value
    }
}
