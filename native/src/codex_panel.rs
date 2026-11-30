//! The Codex panel, at the right of StreamCuts' pane: a chat with Codex about the open project. "Edit my video" asks
//! for a full edit; anything typed asks for a change (or a question); each answer is carried out at once as one undo
//! step and said in the chat. The transcript Codex reads can be worked out again ("Refresh transcript"), and "Find
//! shorts" looks for moments to cut out as 9:16 shorts. The keys for GIPHY, Pixabay and Freesound and the sound,
//! picture and video folders are Canopy's shared settings (its gear; here too when StreamCuts runs alone). The chat (and Codex's side of the conversation) is kept per project in the app's data folder.

use super::*;
use crate::autoedit;
use crate::codex::{self, Plan};
use crate::project::Media;
use crate::speech::{self, Spoken};
use crate::stock::{self, Keys};
use crate::watch::Watch;
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

const FULL_EDIT: &str = "Edit this video properly: cut the dead air, false starts and boring bits; add GIFs, pictures, sound effects and titles where they fit; and give the cuts transitions.";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// Canopy's shared settings as last read (never saved here: see `stock::migrate`).
    #[serde(skip)]
    keys: Keys,
    model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Message {
    mine: bool,
    text: String,
    #[serde(default)]
    notes: Vec<String>,
    #[serde(default)]
    problems: Vec<String>,
}

impl Message {
    fn from_codex(text: impl Into<String>) -> Self {
        Self { mine: false, text: text.into(), notes: Vec::new(), problems: Vec::new() }
    }
}

/// A project's chat, kept in its Codex folder.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    thread: Option<String>,
    messages: Vec<Message>,
}

impl Saved {
    fn load(dir: &std::path::Path) -> Self {
        std::fs::read(dir.join("chat.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save(&self, dir: &std::path::Path) {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(dir.join("chat.json"), serde_json::to_vec_pretty(self).unwrap_or_default());
    }
}

enum Ask {
    Edit(String),
    Shorts(String),
    Refresh,
}

/// What Codex makes.
#[derive(Serialize, Deserialize)]
enum Made {
    Edit(Edit),
    Shorts {
        media: String,
        suggestions: Vec<Suggestion>,
    },
    /// A fresh transcript, with this many words.
    Transcript(usize),
}

impl Made {
    /// Whether it waits until its project is open: it changes it, or is something to pick from.
    fn waits(&self) -> bool {
        match self {
            Made::Edit(edit) => edit.changes(),
            Made::Shorts { suggestions, .. } => !suggestions.is_empty(),
            Made::Transcript(_) => false,
        }
    }
}

/// Codex's answer, with what was fetched for it and the words it was given.
#[derive(Serialize, Deserialize)]
struct Edit {
    thread: Option<String>,
    plan: Plan,
    fetched: HashMap<usize, Result<(Media, String), String>>,
    words: Vec<Spoken>,
}

impl Edit {
    /// Whether it changes anything, or just answers.
    fn changes(&self) -> bool {
        !self.plan.operations.is_empty() || self.plan.transition_for_bare_cuts.is_some()
    }
}

/// What Codex made for a project that wasn't open, in its Codex folder until it is.
const HELD: &str = "made.json";

fn hold(dir: &std::path::Path, made: &Made) -> Result<(), String> {
    let json = serde_json::to_vec(made).map_err(|e| e.to_string())?;
    canopy_ui::canopy_core::files::write_atomic(&dir.join(HELD), &json).map_err(|e| e.0)
}

struct Running {
    /// The project it's for, and its name.
    project: String,
    name: String,
    /// "Codex is working on"
    doing: &'static str,
    started: Instant,
    watch: Watch,
    done: Receiver<Result<Made, String>>,
}

#[derive(Default)]
pub(super) struct CodexPanel {
    pub(super) open: bool,
    /// The project whose chat is loaded.
    loaded: Option<String>,
    saved: Saved,
    settings: Option<Settings>,
    input: String,
    show_settings: bool,
    show_transcript: bool,
    running: Option<Running>,
    /// The timeline's words as last worked out, and for which edit.
    words: Vec<Spoken>,
    words_for: Option<(String, Option<Instant>)>,
    focus_input: bool,
    /// The shared keys and folders, and when they were read (again a second later, so Canopy's Settings apply).
    keys_read: Option<(Instant, Keys)>,
}

fn folder(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("codex")
}

impl StreamCuts {
    fn codex_dir(&self) -> PathBuf {
        folder(&self.place.data_dir).join(&self.project.id)
    }

    /// Where Codex's downloads for this project go: beside the project, so they travel with it.
    fn codex_assets(&self) -> PathBuf {
        let name = canopy_ui::canopy_core::files::safe_file_name(&self.project.name);
        self.place.projects_dir.join("Codex assets").join(format!("{name}--{}", &self.project.id[..8]))
    }

    fn codex_settings(&mut self) -> Settings {
        if self.codex.settings.is_none() {
            // Keys set here before Canopy had one place for them go there first.
            stock::migrate(&self.place.data_dir);
            let loaded: Settings = std::fs::read(folder(&self.place.data_dir).join("settings.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            self.codex.settings = Some(loaded);
        }
        let mut settings = self.codex.settings.clone().unwrap();
        if settings.model.is_empty() {
            settings.model = codex::DEFAULT_MODEL.into();
        }
        if self.codex.keys_read.as_ref().is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(1)) {
            self.codex.keys_read = Some((Instant::now(), Keys::current()));
        }
        settings.keys = self.codex.keys_read.as_ref().map(|(_, keys)| keys.clone()).unwrap_or_default();
        settings
    }

    fn save_codex_settings(&self) {
        if let Some(settings) = &self.codex.settings {
            let dir = folder(&self.place.data_dir);
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("settings.json"), serde_json::to_vec_pretty(settings).unwrap_or_default());
        }
    }

    /// Loads this project's chat when the project changed.
    fn codex_load(&mut self) {
        if self.codex.loaded.as_deref() == Some(self.project.id.as_str()) {
            return;
        }
        self.codex.saved = Saved::load(&self.codex_dir());
        self.codex.loaded = Some(self.project.id.clone());
        self.codex.words_for = None;
    }

    fn codex_save(&self) {
        self.codex.saved.save(&self.codex_dir());
    }

    pub(super) fn codex_toggle(&mut self) {
        self.codex.open = !self.codex.open;
        if self.codex.open {
            self.codex_load();
            self.codex.focus_input = true;
        }
    }

    /// Sends something to Codex (or transcribes again) on a thread of its own.
    fn codex_start(&mut self, ask: Ask, ctx: &egui::Context) {
        if self.codex.running.is_some() {
            return;
        }
        self.codex_load();
        let settings = self.codex_settings();
        let project = self.project.clone();
        let data_dir = self.place.data_dir.clone();
        let assets = self.codex_assets();
        let dir = self.codex_dir();
        let thread = self.codex.saved.thread.clone();
        let (said, doing) = match &ask {
            Ask::Edit(text) => (Some(text.clone()), "Codex is working on"),
            Ask::Shorts(_) => (Some("Find shorts in this video.".into()), "Codex is looking for shorts in"),
            Ask::Refresh => (None, "Transcribing"),
        };
        self.codex.saved.messages.extend(said.map(|text| Message { mine: true, ..Message::from_codex(text) }));
        self.codex_save();
        let watch = Watch::default();
        watch.say("Starting");
        let (send, done) = channel();
        let running = Running { project: project.id.clone(), name: project.name.clone(), doing, started: Instant::now(), watch: watch.clone(), done };
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = send.send(work(ask, &project, &data_dir, &assets, &dir, &settings, thread, &watch));
            ctx.request_repaint();
        });
        self.codex.running = Some(running);
    }

    /// Takes in what Codex made, for the project it was asked in. When another one is open by now, what changes it
    /// waits until it's opened again (see [`Self::codex_take_held`]).
    pub(super) fn codex_poll(&mut self) {
        let Some(running) = &self.codex.running else { return };
        let made = match running.done.try_recv() {
            Ok(made) => made,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("It stopped unexpectedly.".into()),
        };
        let Some(Running { project, name, started, watch, .. }) = self.codex.running.take() else { return };
        let here = project == self.project.id;
        let dir = folder(&self.place.data_dir).join(&project);
        let mut saved = if here {
            self.codex_load();
            std::mem::take(&mut self.codex.saved)
        } else {
            Saved::load(&dir)
        };
        // What to say about it outside the chat.
        let mut say = None;
        match made {
            Ok(made) => {
                if let Made::Edit(Edit { thread: Some(thread), .. }) = &made {
                    saved.thread = Some(thread.clone());
                }
                if here || !made.waits() {
                    let (message, text) = self.take_in(made);
                    saved.messages.push(message);
                    say = Some(if here { text.to_owned() } else { format!("{text} ({name})") });
                } else {
                    match hold(&dir, &made) {
                        Ok(()) => say = Some(format!("Codex is done with {name}. Open it and what Codex made goes in.")),
                        Err(error) => self.errors.push(format!("What Codex made for {name} couldn't be kept: {error}")),
                    }
                }
            }
            Err(_) if watch.stopped() => {
                saved.messages.push(Message::from_codex("Stopped. Nothing was changed."));
                self.toasts.push(if here { "Codex has stopped".into() } else { format!("Codex has stopped ({name})") });
            }
            Err(error) => {
                self.errors.push(if here { format!("Codex: {error}") } else { format!("Codex ({name}): {error}") });
                saved.messages.push(Message { problems: vec![error], ..Message::from_codex("") });
            }
        }
        if let Some(text) = say {
            self.done.push((text, started));
        }
        saved.save(&dir);
        if here {
            self.codex.saved = saved;
        } else if self.codex.loaded.as_ref() == Some(&project) {
            // Its chat has changed since it was read.
            self.codex.loaded = None;
        }
    }

    /// Puts what Codex made into the open project. Returns what the chat says about it, and what's said outside it.
    fn take_in(&mut self, made: Made) -> (Message, &'static str) {
        match made {
            Made::Edit(edit) => {
                let changes = edit.changes();
                let Edit { plan, fetched, words, .. } = edit;
                let (mut notes, mut problems) = (Vec::new(), Vec::new());
                if changes {
                    let before = self.project.clone();
                    let report = autoedit::apply(&mut self.project, &plan, &fetched, &words);
                    if self.project != before {
                        self.history.record(&before);
                        self.timeline.selection = report.added.clone();
                        self.request_looks();
                        self.edited();
                        notes.extend(report.done);
                        notes.push("Ctrl+Z takes it all back.".into());
                    }
                    if !report.credits.is_empty() {
                        notes.push(format!("From: {}.", report.credits.join("; ")));
                    }
                    problems = report.problems;
                }
                let said = if changes { "Codex has edited your video. Ctrl+Z takes it back." } else { "Codex has answered" };
                (Message { notes, problems, ..Message::from_codex(plan.reply) }, said)
            }
            Made::Shorts { suggestions, .. } if suggestions.is_empty() => {
                (Message::from_codex("I didn't find any moments that would work as shorts."), "Codex found no shorts")
            }
            Made::Shorts { media, suggestions } => {
                let n = suggestions.len();
                self.boss_plan = Some(BossPlan { media_id: media, suggestions });
                let text = format!("Found {n} short{}: pick one to open it as a 9:16 project.", if n == 1 { "" } else { "s" });
                (Message::from_codex(text), "Codex has found shorts")
            }
            Made::Transcript(words) => {
                self.codex.words_for = None;
                let text = format!("Transcript refreshed: {words} words. I'll use it from your next message.");
                (Message::from_codex(text), "The transcript has been refreshed")
            }
        }
    }

    /// Puts in what Codex made for this project while another one was open.
    pub(super) fn codex_take_held(&mut self) {
        let file = self.codex_dir().join(HELD);
        let Some(made) = std::fs::read(&file).ok().and_then(|bytes| serde_json::from_slice::<Made>(&bytes).ok()) else { return };
        // It only goes in once, however that goes.
        if std::fs::remove_file(&file).is_err() {
            return;
        }
        self.codex_load();
        let (message, said) = self.take_in(made);
        self.codex.saved.messages.push(message);
        self.codex_save();
        self.toasts.push(said.into());
    }

    /// What Codex is doing, for the list of jobs.
    pub(super) fn codex_job(&self) -> Option<canopy_ui::Job> {
        let running = self.codex.running.as_ref()?;
        let step = running.watch.step();
        let detail = if running.watch.stopped() { "Stopping".into() } else { step.text };
        Some(canopy_ui::Job { detail, progress: step.progress, ..canopy_ui::Job::new("codex", format!("{} {}", running.doing, running.name), running.started) })
    }

    pub(super) fn codex_stop(&mut self) {
        if let Some(running) = &self.codex.running {
            running.watch.stop();
        }
    }

    /// The timeline's words, worked out again after an edit.
    fn codex_words(&mut self) -> &[Spoken] {
        let key = (self.project.id.clone(), self.edited_at);
        if self.codex.words_for.as_ref() != Some(&key) {
            self.codex.words = speech::timeline_words(&self.place.data_dir, &self.project, &self.codex_assets());
            self.codex.words_for = Some(key);
        }
        &self.codex.words
    }

    /// The panel, in the column it's given (at the right of the preview, while it's open).
    pub(super) fn codex_panel(&mut self, ui: &mut Ui) {
        self.codex_load();
        // Alt+B closes it even while typing in it (when StreamCuts' own shortcuts wait).
        if ui.input_mut(|i| i.consume_key(Modifiers::ALT, Key::B)) {
            self.codex.open = false;
            return;
        }
        ui.set_clip_rect(ui.max_rect());
        self.codex_contents(ui);
    }

    fn codex_contents(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let busy = self.codex.running.is_some();
        // Header.
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Codex").font(font::display(20.0)).color(color::INK));
            ui.label(canopy_ui::muted("edits with you"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(ui, Icon::Close, "Close (Alt+B)", false).clicked() {
                    self.codex.open = false;
                }
                let label = if self.codex.show_settings { "Back to chat" } else { "Settings" };
                if quiet_button(ui, label, None).clicked() {
                    self.codex.show_settings = !self.codex.show_settings;
                }
            });
        });
        ui.add_space(4.0);
        // Settings take the panel's place while they're open.
        if self.codex.show_settings {
            egui::ScrollArea::vertical().id_salt("codex-settings-scroll").show(ui, |ui| self.codex_settings_ui(ui));
            return;
        }
        // The transcript Codex reads.
        let words = self.codex_words().len();
        let assets = self.codex_assets();
        let needed = speech::needed(&self.project, &assets);
        let to_do = speech::to_do(&self.place.data_dir, &needed, false);
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Transcript").color(color::INK_SOFT));
            let summary = if needed.is_empty() {
                "nothing with speech on the timeline".to_string()
            } else if to_do > 0.5 && words == 0 {
                "not made yet; it's made when you ask".to_string()
            } else if to_do > 0.5 {
                format!("{words} words, {} not heard yet", clock(to_do))
            } else {
                format!("{words} words")
            };
            ui.label(canopy_ui::muted(summary));
            if ui.add_enabled(!busy && !needed.is_empty(), egui::Button::new("Refresh transcript"))
                .on_hover_text("Work out what's said again, from the sound, and give Codex the new one")
                .clicked()
            {
                self.codex_start(Ask::Refresh, &ctx);
            }
            if words > 0 && ui.selectable_label(self.codex.show_transcript, "Show").clicked() {
                self.codex.show_transcript = !self.codex.show_transcript;
            }
        });
        if self.codex.show_transcript && words > 0 {
            let lines = speech::lines(&self.codex.words);
            let mut seek = None;
            egui::Frame::new().fill(color::VEIL).corner_radius(8).inner_margin(6).show(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("codex-transcript").max_height(150.0).show(ui, |ui| {
                    for (start, _, text) in lines {
                        let line = ui.add(
                            egui::Label::new(egui::RichText::new(format!("{}  {text}", timecode(start, self.project.fps))).size(12.0))
                                .wrap()
                                .sense(Sense::click()),
                        );
                        if line.on_hover_text("Go there").clicked() {
                            seek = Some(start);
                        }
                    }
                });
            });
            if let Some(t) = seek {
                self.seek(t);
            }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy, egui::Button::new("Edit my video")).on_hover_text(FULL_EDIT).clicked() {
                self.codex_start(Ask::Edit(FULL_EDIT.into()), &ctx);
            }
            if ui.add_enabled(!busy, egui::Button::new("Find shorts"))
                .on_hover_text("Look through the main video for moments that would make good 9:16 shorts")
                .clicked()
            {
                let media = self.shorts_media();
                match media {
                    Some(id) => self.codex_start(Ask::Shorts(id), &ctx),
                    None => self.toasts.push("Import a video to find shorts".into()),
                }
            }
            if !self.codex.saved.messages.is_empty()
                && ui.add_enabled(!busy, egui::Button::new("New chat"))
                    .on_hover_text("Start over: Codex forgets this conversation (your edits stay)")
                    .clicked()
            {
                self.codex.saved = Saved::default();
                self.codex_save();
            }
        });
        ui.separator();
        // The chat, then the box to type in.
        let chat_height = (ui.available_height() - 100.0).max(80.0);
        egui::ScrollArea::vertical()
            .id_salt("codex-chat")
            .max_height(chat_height)
            .min_scrolled_height(chat_height)
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.codex.saved.messages.is_empty() {
                    ui.label(canopy_ui::muted(
                        "Ask Codex to edit the video (\"Edit my video\" does the lot), or for any change: \"cut the part about the village\", \"put a vine boom on every death\", \"no more GIFs after 5:00\".",
                    ));
                }
                for message in &self.codex.saved.messages {
                    let (fill, align) = if message.mine {
                        (color::SELECT_FILL, egui::Align::Max)
                    } else {
                        (color::VEIL, egui::Align::Min)
                    };
                    ui.with_layout(egui::Layout::top_down(align), |ui| {
                        egui::Frame::new().fill(fill).corner_radius(10).inner_margin(8).show(ui, |ui| {
                            ui.set_max_width(ui.available_width() * 0.9);
                            if !message.text.is_empty() {
                                ui.add(egui::Label::new(egui::RichText::new(&message.text).color(color::INK)).wrap());
                            }
                            for note in &message.notes {
                                ui.add(egui::Label::new(egui::RichText::new(format!("• {note}")).size(12.5).color(color::INK_SOFT)).wrap());
                            }
                            for problem in &message.problems {
                                ui.add(egui::Label::new(egui::RichText::new(format!("• {problem}")).size(12.5).color(color::DANGER)).wrap());
                            }
                        });
                    });
                    ui.add_space(6.0);
                }
                if let (Some(running), Some(job)) = (&self.codex.running, self.codex_job()) {
                    let status = job.status(Instant::now());
                    let status = if running.project == self.project.id { status } else { format!("{}: {status}", job.title) };
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new());
                        ui.add(egui::Label::new(canopy_ui::muted(status)).wrap());
                    });
                    if let Some(progress) = job.progress {
                        ui.add(egui::ProgressBar::new(progress).desired_height(6.0).fill(color::LEAF).corner_radius(3));
                    }
                    ctx.request_repaint_after(Duration::from_millis(500));
                }
            });
        ui.add_space(6.0);
        let input_id = ui.scope_id().with("codex-input");
        let had_focus = ui.memory(|m| m.has_focus(input_id));
        let enter = had_focus && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        // Escape leaves the box, so StreamCuts' keys work again.
        if had_focus && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            ui.memory_mut(|m| m.surrender_focus(input_id));
        }
        let edit = ui.add_sized(
            [ui.available_width(), 52.0],
            egui::TextEdit::multiline(&mut self.codex.input)
                .id(input_id)
                .hint_text("Tell Codex what to change (Enter sends, Shift+Enter for a new line)")
                .desired_rows(2),
        );
        if self.codex.focus_input {
            edit.request_focus();
            self.codex.focus_input = false;
        }
        ui.horizontal(|ui| {
            if let Some(running) = &self.codex.running {
                let stopped = running.watch.stopped();
                let label = if stopped { "Stopping…" } else { "Stop" };
                if ui.add_enabled(!stopped, egui::Button::new(label)).on_hover_text("Nothing will be changed").clicked() {
                    running.watch.stop();
                }
            } else {
                let text = self.codex.input.trim().to_string();
                let send = ui.add_enabled(!text.is_empty(), egui::Button::new("Send")).clicked() || (enter && !text.is_empty());
                if send {
                    self.codex.input.clear();
                    self.codex_start(Ask::Edit(text), &ctx);
                    self.codex.focus_input = true;
                }
            }
            let settings = self.codex_settings();
            if !settings.keys.giphy.trim().is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new("Powered by GIPHY").size(11.0).color(color::INK_FAINT));
                });
            }
        });
    }

    fn codex_settings_ui(&mut self, ui: &mut Ui) {
        let mut settings = self.codex_settings();
        let before = settings.clone();
        egui::Grid::new("codex-settings").num_columns(2).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
            ui.label("Model");
            let models = codex::models();
            egui::ComboBox::from_id_salt("codex-model").selected_text(&settings.model).show_ui(ui, |ui| {
                for model in models {
                    ui.selectable_value(&mut settings.model, model.clone(), model);
                }
            });
            ui.end_row();
        });
        ui.add_space(6.0);
        if self.place.space.is_some() {
            // Inside Canopy they're set once for every space, in Canopy's Settings.
            ui.label(canopy_ui::muted(
                "GIPHY, Pixabay and Freesound keys and your sound, picture and video folders are in Canopy's Settings: the gear at the top right. Codex looks in your folders first, then uses the keys.",
            ));
        } else {
            let mut shared = canopy_ui::canopy_core::settings::Settings::load();
            if canopy_ui::shared_settings_ui(ui, &mut shared) {
                let _ = shared.save();
                self.codex.keys_read = None;
            }
        }
        if settings != before {
            self.codex.settings = Some(settings);
            self.save_codex_settings();
        }
    }

    /// The video to find shorts in: the selected clip's, else the one with the most time on the timeline.
    fn shorts_media(&self) -> Option<String> {
        let selected = self.timeline.selection.iter().find_map(|id| self.project.clip(id)).map(|c| c.media_id.clone());
        selected.filter(|id| self.project.media(id).is_some_and(|m| m.kind == MediaKind::Video)).or_else(|| {
            let mut time: HashMap<&str, f64> = HashMap::new();
            for clip in self.project.tracks.iter().flat_map(|t| t.clips.iter()) {
                if self.project.media(&clip.media_id).is_some_and(|m| m.kind == MediaKind::Video) {
                    *time.entry(clip.media_id.as_str()).or_default() += clip.duration;
                }
            }
            time.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)).map(|(id, _)| id.to_owned())
        })
    }
}

fn clock(seconds: f64) -> String {
    let s = seconds.round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// What the person's keys allow, told to Codex.
fn services(keys: &Keys) -> String {
    let mut out = Vec::new();
    let (pictures, videos, pixabay) = (keys.pictures.is_some(), keys.videos.is_some(), !keys.pixabay.trim().is_empty());
    out.push(match (pictures, !keys.giphy.trim().is_empty()) {
        (true, true) => "GIFs: a .gif from the person's pictures folder first (use its exact name), else GIPHY.",
        (true, false) => "GIFs: only .gif files from the person's pictures folder (use the exact name).",
        (false, true) => "GIFs and stickers: GIPHY.",
        (false, false) => "No GIFs: don't use gif.",
    });
    out.push(match (pictures, pixabay) {
        (true, true) => "Pictures: the person's pictures folder first (use a file's exact name), else Pixabay.",
        (true, false) => "Pictures: only the person's pictures folder (use a file's exact name).",
        (false, true) => "Pictures: Pixabay.",
        (false, false) => "No pictures: don't use picture.",
    });
    out.push(match (videos, pixabay) {
        (true, true) => "Video: the person's videos folder first (use a file's exact name), else Pixabay stock video.",
        (true, false) => "Video: only the person's videos folder (use a file's exact name).",
        (false, true) => "Video: Pixabay stock video.",
        (false, false) => "No stock video: don't use stock_video.",
    });
    out.push(match (keys.sounds.is_some(), !keys.freesound.trim().is_empty()) {
        (true, true) => "Sounds: the person's folder first (use a file's exact name), else Freesound.",
        (true, false) => "Sounds: only the person's folder (use a file's exact name).",
        (false, true) => "Sounds: Freesound.",
        (false, false) => "No sounds: don't use sound.",
    });
    out.join(" ")
}

/// Does what was asked, off the UI thread.
#[allow(clippy::too_many_arguments)]
fn work(
    ask: Ask,
    project: &Project,
    data_dir: &std::path::Path,
    assets: &std::path::Path,
    dir: &std::path::Path,
    settings: &Settings,
    thread: Option<String>,
    watch: &Watch,
) -> Result<Made, String> {
    let transcribe = |needed: &[(PathBuf, Vec<(f64, f64)>)], refresh| {
        speech::transcribe(data_dir, needed, refresh, watch).map_err(|e| format!("Couldn't transcribe: {e}"))
    };
    match ask {
        Ask::Refresh => {
            transcribe(&speech::needed(project, assets), true)?;
            Ok(Made::Transcript(speech::timeline_words(data_dir, project, assets).len()))
        }
        Ask::Edit(text) => {
            let needed = speech::needed(project, assets);
            if speech::to_do(data_dir, &needed, false) > 0.5 {
                transcribe(&needed, false)?;
            }
            let words = speech::timeline_words(data_dir, project, assets);
            let sounds: Vec<String> = settings
                .keys
                .sounds
                .as_deref()
                .map(|folder| {
                    stock::sound_files(folder)
                        .iter()
                        .take(400)
                        .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            // The person's own pictures and videos, by name, so Codex can pick them before searching the services.
            let names = |folder: &Option<PathBuf>, extensions: &[&str]| -> Vec<String> {
                folder
                    .as_deref()
                    .map(|folder| {
                        stock::files_with(folder, extensions)
                            .iter()
                            .take(300)
                            .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let pictures = names(&settings.keys.pictures, &stock::PICTURES);
            let videos = names(&settings.keys.videos, &stock::VIDEOS);
            let noises = speech::timeline_noises(data_dir, project, assets);
            let state = codex::describe(project, &words, &noises, &codex::Folders { sounds: &sounds, pictures: &pictures, videos: &videos });
            let prompt = if thread.is_none() {
                format!("{}\n\n{state}\n# The person says\n{text}", codex::instructions(&services(&settings.keys)))
            } else {
                format!(
                    "(Here's the project as it is now; it may have changed since your last answer. Keys: {})\n\n{state}\n# The person says\n{text}",
                    services(&settings.keys)
                )
            };
            watch.say("Asking Codex");
            let (thread, answer) = codex::ask(&prompt, thread.as_deref(), &settings.model, dir, &codex::schema(), watch)?;
            let plan: Plan = codex::parse(&answer)?;
            let wants = autoedit::wants(&plan);
            let mut fetched = HashMap::new();
            for (n, (index, want, query)) in wants.iter().enumerate() {
                watch.check()?;
                watch.say(format!("Getting {} {}/{}: {query}", match want {
                    stock::Want::Gif { .. } => "a GIF",
                    stock::Want::Picture => "a picture",
                    stock::Want::StockVideo => "a stock video",
                    stock::Want::Sound { .. } => "a sound",
                }, n + 1, wants.len()));
                let result = stock::find(*want, query, &settings.keys, assets, watch)
                    .and_then(|found| crate::ffmpeg::probe(&found.path).map(|media| (media, found.credit)));
                fetched.insert(*index, result);
            }
            // Stopped, it changes nothing, however far it had got.
            watch.check()?;
            Ok(Made::Edit(Edit { thread, plan, fetched, words }))
        }
        Ask::Shorts(media_id) => {
            let media = project.media(&media_id).ok_or("That video isn't in the project any more.")?;
            let needed = vec![(media.path.clone(), vec![(0.0, media.duration)])];
            if speech::to_do(data_dir, &needed, false) > 0.5 {
                transcribe(&needed, false)?;
            }
            // Its words in source seconds: a clip of all of it, on its own.
            let mut whole = Project::new("shorts");
            whole.media.push(media.clone());
            if let Some(id) = whole.place(&media.id, None, 0.0) {
                if let Some(c) = whole.clip_mut(&id) {
                    c.duration = media.duration;
                }
            }
            let words = speech::timeline_words(data_dir, &whole, assets);
            let lines: Vec<String> = speech::lines(&words).into_iter().map(|(s, e, t)| format!("[{s:.1}-{e:.1}] {t}")).collect();
            let prompt = format!(
                "Find strong, self-contained moments in this video that would work as 9:16 shorts: up to three for each ten minutes of it, each 15-90 seconds, starting and ending on whole sentences, with a punchy 3-5 word title and a one-sentence description. Times are seconds in the video. Answer in the given JSON shape.\n\nThe video \"{}\" ({:.0} s). What's said:\n{}",
                media.name,
                media.duration,
                lines.join("\n")
            );
            watch.say("Asking Codex for shorts");
            #[derive(Deserialize)]
            struct Shorts {
                shorts: Vec<Suggestion>,
            }
            let (_, text) = codex::ask(&prompt, None, &settings.model, &dir.join("shorts"), &codex::shorts_schema(), watch)?;
            let suggestions = codex::parse::<Shorts>(&text)?
                .shorts
                .into_iter()
                .filter_map(|mut s| {
                    s.start_seconds = s.start_seconds.max(0.0);
                    s.end_seconds = s.end_seconds.min(media.duration);
                    let length = s.end_seconds - s.start_seconds;
                    ((4.0..=92.0).contains(&length) && !s.title.trim().is_empty()).then_some(s)
                })
                .collect();
            Ok(Made::Shorts { media: media_id, suggestions })
        }
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// The whole thing for real on a video named by STREAMCUTS_CODEX_CHECK_VIDEO: transcribe it, ask Codex for a full
    /// edit (sounds from the folder in STREAMCUTS_CODEX_CHECK_SOUNDS), carry it out, and save the project to
    /// STREAMCUTS_CODEX_CHECK_OUT. Run with --ignored --nocapture.
    #[test]
    #[ignore]
    fn codex_edits_a_real_video() {
        let video = PathBuf::from(std::env::var("STREAMCUTS_CODEX_CHECK_VIDEO").expect("STREAMCUTS_CODEX_CHECK_VIDEO"));
        let out = PathBuf::from(std::env::var("STREAMCUTS_CODEX_CHECK_OUT").expect("STREAMCUTS_CODEX_CHECK_OUT"));
        let data = out.join("data");
        let mut project = Project::new("Codex check");
        let media = project.add_media(crate::ffmpeg::probe(&video).unwrap());
        project.place(&media, Some(0), 0.0).unwrap();
        let settings = Settings {
            keys: Keys { sounds: std::env::var_os("STREAMCUTS_CODEX_CHECK_SOUNDS").map(PathBuf::from), ..Keys::default() },
            model: codex::DEFAULT_MODEL.into(),
        };
        let made = work(Ask::Edit(FULL_EDIT.into()), &project, &data, &out.join("assets"), &out.join("codex"), &settings, None, &Watch::default()).unwrap();
        let Made::Edit(Edit { plan, fetched, words, thread }) = made else { panic!("not an edit") };
        println!("thread {thread:?}, {} words\nreply: {}\n{} operations", words.len(), plan.reply, plan.operations.len());
        for op in &plan.operations {
            println!("  {:?} start {:?} end {:?} {:?} {:?} {:?}", op.kind, op.start, op.end, op.query, op.text, op.style);
        }
        let before = project.duration();
        let report = autoedit::apply(&mut project, &plan, &fetched, &words);
        println!("{report:#?}\n{before:.1} s -> {:.1} s", project.duration());
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("edited.streamcuts.json"), serde_json::to_vec_pretty(&project).unwrap()).unwrap();
        assert!(words.len() > 100);
        assert!(!plan.operations.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::{Kind, Op};
    use crate::project::Attributes;

    /// Keeps what it's told.
    #[derive(Default)]
    struct TestHost {
        toasts: Vec<String>,
        done: Vec<String>,
        errors: Vec<String>,
    }
    impl Host for TestHost {
        fn toast(&mut self, text: String) {
            self.toasts.push(text);
        }
        fn exported(&mut self, _: PathBuf) {}
        fn done(&mut self, text: String, _: Instant) {
            self.done.push(text);
        }
        fn error(&mut self, text: String) {
            self.errors.push(text);
        }
    }

    fn frame(app: &mut StreamCuts, ctx: &egui::Context, events: Vec<egui::Event>) -> Vec<egui::epaint::ClippedShape> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1400.0, 900.0))),
            events,
            ..Default::default()
        };
        let mut host = TestHost::default();
        app.tick(ctx, &mut host);
        let mut output = ctx.run_ui(input, |ui| app.ui(ui, &mut host));
        output.textures_delta.clear();
        output.shapes
    }

    fn title(text: &str) -> Op {
        Op { kind: Kind::Title, clip: None, start: Some(1.0), end: Some(3.0), query: None, text: Some(text.into()), style: None, x: None, y: None, size: None, value: None, sticker: None }
    }

    /// An edit that adds a title (or with none, just an answer).
    fn edit(reply: &str, title_text: Option<&str>) -> Made {
        let plan = Plan { reply: reply.into(), operations: title_text.map(title).into_iter().collect(), transition_for_bare_cuts: None };
        Made::Edit(Edit { thread: Some("thread-1".into()), plan, fetched: HashMap::new(), words: Vec::new() })
    }

    /// Codex at work on the open project, and how it sends what it makes.
    fn busy(app: &mut StreamCuts) -> (Watch, std::sync::mpsc::Sender<Result<Made, String>>) {
        let (send, done) = channel();
        let watch = Watch::default();
        watch.say("Asking Codex");
        let (project, name) = (app.project.id.clone(), app.project.name.clone());
        app.codex.running = Some(Running { project, name, doing: "Codex is working on", started: Instant::now(), watch: watch.clone(), done });
        (watch, send)
    }

    /// StreamCuts with two saved projects, the first open.
    fn two_projects(name: &str) -> (PathBuf, StreamCuts, egui::Context, [Project; 2]) {
        let dir = std::env::temp_dir().join(format!("streamcuts-codex-{name}-{}", crate::project::new_id()));
        let place = Place { space: None, projects_dir: dir.join("projects"), data_dir: dir.join("data"), exports_dir: dir.join("exports") };
        let ctx = egui::Context::default();
        let mut app = StreamCuts::new(place, &ctx);
        let projects = ["First", "Second"].map(|name| {
            let mut project = Project::new(name);
            project.add_media(Media {
                id: "m".into(),
                path: dir.join("missing.mp4"),
                name: "m".into(),
                kind: MediaKind::Video,
                duration: 8.0,
                width: 1920,
                height: 1080,
                has_audio: true,
                frame_rate: 30.0,
                attributes: Attributes::default(),
            });
            storage::save(&app.place.projects_dir, &mut project).unwrap();
            project
        });
        app.open(projects[0].clone());
        (dir, app, ctx, projects)
    }

    #[test]
    fn an_edit_waits_for_its_project_to_be_opened_again() {
        let (dir, mut app, ctx, [first, second]) = two_projects("held");
        let mut host = TestHost::default();
        let (_, send) = busy(&mut app);
        app.codex_toggle();
        app.open(second.clone());
        let job = app.jobs().remove(0);
        assert_eq!((job.title.as_str(), job.detail.as_str(), job.stops), ("Codex is working on First", "Asking Codex", true));
        let shown = texts(&frame(&mut app, &ctx, Vec::new()));
        assert!(shown.contains("Codex is working on First: Asking Codex"), "{shown}");
        send.send(Ok(edit("Added a title.", Some("Day one")))).unwrap();
        app.tick(&ctx, &mut host);
        assert!(app.jobs().is_empty() && app.project.titles.is_empty() && app.codex.saved.messages.is_empty(), "the one that's open is left alone");
        assert_eq!(host.done, ["Codex is done with First. Open it and what Codex made goes in."]);

        // Even in a StreamCuts that's started later. It goes in once, as one step.
        drop(app);
        let place = Place { space: None, projects_dir: dir.join("projects"), data_dir: dir.join("data"), exports_dir: dir.join("exports") };
        let mut app = StreamCuts::new(place, &ctx);
        let id = first.id.clone();
        if app.project.id != id {
            app.open(first.clone());
        }
        let mut host = TestHost::default();
        app.tick(&ctx, &mut host);
        assert_eq!(app.project.titles.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["Day one"]);
        assert_eq!(host.toasts, ["Codex has edited your video. Ctrl+Z takes it back."]);
        assert_eq!(app.codex.saved.messages.last().unwrap().text, "Added a title.");
        assert_eq!(app.codex.saved.thread.as_deref(), Some("thread-1"));
        assert!(app.history.undo(&mut app.project) && app.project.titles.is_empty());
        app.save().unwrap();
        app.open(second);
        app.open(storage::load(&storage::find(&app.place.projects_dir, &id).unwrap()).unwrap());
        assert!(app.project.titles.is_empty(), "only once");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_answer_goes_into_the_chat_it_was_asked_in() {
        let (dir, mut app, ctx, [first, second]) = two_projects("answer");
        app.codex_toggle();
        app.codex.saved.messages.push(Message { mine: true, ..Message::from_codex("How long is it?") });
        app.codex_save();
        let (_, send) = busy(&mut app);
        // Nobody looks at the second one's chat, so the first one's is still the one that was read.
        app.codex_toggle();
        app.open(second);
        send.send(Ok(edit("Eight seconds.", None))).unwrap();
        let mut host = TestHost::default();
        app.tick(&ctx, &mut host);
        assert_eq!(host.done, ["Codex has answered (First)"]);
        app.open(first);
        app.codex_toggle();
        let said: Vec<&str> = app.codex.saved.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(said, ["How long is it?", "Eight seconds."]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stopping_codex_changes_nothing_and_failures_stay_up() {
        let (dir, mut app, ctx, _) = two_projects("stopped");
        let mut host = TestHost::default();
        let (watch, send) = busy(&mut app);
        app.stop_job("codex");
        assert!(watch.stopped());
        assert_eq!(app.jobs()[0].detail, "Stopping");
        send.send(Err("Couldn't transcribe: Stopped.".into())).unwrap();
        app.tick(&ctx, &mut host);
        assert_eq!((host.toasts.as_slice(), host.errors.len()), (["Codex has stopped".to_owned()].as_slice(), 0));
        assert_eq!(app.codex.saved.messages.last().unwrap().text, "Stopped. Nothing was changed.");

        let (_, send) = busy(&mut app);
        send.send(Err("Codex failed: no more credits".into())).unwrap();
        app.tick(&ctx, &mut host);
        let (_, send) = busy(&mut app);
        // Its thread went without a word.
        drop(send);
        app.tick(&ctx, &mut host);
        assert_eq!(host.errors, ["Codex: Codex failed: no more credits", "Codex: It stopped unexpectedly."]);
        assert!(app.jobs().is_empty() && app.codex.saved.messages.iter().all(|m| !m.mine));

        // Stopped before it has even begun, it doesn't listen, ask or edit.
        let stopped = Watch::default();
        stopped.stop();
        let settings = Settings::default();
        for ask in [Ask::Edit("Cut the silence".into()), Ask::Refresh, Ask::Shorts("m".into())] {
            let mut project = app.project.clone();
            project.place("m", Some(0), 0.0).unwrap();
            let made = work(ask, &project, &dir.join("data"), &dir.join("assets"), &dir.join("codex"), &settings, None, &stopped);
            assert!(made.err().unwrap().contains(crate::watch::STOPPED));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn texts(shapes: &[egui::epaint::ClippedShape]) -> String {
        let mut out = String::new();
        for shape in shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                out.push_str(text.galley.text());
                out.push('\n');
            }
        }
        out
    }

    #[test]
    fn the_panel_opens_and_carries_out_what_codex_sends() {
        let dir = std::env::temp_dir().join(format!("streamcuts-codex-panel-{}", crate::project::new_id()));
        let place = Place { space: None, projects_dir: dir.join("projects"), data_dir: dir.join("data"), exports_dir: dir.join("exports") };
        let ctx = egui::Context::default();
        let mut app = StreamCuts::new(place, &ctx);
        let mut project = Project::new("Panel");
        let media = project.add_media(Media {
            id: "m".into(),
            path: dir.join("missing.mp4"),
            name: "m".into(),
            kind: MediaKind::Video,
            duration: 8.0,
            width: 1920,
            height: 1080,
            has_audio: true,
            frame_rate: 30.0,
            attributes: Attributes::default(),
        });
        project.place(&media, Some(0), 0.0).unwrap();
        app.open(project);
        frame(&mut app, &ctx, Vec::new());
        // Alt+B opens it, with its buttons.
        let alt = egui::Modifiers { alt: true, ..Default::default() };
        frame(&mut app, &ctx, vec![egui::Event::Key { key: Key::B, physical_key: None, pressed: true, repeat: false, modifiers: alt }]);
        assert!(app.codex.open);
        let shown = texts(&frame(&mut app, &ctx, Vec::new()));
        for label in ["Codex", "Edit my video", "Find shorts", "Refresh transcript", "Settings"] {
            assert!(shown.contains(label), "{label} in:\n{shown}");
        }
        // Settings opens on a click, in place of the chat, and goes back.
        let settings_at = |shapes: &[egui::epaint::ClippedShape], label: &str| {
            shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos + text.galley.rect.center().to_vec2()),
                _ => None,
            })
        };
        let shapes = frame(&mut app, &ctx, Vec::new());
        let at = settings_at(&shapes, "Settings").expect("a Settings button");
        let click = |at: Pos2| {
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() },
            ]
        };
        frame(&mut app, &ctx, click(at));
        let shown = texts(&frame(&mut app, &ctx, Vec::new()));
        assert!(app.codex.show_settings && shown.contains("GIPHY key") && shown.contains("Back to chat"), "{shown}");
        let back = settings_at(&frame(&mut app, &ctx, Vec::new()), "Back to chat").unwrap();
        frame(&mut app, &ctx, click(back));
        assert!(!app.codex.show_settings);
        // What Codex sends back is carried out, said in the chat, and undone in one go.
        let (_, send) = busy(&mut app);
        let shown = texts(&frame(&mut app, &ctx, Vec::new()));
        assert!(shown.contains("Asking Codex"), "the status shows:\n{shown}");
        send.send(Ok(edit("Added a title.", Some("Day one")))).unwrap();
        let shown = texts(&frame(&mut app, &ctx, Vec::new()));
        assert!(app.codex.running.is_none());
        assert_eq!(app.project.titles.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["Day one"]);
        assert!(shown.contains("Added a title.") && shown.contains("Added 1 title."), "{shown}");
        assert_eq!(app.codex.saved.thread.as_deref(), Some("thread-1"));
        // The chat is kept with the project.
        assert!(app.codex_dir().join("chat.json").is_file());
        assert!(app.history.undo(&mut app.project));
        assert!(app.project.titles.is_empty());
        // Alt+B again closes it.
        frame(&mut app, &ctx, vec![egui::Event::Key { key: Key::B, physical_key: None, pressed: true, repeat: false, modifiers: alt }]);
        assert!(!app.codex.open);
        let _ = std::fs::remove_dir_all(dir);
    }
}
