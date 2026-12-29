//! The app without a window: events go in, shapes come out. With
//! `FORGE_SHOTS=folder`, each step also leaves a picture.
mod common;
use Step::*;
use common::*;
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, Rect, Shape, pos2, vec2};
use forge::app::{App, Lang};
use forge::model::{Failure, Model};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Screen {
    ctx: egui::Context,
    app: App,
    events: Vec<Event>,
    dropped: Vec<egui::DroppedFile>,
    texts: Vec<(String, Rect)>,
    shapes: Vec<egui::epaint::ClippedShape>,
    images: HashMap<egui::TextureId, egui::ColorImage>,
    start: Instant,
}

fn texts(shape: &Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
    match shape {
        Shape::Text(text) => {
            let rect = text.visual_bounding_rect();
            if clip.intersects(rect) {
                out.push((text.galley.text().to_owned(), rect.intersect(clip)));
            }
        }
        Shape::Vec(list) => list.iter().for_each(|shape| texts(shape, clip, out)),
        _ => {}
    }
}

impl Screen {
    fn new(state: &Path, lang: Lang, steps: Vec<Step>) -> (Self, Script) {
        let script: Script = Arc::new(Mutex::new(steps.into()));
        let actor = script.clone();
        let source = Box::new(move || {
            let actor = actor.clone();
            Box::new(move || Ok(Box::new(Actor(actor.clone())) as Box<dyn Model>)) as forge::session::Connect
        });
        let ctx = egui::Context::default();
        let app = App::new(&ctx, lang, state.to_owned(), source);
        let screen = Self { ctx, app, events: vec![], dropped: vec![], texts: vec![], shapes: vec![], images: HashMap::new(), start: Instant::now() };
        (screen, script)
    }

    fn frame(&mut self) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0))),
            time: Some(self.start.elapsed().as_secs_f64()),
            events: std::mem::take(&mut self.events),
            dropped_files: std::mem::take(&mut self.dropped),
            ..Default::default()
        };
        let output = self.ctx.clone().run(input, |ctx| self.app.show(ctx));
        self.texts.clear();
        for clipped in &output.shapes {
            texts(&clipped.shape, clipped.clip_rect, &mut self.texts);
        }
        for (id, delta) in &output.textures_delta.set {
            let egui::ImageData::Color(image) = &delta.image;
            match delta.pos {
                None => drop(self.images.insert(*id, (**image).clone())),
                Some([x, y]) => {
                    let whole = self.images.get_mut(id).unwrap();
                    for row in 0..image.size[1] {
                        let at = (y + row) * whole.size[0] + x;
                        whole.pixels[at..at + image.size[0]].copy_from_slice(&image.pixels[row * image.size[0]..][..image.size[0]]);
                    }
                }
            }
        }
        self.shapes = output.shapes;
    }

    fn all(&self) -> String {
        self.texts.iter().map(|(text, _)| format!("{text}\n")).collect()
    }

    fn see(&mut self, text: &str) -> Pos2 {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            self.frame();
            let found = self.texts.iter().rev().find(|(shown, _)| shown == text).or_else(|| self.texts.iter().rev().find(|(shown, _)| shown.contains(text)));
            if let Some((_, rect)) = found {
                return rect.center();
            }
            assert!(Instant::now() < end, "`{text}` is not on the screen:\n{}", self.all());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn click(&mut self, text: &str) {
        self.see(text);
        // Let the layout rest before the pointer goes there.
        let pos = self.see(text);
        self.events.push(Event::PointerMoved(pos));
        self.frame();
        for pressed in [true, false] {
            self.events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            self.frame();
        }
        self.frame();
    }

    fn key(&mut self, modifiers: Modifiers, key: Key) {
        for pressed in [true, false] {
            self.events.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
            self.frame();
        }
    }

    fn write(&mut self, hint: &str, text: &str) {
        self.click(hint);
        self.events.push(Event::Text(text.into()));
        self.frame();
    }

    /// Draw the triangles of the last frame without a graphics card.
    fn shot(&self, name: &str) {
        let Some(folder) = std::env::var_os("FORGE_SHOTS") else { return };
        let (w, h) = (1200usize, 800usize);
        let mut pixels = vec![[0f32; 3]; w * h];
        for part in self.ctx.tessellate(self.shapes.clone(), 1.0) {
            let egui::epaint::Primitive::Mesh(mesh) = part.primitive else { continue };
            let Some(image) = self.images.get(&mesh.texture_id) else { continue };
            for triangle in mesh.indices.chunks_exact(3) {
                let v = [0, 1, 2].map(|i| mesh.vertices[triangle[i] as usize]);
                let cross = |a: Pos2, b: Pos2, p: Pos2| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
                let area = cross(v[0].pos, v[1].pos, v[2].pos);
                if area == 0.0 {
                    continue;
                }
                let bounds = Rect::from_points(&v.map(|v| v.pos)).intersect(part.clip_rect);
                for y in bounds.top().max(0.0) as usize..(bounds.bottom().ceil().max(0.0) as usize).min(h) {
                    for x in bounds.left().max(0.0) as usize..(bounds.right().ceil().max(0.0) as usize).min(w) {
                        let p = pos2(x as f32 + 0.5, y as f32 + 0.5);
                        let k = [cross(v[1].pos, v[2].pos, p) / area, cross(v[2].pos, v[0].pos, p) / area, cross(v[0].pos, v[1].pos, p) / area];
                        if !part.clip_rect.contains(p) || k.iter().any(|k| *k < 0.0) {
                            continue;
                        }
                        let mix = |f: &dyn Fn(usize) -> f32| k[0] * f(0) + k[1] * f(1) + k[2] * f(2);
                        let u = (mix(&|i| v[i].uv.x) * image.size[0] as f32).clamp(0.0, image.size[0] as f32 - 1.0) as usize;
                        let t = (mix(&|i| v[i].uv.y) * image.size[1] as f32).clamp(0.0, image.size[1] as f32 - 1.0) as usize;
                        let texel = image.pixels[t * image.size[0] + u].to_array();
                        let color = |c: usize| mix(&|i| v[i].color.to_array()[c] as f32) * texel[c] as f32 / 65025.0;
                        let alpha = color(3);
                        for c in 0..3 {
                            pixels[y * w + x][c] = pixels[y * w + x][c] * (1.0 - alpha) + color(c);
                        }
                    }
                }
            }
        }
        let bytes: Vec<u8> = pixels.iter().flatten().map(|c| (c * 255.0).clamp(0.0, 255.0) as u8).collect();
        let file = std::fs::File::create(PathBuf::from(folder).join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
    }
}

fn folder(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("forge-app-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn a_user_builds_plays_and_tunes_a_game() {
    // SAFETY: the tests of this file set the same value and only read it.
    unsafe { std::env::set_var("SDL_VIDEO_DRIVER", "offscreen") };
    let home = folder("home");
    let game = game("app");
    let steps = vec![
        Say(good()),
        done(),
        Call("finish", json!({"summary": "Les pièces rouges valent trois points."})),
        Say(good()),
        Fail(Failure::PlanLimit),
    ];
    let (mut screen, script) = Screen::new(&home, Lang::Fr, steps);
    screen.see("Nouveau jeu");
    screen.see("Se connecter avec ChatGPT");
    screen.shot("home");
    screen.app.open(&game);
    screen.write("Une fonction, une correction", "des pièces rouges");
    screen.key(Modifiers::NONE, Key::Enter);
    screen.see("Stop");
    screen.see("Les pièces rouges valent trois points.");
    screen.see("Envoyer");
    screen.shot("accepted");
    screen.click("Voir le code");
    screen.see("+ private struct Worth");
    screen.shot("code");
    screen.click("Cacher le code");

    // Play, point at the player, and send the object with a request.
    screen.key(Modifiers::NONE, Key::F5);
    screen.see("Pause");
    screen.key(Modifiers::NONE, Key::F6);
    screen.see("Un pas");
    screen.key(Modifiers::NONE, Key::F6);
    screen.click("Désigner");
    screen.see("Clique dans le jeu");
    screen.key(Modifiers::NONE, Key::F8);
    screen.see("⌖ Désigner");

    // A constant goes to the source, over the end of its slider.
    screen.key(Modifiers::COMMAND, Key::Num2);
    screen.see("REACH");
    screen.shot("tuning");
    screen.click("0.8");
    screen.key(Modifiers::COMMAND, Key::A);
    screen.events.push(Event::Text("7.25".into()));
    screen.frame();
    screen.key(Modifiers::NONE, Key::Enter);
    let end = Instant::now() + Duration::from_secs(10);
    while !std::fs::read_to_string(game.join("coins.ecs")).unwrap().contains("REACH: f32 = 7.25") {
        assert!(Instant::now() < end, "{}", screen.all());
        screen.frame();
        std::thread::sleep(Duration::from_millis(10));
    }
    // The running game starts again with the value.
    while screen.all().contains("Pause") {
        assert!(Instant::now() < end, "{}", screen.all());
        screen.frame();
    }
    screen.click("Fermer le jeu");
    screen.see("▶ Jouer");

    // A dropped file, then a wrong one.
    let (good_file, bad_file) = (home.join("My Coin.png"), home.join("x.mp3"));
    let mut encoder = png::Encoder::new(std::fs::File::create(&good_file).unwrap(), 1, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&[1, 2, 3]).unwrap();
    std::fs::write(&bad_file, "x").unwrap();
    screen.dropped = [good_file, bad_file].map(|path| egui::DroppedFile { path: Some(path), ..Default::default() }).into();
    screen.see("Importé : assets/my_coin.png");
    screen.see("RECS reads sounds in WAV");
    screen.key(Modifiers::COMMAND, Key::Num4);
    screen.see("image, 1x1");

    // The plan limit pauses the next request, undo returns.
    screen.write("Une fonction, une correction", "encore");
    screen.click("Envoyer");
    screen.see("En pause : la limite de ton abonnement");
    screen.shot("paused");
    screen.click("Abandonner ce travail");
    screen.key(Modifiers::COMMAND, Key::Num3);
    screen.see("Modifié à la main");
    screen.shot("history");
    screen.key(Modifiers::COMMAND | Modifiers::ALT, Key::Z);
    screen.see("Le jeu est revenu à");
    // The imported file is undone first, then the constant.
    screen.key(Modifiers::COMMAND | Modifiers::ALT, Key::Z);
    let end = Instant::now() + Duration::from_secs(10);
    while std::fs::read_to_string(game.join("coins.ecs")).unwrap().contains("7.25") {
        assert!(Instant::now() < end, "{}", screen.all());
        screen.frame();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(script.lock().unwrap().is_empty());

    // The conversation is still there after a restart.
    drop(screen);
    let (mut screen, _) = Screen::new(&home, Lang::En, vec![]);
    let name = game.file_name().unwrap().to_string_lossy().into_owned();
    screen.click(&name);
    screen.see("Les pièces rouges valent trois points.");
    screen.see("Send");
}

#[test]
fn a_crash_becomes_a_request_and_a_long_plan_waits() {
    unsafe { std::env::set_var("SDL_VIDEO_DRIVER", "offscreen") };
    let home = folder("crash");
    let game = game("app-crash");
    let code = std::fs::read_to_string(game.join("coins.ecs")).unwrap();
    std::fs::write(game.join("coins.ecs"), code + "system Bad when score == 0 { score -= 1; }\n").unwrap();
    let mut long = good();
    long["questions"] = json!([{"question": "How many points?", "default": "three"}]);
    for goal in ["Second task", "Third task"] {
        let mut task = long["tasks"][0].clone();
        task["goal"] = json!(goal);
        long["tasks"].as_array_mut().unwrap().push(task);
    }
    let (mut screen, _) = Screen::new(&home, Lang::En, vec![Say(long), Fail(Failure::Cancelled)]);
    screen.app.open(&game);
    screen.see("Send");
    screen.click("▶ Play");
    screen.see("The game stopped:");
    screen.see("coins.ecs");
    screen.shot("crash");
    screen.click("Fix");
    screen.see("Fix this error of the running game:");
    screen.see("How many points?");
    screen.click("Answer");
    screen.see("Third task");
    screen.shot("plan");
    screen.click("Start");
    screen.see("Paused: stopped");
}
