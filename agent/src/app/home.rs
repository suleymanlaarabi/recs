//! The first screen: a new game, or a recent one.
use super::browser::{Browser, Purpose, user_folder};
use super::{ACCENT, App};
use eframe::egui::{self, RichText};
use std::path::{Path, PathBuf};

pub struct Home {
    title: String,
    template: usize,
    pub place: String,
    wish: String,
}

impl Default for Home {
    fn default() -> Self {
        Self { title: String::new(), template: 0, place: user_folder().join("Games").display().to_string(), wish: String::new() }
    }
}

/// The name of the folder of a game.
fn folder(title: &str) -> String {
    let words: Vec<_> = title.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_lowercase).collect();
    if words.is_empty() { "game".into() } else { words.join("-") }
}

impl App {
    pub(super) fn home(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        egui::CentralPanel::default().show(ctx, |ui| {
            if self.opening {
                ui.centered_and_justified(|ui| ui.label(lang.t("Opening the game…", "Ouverture du jeu…")));
                return;
            }
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.set_max_width(640.0);
                    ui.add_space(24.0);
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        self.new_game(ui);
                        ui.add_space(24.0);
                        self.recent(ui);
                    });
                });
            });
        });
    }

    fn new_game(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        ui.heading(lang.t("New game", "Nouveau jeu"));
        let home = &mut self.home;
        ui.add(egui::TextEdit::singleline(&mut home.title).hint_text(lang.t("Name of the game", "Nom du jeu")).desired_width(f32::INFINITY));
        let hint = lang.t("Describe the game you want (optional)", "Décris le jeu que tu veux (facultatif)");
        ui.add(egui::TextEdit::multiline(&mut home.wish).hint_text(hint).desired_rows(3).desired_width(f32::INFINITY));
        ui.horizontal_wrapped(|ui| {
            let names = [lang.t("Top view", "Vue de dessus"), lang.t("First person", "Première personne"), lang.t("Empty", "Vide")];
            for (index, name) in names.into_iter().enumerate() {
                ui.selectable_value(&mut home.template, index, name);
            }
        });
        let path = PathBuf::from(&home.place).join(folder(&home.title));
        ui.horizontal(|ui| {
            if ui.button(lang.t("Folder…", "Dossier…")).clicked() {
                self.browser = Some(Browser::new(Purpose::Place));
            }
            ui.label(RichText::new(path.display().to_string()).weak());
        });
        let ready = !home.title.trim().is_empty() && path.is_absolute();
        if ui.add_enabled(ready, egui::Button::new(RichText::new(lang.t("Create", "Créer")).strong())).clicked() {
            match crate::game::create(&path, crate::game::KINDS[home.template], home.title.trim()) {
                Ok(()) => {
                    let wish = std::mem::take(&mut home.wish);
                    home.title.clear();
                    self.first = Some(wish.trim().to_owned()).filter(|wish| !wish.is_empty());
                    self.open(&path);
                }
                Err(why) => self.notice = Some(why),
            }
        }
    }

    fn recent(&mut self, ui: &mut egui::Ui) {
        if self.recent.is_empty() {
            return;
        }
        ui.heading(self.lang.t("Recent games", "Jeux récents"));
        let mut open = None;
        for game in &self.recent {
            let there = game.join(crate::world::ENTRY).is_file();
            let name = game.file_name().unwrap_or_default().to_string_lossy();
            ui.horizontal(|ui| {
                if ui.add_enabled(there, egui::Button::new(RichText::new(name).color(ACCENT))).clicked() {
                    open = Some(game.clone());
                }
                ui.label(RichText::new(shown(game)).weak());
            });
        }
        if let Some(game) = open {
            self.open(&game);
        }
    }
}

fn shown(path: &Path) -> String {
    match path.strip_prefix(user_folder()) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}
