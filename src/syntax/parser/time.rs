//! `time.scale` is a variable that the host multiplies the length of each frame by.
use super::*;

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn expand_time_scale(&mut self) {
        let named = |p: &Self, name: Name, text| p.source.get(name.span.range()) == Some(text);
        let mut scale: Option<Name> = None;
        for index in 0..self.ast.expressions.len() {
            let Node {
                span,
                kind: Expr::Member { base, field },
            } = self.ast.expressions[index]
            else {
                continue;
            };
            let Expr::Name(time) = self.ast.expression(base).kind else {
                continue;
            };
            if !named(self, field, "scale") || !named(self, time, "time") {
                continue;
            }
            let name = *scale.get_or_insert_with(|| self.fresh(span));
            self.ast.expressions[index].kind = Expr::Name(Name { span, ..name });
        }
        let Some(name) = scale else { return };
        let ty = TypeRef {
            span: name.span,
            name: self.known_name("f32", name.span),
            mode: PassMode::Value,
            dims: Default::default(),
            buffer: false,
        };
        let value = self.node(
            name.span,
            Expr::Number(Number::GeneratedF32(1f32.to_bits())),
        );
        self.ast.time_scale = Some(name.symbol);
        self.hide(
            name.span,
            Decl::Global {
                mutable: true,
                name,
                ty: Some(ty),
                value,
            },
        );
    }
}
