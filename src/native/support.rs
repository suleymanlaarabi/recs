use crate::ir::{
    AccessRoot, Clock, DeclarationKind as Decl, EffectKind, Flow, Hir, Operation, Trigger, Type,
};
use crate::source::{Diagnostic, Diagnostics};
use crate::syntax::ast::{DeclId, Filter};

pub(super) fn check(hir: &Hir) -> Result<(), Vec<Diagnostic>> {
    let mut errors = Diagnostics::default();
    let mut state = false;
    let mut derive = false;
    let mut cadence = false;
    let mut reaction = false;
    let mut hook_transitions = std::collections::HashSet::new();
    let mut subscriptions = hir.analysis.subscriptions.iter().peekable();
    for (index, (info, decl)) in hir
        .declaration_info
        .iter()
        .zip(&hir.declarations)
        .enumerate()
    {
        let id = DeclId::from_index(index);
        let reacts = subscriptions.peek().is_some_and(|sub| sub.consumer == id);
        while subscriptions.peek().is_some_and(|sub| sub.consumer == id) {
            let sub = subscriptions.next().unwrap();
            let path = &hir.analysis.accesses[sub.access.index()];
            if !matches!(path.root, AccessRoot::Global(source)
                if matches!(hir.declaration_info[source.index()].kind, Decl::Global { .. } | Decl::Derive))
            {
                errors.push(Diagnostic::new(
                    "N014",
                    hir.values[sub.site.index()].span,
                    "native reactions require global or derived change sources",
                ));
            }
        }
        let unsupported = match info.kind {
            Decl::Event | Decl::Relation { .. } | Decl::Projection => Some((
                "N004",
                "declaration requires a later native implementation phase",
            )),
            Decl::Handler if matches!(decl.trigger, Some(Trigger::Event(..))) => {
                Some(("N004", "native event delivery is unsupported"))
            }
            Decl::System if decl.query.is_some() => {
                Some(("N002", "native per-entity systems are unsupported"))
            }
            Decl::Phase if decl.period.is_some() => {
                Some(("N011", "native periodic phases are unsupported"))
            }
            Decl::State if std::mem::replace(&mut state, true) => {
                Some(("N012", "native execution supports one state machine"))
            }
            Decl::Derive => {
                if std::mem::replace(&mut derive, true) {
                    Some(("N013", "native execution supports one derivation"))
                } else if matches!(decl.result, Some(Type::Record(_) | Type::Unit)) {
                    Some((
                        "N013",
                        "native derivations require a comparable scalar result",
                    ))
                } else {
                    for dep in hir.effects(hir.analysis.bodies[index].effects.clone()) {
                        let supported = match dep.kind {
                            EffectKind::Access(access, _) => matches!(
                                hir.analysis.accesses[access.index()].root,
                                AccessRoot::Global(source)
                                    if matches!(hir.declaration_info[source.index()].kind,
                                        Decl::Global { .. } | Decl::Entity)
                            ),
                            EffectKind::Check(_) => true,
                            _ => false,
                        };
                        if !supported {
                            errors.push(
                                Diagnostic::new(
                                    "N013",
                                    dep.span,
                                    "native derivations require fixed global dependencies",
                                )
                                .note(info.span, "derivation declared here"),
                            );
                        }
                    }
                    None
                }
            }
            _ => None,
        };
        if let Some((code, message)) = unsupported {
            errors.push(Diagnostic::new(code, info.span, message));
        }
        if matches!(decl.trigger, Some(Trigger::State { .. })) {
            for effect in hir.effects(hir.analysis.bodies[index].effects.clone()) {
                if matches!(effect.kind, EffectKind::Transition(..))
                    && hook_transitions.insert(effect.span.start)
                {
                    errors.push(
                        Diagnostic::new(
                            "N012",
                            effect.span,
                            "native state hooks cannot request transitions",
                        )
                        .note(info.span, "hook declared here"),
                    );
                }
            }
        }
        if reacts && std::mem::replace(&mut reaction, true) {
            errors.push(Diagnostic::new(
                "N014",
                info.span,
                "native execution supports one reaction",
            ));
        }
        if let Some(period) = decl.period
            && matches!(info.kind, Decl::System)
        {
            let second = std::mem::replace(&mut cadence, true);
            let message = if reacts {
                Some("native cadences cannot be combined with a reaction")
            } else if hir.analysis.cadences[id.index()].is_some_and(|c| c.clock == Clock::RealTime)
            {
                Some("native cadences require the simulation clock")
            } else if second {
                Some("native execution supports one cadence")
            } else {
                None
            };
            if let Some(message) = message {
                errors.push(Diagnostic::new(
                    "N011",
                    hir.values[period.index()].span,
                    message,
                ));
            }
        }
        if errors.is_saturated() {
            break;
        }
    }
    for term in &hir.terms {
        if errors.is_saturated() {
            break;
        }
        if term.filter == Filter::Changed {
            errors.push(Diagnostic::new(
                "N006",
                term.span,
                "native changed queries are unsupported",
            ));
        }
    }
    for node in &hir.flows {
        if errors.is_saturated() {
            break;
        }
        let feature = match node.kind {
            Flow::Emit(..) => Some(("N007", "native event delivery is unsupported")),
            Flow::Despawn(..) => Some((
                "N008",
                "structural commands are unsupported by the native backend",
            )),
            _ => None,
        };
        if let Some((code, message)) = feature {
            errors.push(Diagnostic::new(code, node.span, message));
        }
    }
    for value in &hir.values {
        if errors.is_saturated() {
            break;
        }
        if matches!(
            value.operation,
            Operation::Spawn(..) | Operation::Add(..) | Operation::Remove(..)
        ) {
            errors.push(Diagnostic::new(
                "N008",
                value.span,
                "structural commands are unsupported by the native backend",
            ));
        }
    }
    // Check unreachable hook statements too, since effect summaries omit dead code.
    let mut seen = vec![false; hir.flows.len()];
    for decl in &hir.declarations {
        if !matches!(decl.trigger, Some(Trigger::State { .. })) {
            continue;
        }
        let mut pending: Vec<_> = decl.root.into_iter().collect();
        while let Some(flow) = pending.pop() {
            if errors.is_saturated() {
                break;
            }
            if !std::mem::replace(&mut seen[flow.index()], true) {
                let node = &hir.flows[flow.index()];
                if matches!(node.kind, Flow::Transition(..))
                    && hook_transitions.insert(node.span.start)
                {
                    errors.push(Diagnostic::new(
                        "N012",
                        node.span,
                        "native state hooks cannot request transitions",
                    ));
                }
                pending.extend(node.kind.successors().into_iter().flatten());
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.finish())
    }
}
