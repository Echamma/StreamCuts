//! What goes on in the background: exports (one after another), captions, editing proxies, scene detection,
//! auto-reframe and loudness, besides Codex (see `codex_panel`). It all carries on whether StreamCuts is on screen or
//! not, and what it makes goes into the project it was for, even when another one is open by then.

use super::*;
use crate::transcribe;
use crate::watch::Watch;
use crate::worker::{Found, Work};
use std::sync::mpsc::TryRecvError;

/// The export that's rendering.
pub(super) struct Rendering {
    id: String,
    run: Export,
    output: PathBuf,
    started: Instant,
}

/// Long work for a project.
pub(super) struct Task {
    id: u64,
    kind: TaskKind,
    title: String,
    /// The project it's for, and its name.
    project: String,
    name: String,
    started: Instant,
    watch: Watch,
    /// How many things it has come back with (captions do for each clip), how many of those were no use, and why.
    results: usize,
    failed: usize,
    problems: Vec<String>,
    /// The captions it has made so far.
    captions: usize,
    /// What to say when it's over.
    said: String,
}

/// What long work is doing, and to which media or clip.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum TaskKind {
    Captions,
    Scenes(String),
    Reframe(String),
    Proxy(String),
    Loudness(String),
}

/// What became of something long work made.
enum Made {
    Captions(usize),
    /// What to say about it.
    Done(String),
}

pub(super) fn working(tasks: &[Task], kind: &TaskKind) -> bool {
    tasks.iter().any(|task| &task.kind == kind)
}

/// Puts something long work made into its project.
fn put_in(found: Found, project: &mut Project) -> Result<Made, String> {
    const GONE: &str = "The clip it was for is gone.";
    match found {
        Found::Speech { speech, known, said } => {
            transcribe::caption(project, &speech, &known, &said).map(Made::Captions).ok_or_else(|| GONE.into())
        }
        Found::Scenes { media_id, cuts } => Ok(Made::Done(match project.mark_scenes(&media_id, &cuts) {
            0 => "No scene changes found in the clips on the timeline".into(),
            1 => "1 scene change marked".into(),
            n => format!("{n} scene changes marked"),
        })),
        Found::Focus { clip, track } => {
            let clip = project.clip_mut(&clip).ok_or(GONE)?;
            if clip.framing == Framing::Fit {
                clip.framing = Framing::Fill { x: 0.5, y: 0.5 };
            }
            clip.follow = track;
            Ok(Made::Done("Reframed: the crop follows the action".into()))
        }
        Found::Loudness { clip, normalize, lufs } => {
            let clip = project.clip_mut(&clip).ok_or(GONE)?;
            let volume = clip.volume as f64;
            // The measure is of the source; the clip plays it at its volume.
            let heard = lufs + 20.0 * volume.max(1e-6).log10();
            if !normalize {
                return Ok(Made::Done(format!("This clip plays at {heard:.1} LUFS (social apps play at -14)")));
            }
            // To -14 LUFS, within what the volume slider allows (0-200 %).
            let target = (volume * 10f64.powf((-14.0 - heard) / 20.0)).clamp(0.0, 2.0);
            clip.volume = target as f32;
            Ok(Made::Done(format!("Was {heard:.1} LUFS; volume set to {:.0} %", target * 100.0)))
        }
        // Proxies belong to the file, not to a project.
        Found::Proxy { .. } => Ok(Made::Done("Proxy ready: playback reads it; paused frames and exports use the original".into())),
    }
}

impl StreamCuts {
    /// Keeps everything in the background moving.
    pub(super) fn background(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        self.drain_worker(ctx);
        self.codex_poll();
        self.finish_export();
        self.render_next(ctx);
        self.autosave(ctx);
        self.tell(host);
    }

    /// Passes on what there is to say.
    pub(super) fn tell(&mut self, host: &mut dyn Host) {
        for path in self.exported.drain(..) {
            host.exported(path);
        }
        for text in self.toasts.drain(..) {
            host.toast(text);
        }
        for (text, started) in self.done.drain(..) {
            host.done(text, started);
        }
        for error in self.errors.drain(..) {
            host.error(error);
        }
    }

    /// Saves a moment after the last edit.
    fn autosave(&mut self, ctx: &egui::Context) {
        let Some(at) = self.edited_at else { return };
        if at.elapsed() <= Duration::from_millis(800) {
            return ctx.request_repaint_after(Duration::from_millis(850));
        }
        match self.save() {
            Ok(()) => self.unsaved = false,
            Err(error) => {
                // It's tried again in a few seconds, which only has to be said once.
                self.edited_at = Some(Instant::now() + Duration::from_secs(4));
                if !std::mem::replace(&mut self.unsaved, true) {
                    self.errors.push(format!("{} couldn't be saved: {error}", self.project.name));
                }
                ctx.request_repaint_after(Duration::from_secs(5));
            }
        }
    }

    // ---- Long work ----

    /// Starts long work for the open project.
    pub(super) fn start_work(&mut self, kind: TaskKind, title: impl Into<String>, work: Work) {
        self.last_task += 1;
        let watch = Watch::default();
        self.tasks.push(Task {
            id: self.last_task,
            kind,
            title: title.into(),
            project: self.project.id.clone(),
            name: self.project.name.clone(),
            started: Instant::now(),
            watch: watch.clone(),
            results: 0,
            failed: 0,
            problems: Vec::new(),
            captions: 0,
            said: String::new(),
        });
        self.worker.send(Job::Long { task: self.last_task, watch, work });
    }

    pub(super) fn working_on(&self, kind: &TaskKind) -> bool {
        working(&self.tasks, kind)
    }

    /// Takes in something long work made, or why it couldn't.
    pub(super) fn found(&mut self, id: u64, result: Result<Found, String>) {
        let Some(at) = self.tasks.iter().position(|task| task.id == id) else { return };
        let project = self.tasks[at].project.clone();
        let made = result.and_then(|found| {
            if let Found::Proxy { media_id, file } = &found {
                self.preview.proxies.insert(media_id.clone(), file.clone());
                put_in(found, &mut self.project)
            } else if project == self.project.id {
                let before = self.project.clone();
                let made = put_in(found, &mut self.project);
                if self.project != before {
                    self.history.record(&before);
                    self.edited();
                }
                made
            } else {
                self.change_closed(&project, |project| put_in(found, project))
            }
        });
        let task = &mut self.tasks[at];
        task.results += 1;
        match made {
            Ok(Made::Captions(count)) => task.captions += count,
            Ok(Made::Done(text)) => task.said = text,
            Err(error) => {
                task.failed += 1;
                if !task.problems.contains(&error) {
                    task.problems.push(error);
                }
            }
        }
    }

    /// Changes a project that isn't open, in its file.
    fn change_closed<T>(&self, id: &str, change: impl FnOnce(&mut Project) -> Result<T, String>) -> Result<T, String> {
        let file = storage::find(&self.place.projects_dir, id).ok_or("The project it was for is gone.")?;
        let mut project = storage::load(&file)?;
        let made = change(&mut project)?;
        storage::rewrite(&file, &project)?;
        Ok(made)
    }

    /// Long work is over: says how it went.
    pub(super) fn over(&mut self, id: u64) {
        let Some(at) = self.tasks.iter().position(|task| task.id == id) else { return };
        let task = self.tasks.remove(at);
        // In which project, when that's not the one on screen.
        let place = if task.project == self.project.id { String::new() } else { format!(" ({})", task.name) };
        let captions = match task.captions {
            0 => "No speech found for captions".to_owned(),
            1 => "Added 1 caption".to_owned(),
            n => format!("Added {n} captions"),
        };
        if task.watch.stopped() {
            let kept = if task.captions > 0 { format!(". {captions}") } else { String::new() };
            let title = task.title[..1].to_lowercase() + &task.title[1..];
            return self.toasts.push(format!("Stopped {title}{kept}{place}"));
        }
        if task.results == 0 {
            return self.errors.push(format!("{} stopped unexpectedly{place}.", task.title));
        }
        if task.failed > 0 {
            let what = if task.failed < task.results {
                format!("{} of {} clips got no captions", task.failed, task.results)
            } else {
                format!("{} didn't work", task.title)
            };
            self.errors.push(format!("{what}{place}: {}", task.problems.join(" ")));
        }
        if task.failed < task.results {
            let said = if task.kind == TaskKind::Captions { captions } else { task.said };
            self.done.push((format!("{said}{place}"), task.started));
        }
    }

    /// Makes captions for some clips of the open project, given with their media's files.
    pub(super) fn caption(&mut self, clips: Vec<transcribe::Speech>) {
        let known = self.project.tracks.iter().flat_map(|track| &track.clips).map(|clip| clip.id.clone()).collect();
        self.start_work(TaskKind::Captions, "Making captions", Work::Captions { clips, known: Arc::new(known) });
    }

    // ---- Exports ----

    /// Adds exports to render after those there are already.
    pub(super) fn export(&mut self, exports: Vec<Queued>) {
        self.queue.extend(exports);
        // The last few that are over are enough to look back on.
        let is_over = |export: &Queued| !matches!(export.status, Status::Waiting | Status::Rendering);
        let mut too_many = self.queue.iter().filter(|export| is_over(export)).count().saturating_sub(8);
        self.queue.retain(|export| {
            let drop = too_many > 0 && is_over(export);
            too_many -= drop as usize;
            !drop
        });
    }

    /// Starts the next export when nothing is rendering.
    fn render_next(&mut self, ctx: &egui::Context) {
        while self.rendering.is_none() {
            let Some(export) = self.queue.iter_mut().find(|export| export.status == Status::Waiting) else { return };
            match start_export(export, &self.place.exports_dir, ctx) {
                Ok((run, output)) => {
                    export.status = Status::Rendering;
                    self.rendering = Some(Rendering { id: export.id.clone(), run, output, started: Instant::now() });
                }
                Err(error) => {
                    self.errors.push(format!("{} couldn't be exported: {error}", export.name));
                    export.status = Status::Failed(error);
                }
            }
        }
    }

    /// Takes in the export that was rendering, once it's over.
    fn finish_export(&mut self) {
        let Some(rendering) = &self.rendering else { return };
        let result = match rendering.run.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("It stopped unexpectedly.".into()),
        };
        let Some(Rendering { id, run, output, .. }) = self.rendering.take() else { return };
        if result.is_ok() {
            self.exported.push(output.clone());
        }
        let Some(export) = self.queue.iter_mut().find(|export| export.id == id) else { return };
        export.status = match result {
            Ok(()) => Status::Done(output),
            Err(_) if run.watch.stopped() => {
                self.toasts.push(format!("Stopped exporting {}", export.name));
                Status::Stopped
            }
            Err(error) => {
                self.errors.push(format!("{} couldn't be exported: {error}", export.name));
                Status::Failed(error)
            }
        };
    }

    /// Stops an export that's rendering, or takes back one that's waiting.
    pub(super) fn stop_export(&mut self, id: &str) {
        if let Some(rendering) = self.rendering.as_ref().filter(|rendering| rendering.id == id) {
            rendering.run.watch.stop();
        } else if let Some(export) = self.queue.iter_mut().find(|export| export.id == id && export.status == Status::Waiting) {
            export.status = Status::Stopped;
        }
    }

    // ---- The list of jobs ----

    pub(super) fn all_work(&self) -> Vec<canopy_ui::Job> {
        use canopy_ui::Job;
        let mut jobs = Vec::new();
        for export in &self.queue {
            let (id, title) = (format!("export:{}", export.id), format!("Exporting {}", export.name));
            match (&export.status, &self.rendering) {
                (Status::Waiting, _) => jobs.push(Job { started: None, ..Job::new(id, title, Instant::now()) }),
                (Status::Rendering, Some(rendering)) => {
                    let progress = Some(rendering.run.watch.step().progress.unwrap_or(0.0));
                    jobs.push(Job { progress, ..Job::new(id, title, rendering.started) });
                }
                _ => {}
            }
        }
        for task in &self.tasks {
            let title = if task.project == self.project.id { task.title.clone() } else { format!("{} · {}", task.title, task.name) };
            let step = task.watch.step();
            jobs.push(Job { detail: step.text, progress: step.progress, ..Job::new(format!("task:{}", task.id), title, task.started) });
        }
        jobs.extend(self.codex_job());
        jobs
    }

    pub(super) fn stop_work(&mut self, id: &str) {
        if let Some(export) = id.strip_prefix("export:") {
            self.stop_export(export);
        } else if let Some(task) = id.strip_prefix("task:") {
            if let Some(task) = self.tasks.iter().find(|t| t.id.to_string() == task) {
                task.watch.stop();
            }
        } else {
            self.codex_stop();
        }
    }
}

/// Starts rendering an export into `folder`, under a name that's free there.
fn start_export(export: &Queued, folder: &std::path::Path, ctx: &egui::Context) -> Result<(Export, PathBuf), String> {
    if let Some(media) = export.project.missing_media().first() {
        return Err(format!("{} is missing. Click it in Media to find it.", media.name));
    }
    std::fs::create_dir_all(folder).map_err(|e| format!("Couldn't make {} ({e}).", folder.display()))?;
    let name = format!("{}.{}", export.name, export.project.export_format.extension());
    let output = folder.join(canopy_ui::canopy_core::files::unique_name(folder, &name));
    Ok((export::start(&export.project, &output, ctx.clone())?, output))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Attributes, Media};
    use crate::transcribe::{Said, Speech};

    /// A host that keeps what it's told.
    #[derive(Default)]
    struct Heard {
        toasts: Vec<String>,
        done: Vec<String>,
        errors: Vec<String>,
        exported: Vec<PathBuf>,
    }

    impl Host for Heard {
        fn toast(&mut self, text: String) {
            self.toasts.push(text);
        }
        fn exported(&mut self, path: PathBuf) {
            self.exported.push(path);
        }
        fn done(&mut self, text: String, _: Instant) {
            self.done.push(text);
        }
        fn error(&mut self, text: String) {
            self.errors.push(text);
        }
    }

    fn app(name: &str) -> (PathBuf, StreamCuts, egui::Context) {
        let dir = std::env::temp_dir().join(format!("streamcuts-background-{name}-{}", crate::project::new_id()));
        let place = Place { space: None, projects_dir: dir.join("projects"), data_dir: dir.join("data"), exports_dir: dir.join("exports") };
        let ctx = egui::Context::default();
        (dir, StreamCuts::new(place, &ctx), ctx)
    }

    /// Ticks, as Canopy does with StreamCuts out of sight, until there's nothing going on.
    fn finish(app: &mut StreamCuts, ctx: &egui::Context) -> Heard {
        let mut heard = Heard::default();
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            app.tick(ctx, &mut heard);
            if app.jobs().is_empty() || Instant::now() > until {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(app.jobs().is_empty(), "still going");
        heard
    }

    /// A project with a picture on its timeline for `seconds`.
    fn picture(dir: &std::path::Path, name: &str, seconds: f64) -> Project {
        std::fs::create_dir_all(dir).unwrap();
        let file = dir.join("red.png");
        image::RgbaImage::from_pixel(64, 36, image::Rgba([200, 40, 40, 255])).save(&file).unwrap();
        let mut project = Project::new(name);
        (project.width, project.height) = (64, 36);
        let media = project.add_media(crate::ffmpeg::probe(&file).unwrap());
        let clip = project.place(&media, None, 0.0).unwrap();
        project.clip_mut(&clip).unwrap().duration = seconds;
        project
    }

    /// A project with a talking clip from 0 to 8 (its file isn't there), and what's to be listened to for it.
    fn talk(name: &str) -> (Project, Speech) {
        let mut project = Project::new(name);
        let media = project.add_media(Media {
            id: "m".into(),
            path: "Z:/nowhere/talk.mp4".into(),
            name: "talk.mp4".into(),
            kind: MediaKind::Video,
            duration: 8.0,
            width: 1920,
            height: 1080,
            has_audio: true,
            frame_rate: 30.0,
            attributes: Attributes::default(),
        });
        let clip = project.place(&media, Some(0), 0.0).unwrap();
        let speech = Speech::of(project.clip(&clip).unwrap(), std::path::Path::new("Z:/nowhere/talk.mp4"));
        (project, speech)
    }

    /// A task for the open project that only says what the test has it say.
    fn task(app: &mut StreamCuts, kind: TaskKind, title: &str) -> u64 {
        app.last_task += 1;
        app.tasks.push(Task {
            id: app.last_task, kind, title: title.into(), project: app.project.id.clone(), name: app.project.name.clone(), started: Instant::now(),
            watch: Watch::default(), results: 0, failed: 0, problems: Vec::new(), captions: 0, said: String::new(),
        });
        app.last_task
    }

    fn spoken(speech: &Speech, text: &str) -> Result<Found, String> {
        let said = vec![Said { start: 1.0, end: 2.0, text: text.into(), words: Vec::new() }];
        Ok(Found::Speech { speech: speech.clone(), known: Arc::default(), said })
    }

    #[test]
    fn exports_render_one_after_another_out_of_sight() {
        let (dir, mut app, ctx) = app("exports");
        app.open(picture(&dir, "Trip", 0.2));
        let tiny = Preset { width: 32, height: 32, fps: 5, ..Preset::of(&app.project, "Tiny") };
        let as_is = || Queued::as_is(app.project.clone(), "Trip".into());
        let (one, two, three) = (as_is(), Queued::new(&app.project, &tiny), as_is());
        app.export(vec![one, two, three]);
        let jobs = app.jobs();
        assert_eq!(jobs.iter().map(|job| job.title.as_str()).collect::<Vec<_>>(), ["Exporting Trip", "Exporting Trip - Tiny", "Exporting Trip"]);
        app.tick(&ctx, &mut Heard::default());
        let jobs = app.jobs();
        assert!(jobs[0].started.is_some() && jobs[0].progress.is_some(), "rendering");
        assert!(jobs[1].started.is_none() && jobs[1].stops, "waiting its turn");
        // Another project opened meanwhile isn't what's exported. One that's waiting can be taken back.
        app.open(Project::new("Another"));
        app.stop_job(&jobs[2].id);
        let heard = finish(&mut app, &ctx);
        let names: Vec<_> = heard.exported.iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!((names.join(", ").as_str(), heard.errors.len()), ("Trip.mp4, Trip - Tiny.mp4", 0));
        assert_eq!(crate::ffmpeg::probe(&heard.exported[1]).map(|media| media.width), Ok(32));
        assert_eq!(app.queue[2].status, Status::Stopped);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_export_that_is_stopped_or_fails_says_so_and_the_next_one_goes_on() {
        let (dir, mut app, ctx) = app("failures");
        let long = picture(&dir, "Long", 3600.0);
        let (missing, _) = talk("Missing");
        let short = picture(&dir, "Short", 0.2);
        let exports = [long, missing, Project::new("Empty"), short].map(|project| {
            let name = project.name.clone();
            Queued::as_is(project, name)
        });
        app.export(exports.into());
        let mut heard = Heard::default();
        let until = Instant::now() + Duration::from_secs(30);
        while app.jobs()[0].progress.is_none_or(|done| done <= 0.0) && Instant::now() < until {
            app.tick(&ctx, &mut heard);
            std::thread::sleep(Duration::from_millis(20));
        }
        app.stop_job(&app.jobs()[0].id);
        let heard = finish(&mut app, &ctx);
        assert_eq!(heard.toasts, ["Stopped exporting Long"]);
        assert_eq!(heard.errors[0], "Missing couldn't be exported: talk.mp4 is missing. Click it in Media to find it.");
        assert!(heard.errors.len() == 2 && heard.errors[1].starts_with("Empty couldn't be exported: "), "{:?}", heard.errors);
        assert_eq!(heard.exported, [dir.join("exports").join("Short.mp4")]);
        assert_eq!(std::fs::read_dir(dir.join("exports")).unwrap().count(), 1, "nothing half done");

        // Only so many that are over are kept.
        let again = (0..20).map(|n| Queued { status: Status::Stopped, ..Queued::as_is(Project::new("Old"), n.to_string()) });
        app.export(again.collect());
        assert_eq!(app.queue.iter().map(|export| export.name.as_str()).collect::<Vec<_>>(), ["12", "13", "14", "15", "16", "17", "18", "19"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn captions_go_into_the_project_they_were_asked_for_in() {
        let (dir, mut app, ctx) = app("captions");
        let (project, speech) = talk("Talk");
        app.open(project);
        let id = task(&mut app, TaskKind::Captions, "Making captions");
        assert!(app.working_on(&TaskKind::Captions));
        // The first clip's, while it's open: one step that can be undone.
        app.found(id, spoken(&speech, "Hello"));
        assert_eq!(app.project.captions.len(), 1);
        assert!(app.history.undo(&mut app.project) && app.project.captions.is_empty());
        // The second's, with another project open by then.
        let saved_at = app.save().map(|()| app.project.saved_at).unwrap();
        let talk = app.project.id.clone();
        app.open(picture(&dir, "Another", 1.0));
        let older = storage::load(&storage::find(&app.place.projects_dir, &talk).unwrap()).unwrap().saved_at;
        assert!(older >= saved_at);
        app.found(id, spoken(&speech, "Again"));
        app.found(id, Err("This clip has no sound to caption.".into()));
        assert!(app.project.captions.is_empty());
        let jobs = app.jobs();
        assert_eq!((jobs.len(), jobs[0].title.as_str()), (1, "Making captions · Talk"));
        app.over(id);
        let heard = finish(&mut app, &ctx);
        assert_eq!(heard.done, ["Added 2 captions (Talk)"]);
        assert_eq!(heard.errors, ["1 of 3 clips got no captions (Talk): This clip has no sound to caption."]);
        let written = storage::load(&storage::find(&app.place.projects_dir, &talk).unwrap()).unwrap();
        assert_eq!((written.captions[0].text.as_str(), written.saved_at), ("Again", older), "no newer than the one that's open");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn long_work_says_how_it_went() {
        let (dir, mut app, ctx) = app("how");
        let (project, speech) = talk("Talk");
        app.open(project);
        // Stopped: what there was by then stays.
        let id = task(&mut app, TaskKind::Captions, "Making captions");
        app.found(id, spoken(&speech, "Hello"));
        app.stop_job(&format!("task:{id}"));
        app.found(id, Err(crate::watch::STOPPED.into()));
        app.over(id);
        let heard = finish(&mut app, &ctx);
        assert_eq!((heard.toasts, heard.errors.len()), (vec!["Stopped making captions. Added 1 caption".to_owned()], 0));
        assert_eq!(app.project.captions.len(), 1);
        // Gone wrong without a word, for a clip that's gone, and for its own reasons.
        let id = task(&mut app, TaskKind::Reframe("c".into()), "Reframing talk.mp4");
        app.over(id);
        let id = task(&mut app, TaskKind::Reframe("c".into()), "Reframing talk.mp4");
        app.found(id, Ok(Found::Focus { clip: "c".into(), track: Vec::new() }));
        app.over(id);
        let id = task(&mut app, TaskKind::Proxy("m".into()), "Making a proxy of talk.mp4");
        app.found(id, Err("FFmpeg couldn't make a proxy: no room.".into()));
        app.over(id);
        let heard = finish(&mut app, &ctx);
        assert!(heard.done.is_empty());
        assert_eq!(
            heard.errors,
            [
                "Reframing talk.mp4 stopped unexpectedly.",
                "Reframing talk.mp4 didn't work: The clip it was for is gone.",
                "Making a proxy of talk.mp4 didn't work: FFmpeg couldn't make a proxy: no room.",
            ]
        );
        // Found where the clip is, and undone in one go. (Volume at 100%, -20 LUFS to -14 is about double.)
        let id = task(&mut app, TaskKind::Loudness(speech.clip.clone()), "Measuring the loudness of talk.mp4");
        app.found(id, Ok(Found::Loudness { clip: speech.clip.clone(), normalize: true, lufs: -20.0 }));
        app.over(id);
        assert_eq!(finish(&mut app, &ctx).done, ["Was -20.0 LUFS; volume set to 200 %"]);
        assert!((app.project.clip(&speech.clip).unwrap().volume - 1.995).abs() < 0.01);
        assert!(app.history.undo(&mut app.project) && app.project.clip(&speech.clip).unwrap().volume == 1.0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn captions_that_cannot_be_made_are_over_in_the_end() {
        let (dir, mut app, ctx) = app("no-sound");
        let (project, speech) = talk("Talk");
        app.open(project);
        app.caption(vec![speech]);
        assert!(app.working_on(&TaskKind::Captions));
        let heard = finish(&mut app, &ctx);
        assert!(heard.errors.len() == 1 && heard.errors[0].starts_with("Making captions didn't work: "), "{:?}", heard.errors);
        assert!(heard.done.is_empty() && !app.working_on(&TaskKind::Captions));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_project_that_cannot_be_saved_is_kept_and_says_so_once() {
        let (dir, mut app, ctx) = app("unsaved");
        app.open(talk("Talk").0);
        let projects = app.place.projects_dir.clone();
        let _ = std::fs::remove_dir_all(&projects);
        // A file where its folder should be.
        std::fs::write(&projects, "").unwrap();
        app.edited_at = Some(Instant::now() - Duration::from_secs(1));
        let mut heard = Heard::default();
        for _ in 0..3 {
            app.tick(&ctx, &mut heard);
            app.edited_at = app.edited_at.map(|_| Instant::now() - Duration::from_secs(1));
        }
        assert!(heard.errors.len() == 1 && heard.errors[0].starts_with("Talk couldn't be saved"), "{:?}", heard.errors);
        assert!(app.edited_at.is_some(), "it'll be tried again");
        // Another project can't take its place meanwhile.
        app.open(Project::new("Another"));
        assert_eq!(app.project.name, "Talk");
        std::fs::remove_file(&projects).unwrap();
        app.tick(&ctx, &mut heard);
        assert!(app.edited_at.is_none() && !app.unsaved && storage::find(&projects, &app.project.id).is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
