//! Sounds: embedded clips, playback and the state of spatial sources.
use super::super::{Gen, cg::*};
use crate::ir::Known;

impl Gen<'_> {
    pub(in super::super) fn audio_runtime(&mut self) {
        if !self.module.uses_audio() {
            return;
        }
        self.runtime("recs_audio_start", VOID, &[]);
        self.runtime("recs_audio_play", VOID, &[U32]);
        self.runtime("recs_audio_shutdown", U64, &[]);
        let mut descriptors = Vec::new();
        let mut samples = Vec::new();
        for clip in self.module.audio_clips {
            let offset = (samples.len() / 2) as u32;
            for value in [offset, clip.frames, clip.channels] {
                descriptors.extend(value.to_le_bytes());
            }
            clip.append_pcm(&mut samples);
        }
        for (name, bytes) in [
            ("recs_audio_clips", descriptors),
            ("recs_audio_pcm", samples),
        ] {
            let ty = self.array(U8, bytes.len().max(4) as u64);
            let symbol = self.extern_global(name, ty);
            self.constant(symbol);
            self.o
                .tables
                .borrow_mut()
                .push(crate::native::codegen::data::Table {
                    name: name.into(),
                    align: 4,
                    read_only: true,
                    bytes,
                });
        }
    }
}

impl Gen<'_> {
    pub(in super::super) fn audio_table(&self, table: usize) -> bool {
        self.module
            .engine
            .filter(|_| self.module.uses_spatial_audio())
            .is_some_and(|engine| {
                let storage = &self.module.world.tables[table];
                [
                    engine.id(Known::SpatialSound),
                    engine.id(Known::AudioListener),
                ]
                .into_iter()
                .flatten()
                .any(|id| storage.contains(id))
            })
    }

    pub(in super::super) fn audio_write_resource(&self, mut place: usize) -> Option<usize> {
        use crate::ir::Type;
        use crate::native::low::{Address, Storage};
        let engine = self
            .module
            .engine
            .filter(|_| self.module.uses_spatial_audio())?;
        loop {
            match self.module.places[place].address {
                Address::Field(parent, _) | Address::Index(parent, _) => place = parent.0,
                Address::Local(local) if self.module.storage[local.index()] != Storage::Value => {
                    let Type::Record(id) = self.module.local_types[local.index()] else {
                        return None;
                    };
                    return (Some(id) == engine.id(Known::Transform3d)
                        || Some(id) == engine.id(Known::SpatialSound))
                    .then_some(id.index());
                }
                _ => return None,
            }
        }
    }

    pub(in super::super) fn audio_write(&mut self, resource: usize, address: L) {
        let pointer = self.addr(address);
        let notice = self.call(&format!("recs_row_write_owner_{resource}"), &[pointer]);
        let owner = self.spill(notice);
        let entity = self.load(self.member(owner, "entity"));
        self.audio_touch(entity, false, false);
    }

    pub(in super::super) fn audio_touch(&mut self, entity: V, discover: bool, restart: bool) {
        self.call(
            "recs_spatial_touch",
            &[entity, self.bool(discover), self.bool(restart)],
        );
    }

    pub(in super::super) fn seed_spatial_audio(&mut self) {
        let world = &self.module.world;
        for table in 0..world.tables.len() {
            if !self.audio_table(table) || world.tables[table].entities.is_empty() {
                continue;
            }
            let name = format!("recs_audio_seed_{table}");
            let entities = self.entity_image(table, &name, true);
            self.range(
                SIZE,
                self.size(0),
                self.size(world.tables[table].entities.len() as u64),
                |g, index| {
                    let entity = g.load(g.elem(entities, index));
                    g.audio_touch(entity, true, false);
                },
            );
        }
    }

    pub(in super::super) fn sync_spatial_audio(&mut self) {
        if self.module.uses_spatial_audio() {
            self.profile_begin(super::super::profile::Series::AudioSync);
            let updates = self.call(
                "recs_spatial_sync",
                &[self.fn_addr("recs_audio_read_entity")],
            );
            self.profile_add(super::super::profile::AUDIO_UPDATES, updates);
            self.profile_end();
        }
    }

    pub(in super::super) fn spatial_audio_storage(&mut self) {
        let Some(engine) = self
            .module
            .engine
            .filter(|_| self.module.uses_spatial_audio())
        else {
            return;
        };
        self.runtime("recs_spatial_touch", VOID, &[U64, BOOL, BOOL]);
        self.runtime("recs_spatial_sync", U64, &[PVOID]);
        self.runtime("recs_spatial_read", VOID, &[PVOID, PVOID, PVOID, BOOL, U64]);
        self.runtime("recs_spatial_shutdown", VOID, &[]);
        self.func("recs_audio_read_entity", VOID, &[U64, PVOID], 0);
        self.define("recs_audio_read_entity", |g, [id, input]| {
            use crate::syntax::ast::DeclId;
            let find = |g: &mut Self, resource: DeclId| {
                let name = format!("recs_find_{}", resource.index());
                let mut args = vec![id];
                args.resize(g.fn_sym(&name).params.len(), g.null(PVOID));
                g.call(&name, &args)
            };
            let transform = find(g, engine.id(Known::Transform3d).unwrap());
            let sound = find(g, engine.id(Known::SpatialSound).unwrap());
            let listener = find(g, engine.id(Known::AudioListener).unwrap());
            let parent = if let Some(parent) = engine
                .parent
                .filter(|id| g.module.relations.contains_key(&id.index()))
            {
                let graph = g.graph(parent.index());
                let row = g.first_pair(parent.index(), id);
                g.ternary(
                    g.truth(row),
                    |g| g.pair_endpoint(graph, row, 1),
                    |g| g.u64(0),
                )
            } else {
                g.u64(0)
            };
            g.call(
                "recs_spatial_read",
                &[input, transform, sound, g.truth(listener), parent],
            );
        });
    }
}
