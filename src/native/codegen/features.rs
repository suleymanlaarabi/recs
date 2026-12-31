//! The optional libraries that a program uses, from its engine components.
use crate::ir::{Known, Work};
use crate::native::{commands::Action, low::Module};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Features {
    pub graphics: bool,
    pub atk: bool,
    pub text: bool,
    pub icon: bool,
    pub image: bool,
}

impl Features {
    pub fn plan(module: &Module<'_>) -> Self {
        let mut features = Self {
            graphics: module.engine_graphics,
            ..Self::default()
        };
        if let Some(engine) = module.engine
            && features.graphics
            && engine.work(Work::Ui).is_some()
        {
            features.atk = cfg!(target_os = "linux") && used(module, engine.id(Known::UiControl));
            features.text = used(module, engine.id(Known::UiText));
            features.icon = module.ui_icons.is_some();
            features.image = used(module, engine.id(Known::UiImage));
        }
        features
    }
}

pub(super) fn used(module: &Module<'_>, component: Option<crate::syntax::ast::DeclId>) -> bool {
    component.is_some_and(|id| {
        module.world.tables.iter().any(|table| table.contains(id))
            || module.commands.commands.iter().any(|cmd| {
                matches!(cmd.action, Action::Mutate { component, add: true } if component == id)
            })
    })
}
