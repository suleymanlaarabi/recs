//! Choose a folder or a file.
use super::Lang;
use eframe::egui::{self, Key};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Purpose {
    Open,
    /// Where a new game goes.
    Place,
    Import,
    Linux,
    Web,
}

pub struct Browser {
    pub purpose: Purpose,
    path: String,
    /// The folder that `entries` lists.
    read: PathBuf,
    /// Name, folder, game.
    entries: Vec<(String, bool, bool)>,
}

pub fn user_folder() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| "/".into(), PathBuf::from)
}

impl Browser {
    pub fn new(purpose: Purpose) -> Self {
        Self { purpose, path: user_folder().display().to_string(), read: PathBuf::new(), entries: Vec::new() }
    }

    fn list(&mut self, folder: &Path) {
        self.read = folder.to_owned();
        let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
        self.entries = entries
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok().filter(|name| !name.starts_with('.'))?;
                let path = entry.path();
                let kind = path.extension().map(|ext| ext.to_string_lossy().to_lowercase()).unwrap_or_default();
                let folder = path.is_dir();
                (folder || self.purpose == Purpose::Import && ["wav", "png", "mz2"].contains(&&*kind))
                    .then(|| (name, folder, folder && path.join(crate::world::ENTRY).is_file()))
            })
            .collect();
        self.entries.sort_by_key(|(name, folder, game)| (!game, !folder, name.to_lowercase()));
    }

    /// `Some(None)` when the user gives up.
    pub fn show(&mut self, ctx: &egui::Context, lang: Lang) -> Option<Option<PathBuf>> {
        let folder = PathBuf::from(&self.path);
        if folder != self.read {
            self.list(&folder);
        }
        let title = match self.purpose {
            Purpose::Open => lang.t("Open a game", "Ouvrir un jeu"),
            Purpose::Place => lang.t("Folder of the new game", "Dossier du nouveau jeu"),
            Purpose::Import => lang.t("Import a WAV, PNG or MZ2 file", "Importer un fichier WAV, PNG ou MZ2"),
            Purpose::Linux | Purpose::Web => lang.t("Export into a folder", "Exporter dans un dossier"),
        };
        let mut choice = None;
        let modal = egui::Modal::new(egui::Id::new("browser")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading(title);
            ui.horizontal(|ui| {
                if ui.button("⬆").clicked() && let Some(parent) = folder.parent() {
                    self.path = parent.display().to_string();
                }
                ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(f32::INFINITY));
            });
            let mut next = None;
            egui::ScrollArea::vertical().max_height(360.0).auto_shrink([false, false]).show(ui, |ui| {
                for (name, is_folder, game) in &self.entries {
                    let mark = if *game { "🎮" } else if *is_folder { "🗀" } else { "🗋" };
                    if ui.selectable_label(*game, format!("{mark}  {name}")).clicked() {
                        let path = folder.join(name);
                        if !is_folder || *game && self.purpose == Purpose::Open {
                            choice = Some(Some(path));
                        } else {
                            next = Some(path.display().to_string());
                        }
                    }
                }
            });
            if let Some(next) = next {
                self.path = next;
            }
            ui.horizontal(|ui| {
                let ready = match self.purpose {
                    Purpose::Open => folder.join(crate::world::ENTRY).is_file(),
                    Purpose::Import => folder.is_file(),
                    _ => folder.is_absolute(),
                };
                let enter = ready && ui.input(|input| input.key_pressed(Key::Enter));
                if ui.add_enabled(ready, egui::Button::new(lang.t("Choose", "Choisir"))).clicked() || enter {
                    choice = Some(Some(folder.clone()));
                }
                if ui.button(lang.t("Cancel", "Annuler")).clicked() {
                    choice = Some(None);
                }
            });
        });
        if choice.is_none() && modal.should_close() {
            choice = Some(None);
        }
        choice
    }
}
