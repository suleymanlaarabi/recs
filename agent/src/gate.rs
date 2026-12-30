//! Code decides when a task is done. A failure returns its cause to the
//! worker, a success is ready to enter the game.
use crate::draft::Draft;
use crate::items::Kind;
use crate::model::{Effort, Failure, Model, Request, Usage};
use crate::plan::Task;
use crate::rules;
use crate::sandbox::{Folder, Sandbox};
use crate::tools::run;
use crate::trace;
use crate::worker::{changed, diagnostics, picture, scenarios};
use crate::world::World;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::AtomicBool;

pub enum Verdict {
    Accepted {
        images: Vec<Vec<u8>>,
        warnings: Vec<String>,
    },
    Refused(String),
    Stop(Failure),
}

pub struct Gate<'a> {
    pub sandbox: &'a Sandbox,
    pub draft: &'a Draft,
    pub task: &'a Task,
    pub allowed: &'a BTreeSet<String>,
    pub stop: &'a AtomicBool,
    pub usage: &'a mut Usage,
    /// Refusals of each image sentence so far.
    pub images: &'a mut HashMap<String, usize>,
    /// The unused parts were already said once: they do not stop the work twice.
    pub idle: &'a mut bool,
    /// The user judges an image that the model refused twice.
    pub ask: &'a mut dyn FnMut(&str, &[u8]) -> bool,
}

/// Why a scenario does not pass.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Broken {
    pub text: String,
    /// It does not compile with the game: it uses names that are gone.
    pub stale: bool,
}

type Broke = Vec<(String, Broken)>;

/// Remove the scenarios of earlier work that speak of names the game no longer
/// has. They prove nothing now, and must not bring the old code back.
pub fn forget(draft: &Draft, failed: &mut Broke) -> Result<Broke, String> {
    let gone: Vec<_>;
    let earlier = |name: &str| {
        let file = format!("tests/{name}.play");
        std::fs::read(draft.root.join(&file)).ok().as_ref() == draft.base().get(&file)
    };
    (gone, *failed) = std::mem::take(failed)
        .into_iter()
        .partition(|(name, why)| why.stale && earlier(name));
    for (name, _) in &gone {
        draft
            .write(&format!("tests/{name}.play"), None)
            .map_err(|e| e.to_string())?;
    }
    Ok(gone)
}

/// Play several scenarios. Gives each failure.
pub fn play_all(
    sandbox: &Sandbox,
    root: &Path,
    names: &[String],
    stop: &AtomicBool,
) -> Result<Broke, String> {
    play_seen(sandbox, root, names, stop).map(|(failed, _)| failed)
}

/// Scenarios with their pictures and what each must show.
type Seen = Vec<(String, Vec<(String, Vec<u8>)>)>;

/// Play several scenarios together. Gives the text of each failure, and the
/// pictures of the others.
fn play_seen(
    sandbox: &Sandbox,
    root: &Path,
    names: &[String],
    stop: &AtomicBool,
) -> Result<(Broke, Seen), String> {
    let (mut failed, mut seen) = (Vec::new(), Vec::new());
    for (name, played) in names
        .iter()
        .zip(run::play_all(sandbox, root, names, &[], stop)?)
    {
        if played.passed() {
            seen.push((name.clone(), played.images));
        } else {
            failed.push((
                name.clone(),
                Broken {
                    text: played.text(),
                    stale: played.report["errors"].is_array(),
                },
            ));
        }
    }
    failed.sort();
    seen.sort();
    Ok((failed, seen))
}

/// Ticks of the run that measures the systems: 10 s.
const MEASURED: u64 = 625;

/// The new state without a player: a picture for the history, and what is wrong
/// with its interface.
fn photo(sandbox: &Sandbox, root: &Path, stop: &AtomicBool) -> Option<(Vec<u8>, BTreeSet<String>)> {
    let folder = Folder::new().ok()?;
    std::fs::write(
        folder.0.join("photo.play"),
        "scenario \"Photo\"\nat 60 image \"start\"\nat 600 image \"later\"\n",
    )
    .ok()?;
    let played = run::stage(sandbox, root, folder, "/out/photo.play", &[], 512, stop).ok()?;
    let faults = played.report["interface"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|moment| moment["faults"].as_array().into_iter().flatten());
    let faults = faults
        .filter_map(|fault| Some(fault.as_str()?.to_owned()))
        .collect();
    Some((played.images.into_iter().next()?.1, faults))
}

impl Gate<'_> {
    pub fn judge(&mut self, model: &mut dyn Model) -> Verdict {
        match self.steps(model) {
            Ok((images, warnings)) => Verdict::Accepted { images, warnings },
            Err(Ok(why)) => Failure::halt(&why).map_or(Verdict::Refused(why), Verdict::Stop),
            Err(Err(failure)) => Verdict::Stop(failure),
        }
    }

    #[allow(clippy::type_complexity)]
    fn steps(
        &mut self,
        model: &mut dyn Model,
    ) -> Result<(Vec<Vec<u8>>, Vec<String>), Result<String, Failure>> {
        let no = |why: String| Err(Ok(why));
        let root = self.draft.root.clone();
        let world = World::load(&root);
        if !world.ok() {
            return no(format!(
                "the game does not compile:\n{}",
                diagnostics(&world, 12)
            ));
        }
        let broken: Vec<_> = rules::fresh(&world, self.allowed)
            .into_iter()
            .map(|found| found.text)
            .collect();
        if !broken.is_empty() {
            return no(format!(
                "the architecture is broken:\n{}",
                broken.join("\n")
            ));
        }
        let mine = scenarios(self.draft);
        let idle: Vec<_> = rules::idle(&world)
            .into_iter()
            .filter(|found| !self.allowed.contains(&found.key))
            .map(|found| found.text)
            .collect();
        if !idle.is_empty() && !std::mem::replace(self.idle, true) {
            return no(format!(
                "the player never meets these parts. Connect what the design wants, delete the rest:\n{}",
                idle.join("\n")
            ));
        }
        let touched = changed(self.draft, &world);
        let behaves = touched
            .iter()
            .filter_map(|address| world.resolve(address).ok())
            .any(|id| matches!(world.decls[id].item.kind, Kind::System | Kind::Handler));
        if mine.is_empty() && behaves && !self.task.requirements.is_empty() {
            return no(
                "no scenario proves the new behavior: add one to three with the op `test`".into(),
            );
        }
        let earlier: Vec<_> = run::scenarios(&root)
            .into_iter()
            .filter(|name| !mine.contains(name))
            .collect();
        let geometry = touched
            .iter()
            .filter_map(|address| world.resolve(address).ok())
            .any(|id| {
                matches!(
                    world.decls[id].item.kind,
                    Kind::Entity | Kind::Prefab | Kind::Mesh | Kind::Scene | Kind::Const
                )
            });
        let all: Vec<_> = mine.iter().chain(&earlier).cloned().collect();
        let (sandbox, stop, current) = (self.sandbox, self.stop, trace::current());
        // What can refuse the work runs together.
        let (played, surfaces) = std::thread::scope(|scope| {
            let surfaces = geometry.then(|| {
                scope.spawn(|| {
                    trace::follow(current.clone());
                    run::surfaces(sandbox, &root, stop)
                })
            });
            (
                play_seen(sandbox, &root, &all, stop),
                surfaces.map(|thread| thread.join().unwrap()),
            )
        });
        let (mut failed, seen) = played.map_err(Ok)?;
        let mut warnings = Vec::new();
        for (name, _) in forget(self.draft, &mut failed).map_err(Ok)? {
            // While a whole game is built, its rules come and go.
            if !self.task.design.starts_with(crate::plan::WHOLE) {
                warnings.push(format!(
                    "the check `{name}` no longer fits the game and is removed"
                ));
            }
        }
        if let Some((name, why)) = failed.iter().find(|(name, _)| mine.contains(name)) {
            return no(format!("scenario `{name}` fails:\n{}", why.text));
        }
        for (name, why) in &failed {
            let text = &why.text;
            // A scenario that the game already failed is not the fault of the task.
            let old = run::play(self.sandbox, &self.draft.game, name, &[], self.stop)
                .is_ok_and(|played| !played.passed());
            if !old {
                return no(format!(
                    "the change breaks the earlier scenario `{name}`. Repair the game if this rule still holds. If the task changes the rule, send the scenario again as it must be now, or delete `tests.{name}`:\n{text}\n{}",
                    std::fs::read_to_string(root.join("tests").join(format!("{name}.play")))
                        .unwrap_or_default()
                        .trim()
                ));
            }
        }
        if let Some(after) = surfaces {
            let after = after.map_err(Ok)?;
            let count = |report: &Value| report["visible"].as_array().map_or(0, Vec::len);
            if count(&after) > 0 {
                let before =
                    run::surfaces(self.sandbox, &self.draft.game, self.stop).unwrap_or(Value::Null);
                let known: BTreeSet<_> = before["visible"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(Value::to_string)
                    .collect();
                let new: Vec<_> = after["visible"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(Value::to_string)
                    .filter(|c| !known.contains(c))
                    .collect();
                if count(&after) > count(&before) {
                    let list: Vec<_> = new
                        .iter()
                        .take(4)
                        .map(|conflict| crate::context::cut(conflict, 400))
                        .collect();
                    return no(format!(
                        "{} faces share a plane and flicker. One part must overhang the other, or stand 5 mm proud:\n{}",
                        count(&after) - count(&before),
                        list.join("\n")
                    ));
                }
            }
        }
        let mut images = Vec::new();
        for (name, pictures) in seen.into_iter().filter(|(name, _)| mine.contains(name)) {
            for (sentence, png) in pictures {
                let (seen, why) = self.look(model, &sentence, &png).map_err(Err)?;
                if !seen {
                    let refusals = self.images.entry(sentence.clone()).or_insert(0);
                    *refusals += 1;
                    if *refusals < 2 {
                        return no(format!(
                            "the image of `{name}` does not show \"{sentence}\": {why}"
                        ));
                    }
                    if !(self.ask)(&sentence, &png) {
                        return no(format!(
                            "the user looked at the image of `{name}`: \"{sentence}\" is not true"
                        ));
                    }
                }
                images.push(png);
            }
        }
        // Side by side, both games bear the same load.
        let (now, old, photo) = std::thread::scope(|scope| {
            let old = scope.spawn(|| {
                trace::follow(current.clone());
                run::speed(sandbox, &self.draft.game, None, "", MEASURED, stop)
            });
            let photo = scope.spawn(|| {
                trace::follow(current.clone());
                photo(sandbox, &root, stop)
            });
            (
                run::speed(sandbox, &root, None, "", MEASURED, stop),
                old.join().unwrap(),
                photo.join().unwrap(),
            )
        });
        if let Some((png, mut faults)) = photo {
            if !faults.is_empty()
                && let Some((_, known)) = self::photo(self.sandbox, &self.draft.game, self.stop)
            {
                faults.retain(|fault| !known.contains(fault));
            }
            if !faults.is_empty() {
                return no(format!(
                    "the interface has faults:\n{}",
                    faults.into_iter().take(6).collect::<Vec<_>>().join("\n")
                ));
            }
            if images.is_empty() {
                images.push(png);
            }
        }
        let (now, _) = now.map_err(Ok)?;
        if let Ok((old, _)) = old {
            // Small games change by a few microseconds without meaning.
            if now > old * 1.2 && now - old > 200.0 {
                warnings.push(format!(
                    "the systems of the game take {:.1} ms per tick, it was {:.1} ms",
                    now / 1000.0,
                    old / 1000.0
                ));
            }
        }
        Ok((images, warnings))
    }

    /// A separate look, by a call that never saw the code.
    fn look(
        &mut self,
        model: &mut dyn Model,
        sentence: &str,
        png: &[u8],
    ) -> Result<(bool, String), Failure> {
        let schema = json!({"type": "object", "additionalProperties": false, "required": ["seen", "why"],
            "properties": {"seen": {"type": "boolean"}, "why": {"type": "string"}}});
        let question = format!("Is this sentence true in the picture? \"{sentence}\"");
        let input = [
            json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": question}, picture(png)]}),
        ];
        let request = Request {
            instructions: "You look at one picture of a video game and check one sentence. Answer only from what is visible. `why` says in one short sentence what you see instead when it is not true.",
            input: &input,
            tools: &[],
            effort: Effort::Medium,
            schema: Some(("look", &schema)),
        };
        let answer = model.respond(&request, self.stop)?;
        *self.usage += answer.usage;
        let text = answer.text();
        let value: Value = serde_json::from_str(text.trim()).unwrap_or(Value::Null);
        Ok((
            value["seen"] == true,
            value["why"].as_str().unwrap_or(&text).to_owned(),
        ))
    }
}
