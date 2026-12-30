//! Evaluates the constants that scene expansion needs before the program is checked.
use super::*;

/// Evaluates the constants that shape a scene expansion: loop bounds and
/// arrays. The program's constants are resolved once per expansion, so each
/// request checks and evaluates only its own expression.
#[derive(Default)]
pub(crate) struct SceneConstants {
    parked: Option<(Parked, eval::Calls)>,
    /// Whether resolving the program's constants reported errors. Every
    /// request then fails, as the errors were reported with the first one.
    failed: bool,
    /// Calls recorded while resolving the program. Calls in a requested
    /// expression are not checked.
    calls: usize,
    /// Steps of every constant function called so far.
    pub(crate) steps: u64,
}

/// Why a scene constant has no value.
pub(crate) enum NoConstant {
    /// It reads the size of a mesh that is not built yet, by extent.
    Extent(u32),
    Invalid(Vec<Diagnostic>),
}

/// The expected type of a constant that describes a mesh.
#[derive(Clone, Copy)]
pub(crate) enum Expect {
    Any,
    F32,
    U32,
    I32,
    Bool,
    Record(Symbol),
}

/// The content of a constant, without its types.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Data {
    Number(f64),
    Bool(bool),
    Items(Vec<Data>),
}

impl Data {
    fn read(hir: &Hir, id: ConstantId) -> Option<Self> {
        Some(match &hir.constants[id.index()] {
            Constant::Int(v) => Self::Number(*v as f64),
            Constant::F32(v) => Self::Number(f64::from(*v)),
            Constant::F64(v) => Self::Number(*v),
            Constant::Bool(v) => Self::Bool(*v),
            Constant::Record { fields: items, .. } | Constant::Array { items, .. } => Self::Items(
                hir.constant_fields[items.start as usize..items.end as usize]
                    .iter()
                    .map(|&id| Self::read(hir, id))
                    .collect::<Option<_>>()?,
            ),
            _ => return None,
        })
    }
}

impl SceneConstants {
    pub(crate) fn bound(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
    ) -> Result<u32, NoConstant> {
        self.constant(
            source,
            ast,
            expression,
            Expect::U32,
            "expected a constant u32 range bound",
            |hir, id| match &hir.constants[id.index()] {
                Constant::Int(number) => u32::try_from(*number).ok(),
                _ => None,
            },
        )
    }

    pub(crate) fn condition(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
    ) -> Result<bool, NoConstant> {
        self.constant(
            source,
            ast,
            expression,
            Expect::Bool,
            "expected a constant bool condition",
            |hir, id| match &hir.constants[id.index()] {
                Constant::Bool(value) => Some(*value),
                _ => None,
            },
        )
    }

    pub(crate) fn array(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
    ) -> Result<(u32, Option<DeclId>), NoConstant> {
        self.constant(
            source,
            ast,
            expression,
            Expect::Any,
            "expected a constant array",
            |hir, value| {
                let Constant::Array { ty, .. } = &hir.constants[value.index()] else {
                    return None;
                };
                let array = hir.arrays[ty.index()];
                Some((array.length, array.index))
            },
        )
    }

    pub(crate) fn data(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
        expect: Expect,
    ) -> Result<Data, NoConstant> {
        self.constant(
            source,
            ast,
            expression,
            expect,
            "expected a constant value",
            Data::read,
        )
    }

    /// The value of an expression at many points. `axes` are constants of
    /// the program that take the coordinates of each point.
    pub(crate) fn samples<const N: usize>(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
        expect: Expect,
        axes: [Symbol; N],
        points: &[[Constant; N]],
    ) -> Result<Vec<Data>, NoConstant> {
        self.with(
            source,
            ast,
            expression,
            expect,
            |checker, evaluator, value| {
                let axes = axes.map(|axis| checker.symbols[axis.index()]);
                if axes.contains(&None) {
                    return None;
                }
                evaluator.samples(checker, value, axes.map(Option::unwrap), points)
            },
        )
    }

    fn constant<T>(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
        expect: Expect,
        message: &'static str,
        extract: impl FnOnce(&Hir, ConstantId) -> Option<T>,
    ) -> Result<T, NoConstant> {
        self.with(
            source,
            ast,
            expression,
            expect,
            |checker, evaluator, value| {
                let result = evaluator
                    .evaluate(checker, value)
                    .and_then(|result| extract(&checker.hir, result));
                if result.is_none() && checker.diagnostics.is_empty() && checker.missing.is_none() {
                    checker.error("E209", ast.expression(expression).span, message);
                }
                result
            },
        )
    }

    fn with<T>(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
        expect: Expect,
        evaluate: impl FnOnce(&mut Checker<'_, '_>, &mut eval::Calls, ValueId) -> Option<T>,
    ) -> Result<T, NoConstant> {
        let (mut checker, mut evaluator) = match self.parked.take() {
            Some((parked, evaluator)) => {
                let mut checker = Checker::resume(parked, source, ast);
                checker.admit();
                (checker, evaluator)
            }
            None => {
                let mut checker = checker(source, ast);
                checker.placing = true;
                checker.collect();
                for index in checker.dependency_order() {
                    let id = DeclId::from_index(index);
                    if matches!(
                        ast.declaration(id).kind,
                        Decl::Global { mutable: false, .. } | Decl::Function { constant: true, .. }
                    ) {
                        checker.resolve(id);
                    }
                }
                checker.check_calls();
                checker.initial = Initial::Const;
                checker.lower_defaults();
                self.failed = !checker.diagnostics.is_empty();
                self.calls = checker.calls.len();
                let evaluator = eval::Calls::new(checker.hir.values.len());
                (checker, evaluator)
            }
        };
        let expected = match expect {
            Expect::Any => None,
            Expect::F32 => Some(Type::Float { bits: 32 }),
            Expect::U32 => Some(U32),
            Expect::I32 => Some(I32),
            Expect::Bool => Some(Type::Bool),
            Expect::Record(symbol) => checker.symbols[symbol.index()].map(Type::Record),
        };
        let value = checker.owned(expression, expected, true);
        checker.lower_defaults();
        checker.calls.truncate(self.calls);
        let mut result = None;
        if !self.failed && checker.diagnostics.is_empty() {
            evaluator.extend(checker.hir.values.len());
            result = evaluate(&mut checker, &mut evaluator, value);
            self.steps += evaluator.take_steps();
        }
        let missing = checker.missing.take();
        let diagnostics = std::mem::take(&mut checker.diagnostics).finish();
        self.parked = Some((checker.park(), evaluator));
        match (result, missing) {
            (_, Some(extent)) => Err(NoConstant::Extent(extent)),
            (Some(result), _) => Ok(result),
            _ => Err(NoConstant::Invalid(diagnostics)),
        }
    }
}
