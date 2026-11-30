//! The Export window (Ctrl+E): pick what to make (the project as it is, TikTok, Reels, Shorts and so on, and your own
//! presets), and see how the exports are going. It closes once they've been asked for: they render one after another
//! while you keep editing.

use super::*;

/// What's picked in the Export window, and stays picked for the next time.
pub(super) struct ExportWindow {
    pub(super) open: bool,
    /// The project as it is.
    as_is: bool,
    /// Presets, by name, and whether they're your own.
    presets: Vec<(String, bool)>,
    /// The name typed for a new preset.
    name: String,
}

impl Default for ExportWindow {
    fn default() -> Self {
        Self { open: false, as_is: true, presets: Vec::new(), name: String::new() }
    }
}

/// A frame's shape, as people say it: "16:9".
fn shape(width: u32, height: u32) -> String {
    let (mut a, mut b) = (width.max(1), height.max(1));
    while b > 0 {
        (a, b) = (b, a % b);
    }
    format!("{}:{}", width / a, height / a)
}

/// Says which of what's picked has another shape than the project ("TikTok and Reels are 9:16"), if any has.
fn other_shapes(picked: &[(String, String)], project: &str) -> Option<String> {
    let mut shapes: Vec<(&str, Vec<&str>)> = Vec::new();
    for (name, shape) in picked.iter().filter(|(_, shape)| shape != project) {
        match shapes.iter_mut().find(|(other, _)| other == shape) {
            Some((_, names)) => names.push(name),
            None => shapes.push((shape, vec![name])),
        }
    }
    let said: Vec<String> = shapes
        .iter()
        .map(|(shape, names)| match names.as_slice() {
            [one] => format!("{one} is {shape}"),
            [most @ .., last] => format!("{} and {last} are {shape}", most.join(", ")),
            [] => String::new(),
        })
        .collect();
    (!said.is_empty()).then(|| format!("{}, but your project is {project}. Whatever your clips don't fill will be black.", said.join(", ")))
}

/// Something that can be picked, with what it makes at the right.
fn choice(ui: &mut Ui, on: &mut bool, name: &str, makes: &str, hint: &str, more: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.checkbox(on, name).on_hover_text(hint);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            more(ui);
            ui.add(egui::Label::new(canopy_ui::muted(makes).font(font::ui(12.0))).truncate());
        });
    });
}

impl StreamCuts {
    /// What the Export window would make now.
    fn picked_exports(&self) -> Vec<Queued> {
        let window = &self.export_window;
        let built_in = Preset::built_in();
        let presets = built_in.iter().map(|preset| (preset, false)).chain(self.presets.iter().map(|preset| (preset, true)));
        let picked = presets.filter(|(preset, mine)| window.presets.iter().any(|(name, own)| name == &preset.name && own == mine));
        window
            .as_is
            .then(|| Queued::as_is(self.project.clone(), self.project.name.clone()))
            .into_iter()
            .chain(picked.map(|(preset, _)| Queued::new(&self.project, preset)))
            .collect()
    }

    pub(super) fn export_window(&mut self, ui: &mut Ui) {
        if !self.export_window.open {
            return;
        }
        let ctx = ui.ctx().clone();
        let pane = if self.pane.is_positive() { self.pane } else { ctx.content_rect() };
        // While a menu's open or something's being typed, the keys (and a click beside the window) are for that.
        let (menu, typing) = (egui::Popup::is_any_open(&ctx), ctx.memory(|m| m.focused().is_some()));
        let backdrop = dim_pane(&ctx, pane, ui.scope_id().with("export-backdrop"));
        let (enter, escape) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        let mut go = enter && !typing && !menu;
        let mut close = !menu && (backdrop.clicked() || (escape && !typing));
        let (mut save, mut forget, mut remove, mut stop) = (false, None, None, None);

        let blocked = if self.project.duration() <= 0.0 {
            Some("There's nothing on the timeline to export yet.".to_owned())
        } else {
            self.project.missing_media().first().map(|media| format!("{} is missing. Click it in Media to find it.", media.name))
        };
        let count = self.export_window.as_is as usize + self.export_window.presets.len();
        let jobs = self.all_work();
        let folder = if self.place.space.is_some() { "this space's Files".to_owned() } else { self.place.exports_dir.display().to_string() };
        // The list gets whatever height the rest of the window leaves, as that was last time.
        let rest_id = ui.scope_id().with("export-rest");
        let rest = ctx.data(|d| d.get_temp(rest_id)).unwrap_or(200.0);
        let mut list_height = 0.0;
        let window = egui::Area::new(ui.scope_id().with("export"))
            .order(egui::Order::Foreground)
            .pivot(Align2::CENTER_CENTER)
            .fixed_pos(pane.center())
            .constrain_to(pane.shrink(8.0))
            .show(&ctx, |ui| {
                egui::Frame::popup(ui.style()).fill(Mood::Ember.pane_solid().to_opaque()).inner_margin(14).show(ui, |ui| {
                    ui.set_width((pane.width() - 56.0).clamp(260.0, 440.0));
                    ui.label(egui::RichText::new("Export").font(font::display(20.0)));
                    ui.add(egui::Label::new(canopy_ui::muted(format!("Into {folder}, one after another. You can keep working meanwhile."))).wrap());
                    ui.add_space(8.0);
                    let room = (pane.height() - 16.0 - rest).max(100.0);
                    let list = egui::ScrollArea::vertical().min_scrolled_height(room).max_height(room).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        self.export_choices(ui, &mut save, &mut forget);
                        if !self.queue.is_empty() {
                            ui.add_space(6.0);
                            ui.separator();
                            canopy_ui::section_label(ui, "Exports");
                            for export in self.queue.iter().rev() {
                                let job = jobs.iter().find(|job| job.id.strip_prefix("export:") == Some(export.id.as_str()));
                                export_row(ui, export, job, &mut stop, &mut remove);
                            }
                        }
                    });
                    // What it takes up: `inner_rect` is never under the least height, even when there's less in it.
                    list_height = list.content_size.y.min(list.inner_rect.height());
                    ui.add_space(8.0);
                    if let Some(why) = &blocked {
                        ui.add(egui::Label::new(egui::RichText::new(why).color(color::SUN)).wrap());
                    }
                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(blocked.is_none() && count > 0, |ui| {
                            let label = if count > 1 { format!("Export {count} videos") } else { "Export".into() };
                            let button = primary_button(ui, &label, Mood::Ember).on_hover_text("Enter");
                            go |= button.on_disabled_hover_text("Pick something to export first").clicked();
                        });
                        close |= quiet_button(ui, "Cancel", None).on_hover_text("Esc").clicked();
                    });
                });
            });
        ctx.data_mut(|d| d.insert_temp(rest_id, window.response.rect.height() - list_height));

        if save {
            let preset = Preset::of(&self.project, &self.export_window.name);
            self.presets.retain(|p| p.name != preset.name);
            self.presets.push(preset);
            self.export_window.name.clear();
            self.save_presets();
        }
        if let Some(name) = forget {
            self.presets.retain(|preset| preset.name != name);
            self.export_window.presets.retain(|picked| picked != &(name.clone(), true));
            self.save_presets();
        }
        if let Some(id) = stop {
            self.stop_export(&id);
        }
        if let Some(id) = remove {
            self.queue.retain(|export| export.id != id);
        }
        if go && blocked.is_none() && count > 0 {
            let exports = self.picked_exports();
            self.toasts.push(match exports.as_slice() {
                [one] => format!("Exporting {}. You can keep working.", one.name),
                more => format!("Exporting {} videos, one after another. You can keep working.", more.len()),
            });
            self.export(exports);
            close = true;
        }
        if close {
            self.export_window.open = false;
        }
    }

    fn save_presets(&mut self) {
        if let Err(error) = Preset::save(&self.place.data_dir, &self.presets) {
            self.errors.push(error);
        }
    }

    /// What can be picked: the project as it is (with its format and loudness), the platforms, and your own presets.
    fn export_choices(&mut self, ui: &mut Ui, save: &mut bool, forget: &mut Option<String>) {
        let mine = Preset::of(&self.project, "");
        choice(ui, &mut self.export_window.as_is, "This project as it is", &mine.size(), &mine.describe(), |_| ());
        let (mut format, mut even) = (self.project.export_format, self.project.even_loudness);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(22.0);
            egui::ComboBox::from_id_salt("streamcuts-export-format")
                .selected_text(format.label())
                .width(140.0)
                .show_ui(ui, |ui| {
                    for choice in ExportFormat::ALL {
                        ui.selectable_value(&mut format, choice, choice.label());
                    }
                });
            ui.checkbox(&mut even, "Even loudness").on_hover_text("Even out the loudness, to the -14 LUFS social apps play at");
        });
        if (format, even) != (self.project.export_format, self.project.even_loudness) {
            self.history.record(&self.project);
            (self.project.export_format, self.project.even_loudness) = (format, even);
            self.edited();
        }
        ui.add_space(4.0);

        let project = shape(self.project.width, self.project.height);
        let mut shapes = Vec::new();
        let picked = &mut self.export_window.presets;
        let built_in = Preset::built_in();
        for (preset, own) in built_in.iter().map(|preset| (preset, false)).chain(self.presets.iter().map(|preset| (preset, true))) {
            let key = (preset.name.clone(), own);
            let was = picked.contains(&key);
            let mut on = was;
            choice(ui, &mut on, &preset.name, &preset.size(), &preset.describe(), |ui| {
                if own && icon_button(ui, Icon::Close, "Delete this preset", false).clicked() {
                    *forget = Some(preset.name.clone());
                }
            });
            if on && !was {
                picked.push(key);
            } else if was && !on {
                picked.retain(|p| p != &key);
            }
            if on && preset.format != ExportFormat::Audio {
                shapes.push((preset.name.clone(), shape(preset.width, preset.height)));
            }
        }
        ui.add_space(4.0);
        if let Some(text) = other_shapes(&shapes, &project) {
            ui.add(egui::Label::new(egui::RichText::new(text).font(font::ui(12.0)).color(color::SUN)).wrap());
            ui.add_space(6.0);
        }
        ui.horizontal(|ui| {
            let field = egui::TextEdit::singleline(&mut self.export_window.name).hint_text("Name this project's settings");
            let field = ui.add(field.desired_width((ui.available_width() - 130.0).max(100.0)));
            let named = !self.export_window.name.trim().is_empty();
            let button = ui.add_enabled(named, egui::Button::new("Save as preset")).on_hover_text(mine.describe());
            *save = named && (button.clicked() || (field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))));
        });
    }
}

/// One of the exports: how it's going, and what can be done about it.
fn export_row(ui: &mut Ui, export: &Queued, job: Option<&canopy_ui::Job>, stop: &mut Option<String>, remove: &mut Option<String>) {
    let mut note = None;
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            match &export.status {
                Status::Waiting | Status::Rendering => {
                    if quiet_button(ui, "Stop", None).clicked() {
                        *stop = Some(export.id.clone());
                    }
                }
                over => {
                    if icon_button(ui, Icon::Close, "Take it off this list", false).clicked() {
                        *remove = Some(export.id.clone());
                    }
                    match over {
                        Status::Done(path) => {
                            if quiet_button(ui, "Show in folder", None).clicked() {
                                canopy_ui::reveal::select(path);
                            }
                        }
                        Status::Failed(error) => note = Some(egui::RichText::new(error).color(color::DANGER)),
                        _ => {
                            ui.label(canopy_ui::muted("Stopped"));
                        }
                    }
                }
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(&export.name).truncate()).on_hover_text(&export.name);
            });
        });
    });
    if let Some(job) = job {
        if let Some(progress) = job.progress {
            ui.add(egui::ProgressBar::new(progress).desired_height(6.0).fill(color::LEAF).corner_radius(3));
        }
        note = Some(canopy_ui::muted(job.status(Instant::now())));
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }
    if let Some(note) = note {
        ui.add(egui::Label::new(note.font(font::ui(12.0))).wrap());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Quiet;
    impl Host for Quiet {
        fn toast(&mut self, _: String) {}
        fn exported(&mut self, _: PathBuf) {}
    }

    fn frame(app: &mut StreamCuts, ctx: &egui::Context, size: egui::Vec2, events: Vec<egui::Event>) -> Vec<egui::epaint::ClippedShape> {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), events, ..Default::default() };
        app.tick(ctx, &mut Quiet);
        let mut output = ctx.run_ui(input, |ui| app.ui(ui, &mut Quiet));
        output.textures_delta.clear();
        output.shapes
    }

    fn key(key: Key, modifiers: Modifiers) -> Vec<egui::Event> {
        vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]
    }

    /// Where a text is drawn, if it can be seen.
    fn find(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<Rect> {
        shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(drawn) if drawn.galley.text() == text => {
                let rect = drawn.visual_bounding_rect();
                shape.clip_rect.contains_rect(rect.shrink(1.0)).then_some(rect)
            }
            _ => None,
        })
    }

    fn click(at: Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        vec![egui::Event::PointerMoved(at), button(true), button(false)]
    }

    #[test]
    fn shapes_are_said_as_people_do() {
        assert_eq!([shape(1920, 1080), shape(1080, 1920), shape(1080, 1350), shape(3840, 2160), shape(1080, 1080)], ["16:9", "9:16", "4:5", "16:9", "1:1"]);
        assert_eq!(shape(0, 0), "0:0", "never a crash");
        let picked = [("TikTok", "9:16"), ("Reels", "9:16"), ("Square", "1:1"), ("YouTube", "16:9")].map(|(name, shape)| (name.to_owned(), shape.to_owned()));
        assert_eq!(
            other_shapes(&picked, "16:9").as_deref(),
            Some("TikTok and Reels are 9:16, Square is 1:1, but your project is 16:9. Whatever your clips don't fill will be black.")
        );
        assert_eq!(other_shapes(&picked[3..], "16:9"), None);
    }

    #[test]
    fn exporting_closes_the_window_and_gets_going() {
        let dir = std::env::temp_dir().join(format!("streamcuts-window-{}", crate::project::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let place = Place { space: None, projects_dir: dir.join("projects"), data_dir: dir.join("data"), exports_dir: dir.join("exports") };
        let ctx = egui::Context::default();
        canopy_ui::install(&ctx);
        let mut app = StreamCuts::new(place, &ctx);
        let still = dir.join("red.png");
        image::RgbaImage::from_pixel(64, 36, image::Rgba([200, 40, 40, 255])).save(&still).unwrap();
        let mut project = Project::new("Trip");
        let size = vec2(1400.0, 900.0);

        // With nothing on the timeline there's nothing to export, whatever is pressed.
        let open = || key(Key::E, Modifiers::COMMAND);
        frame(&mut app, &ctx, size, open());
        let shapes = frame(&mut app, &ctx, size, Vec::new());
        assert!(app.export_window.open && find(&shapes, "There's nothing on the timeline to export yet.").is_some());
        frame(&mut app, &ctx, size, key(Key::Enter, Modifiers::NONE));
        assert!(app.export_window.open && app.queue.is_empty());
        frame(&mut app, &ctx, size, key(Key::Escape, Modifiers::NONE));
        assert!(!app.export_window.open);

        let media = project.add_media(crate::ffmpeg::probe(&still).unwrap());
        let clip = project.place(&media, None, 0.0).unwrap();
        project.clip_mut(&clip).unwrap().duration = 0.2;
        app.open(project);
        app.timeline.selection = vec![clip.clone()];
        frame(&mut app, &ctx, size, open());
        frame(&mut app, &ctx, size, Vec::new());
        // It has the keyboard: Delete doesn't take the clip away behind it.
        frame(&mut app, &ctx, size, key(Key::Delete, Modifiers::NONE));
        assert!(app.project.clip(&clip).is_some());
        // TikTok as well as the project as it is: the shape it doesn't share is pointed out.
        let shapes = frame(&mut app, &ctx, size, Vec::new());
        assert!(find(&shapes, "Export").is_some());
        let tiktok = find(&shapes, "TikTok").expect("TikTok can be picked").center();
        frame(&mut app, &ctx, size, click(tiktok));
        let shapes = frame(&mut app, &ctx, size, Vec::new());
        assert!(find(&shapes, "Export 2 videos").is_some());
        assert!(find(&shapes, "TikTok is 9:16, but your project is 16:9. Whatever your clips don't fill will be black.").is_some());
        frame(&mut app, &ctx, size, key(Key::Enter, Modifiers::NONE));
        assert!(!app.export_window.open, "it's out of the way");
        assert_eq!(app.queue.iter().map(|export| export.name.as_str()).collect::<Vec<_>>(), ["Trip", "Trip - TikTok"]);
        assert_eq!((app.queue[1].project.width, app.queue[1].project.height), (1080, 1920));
        // The editor works while they render, and the window shows how they're going. What was picked still is.
        frame(&mut app, &ctx, size, key(Key::Delete, Modifiers::NONE));
        assert!(app.project.clip(&clip).is_none());
        assert_eq!(app.queue[1].project.tracks.iter().map(|t| t.clips.len()).sum::<usize>(), 1, "exported as it was");
        frame(&mut app, &ctx, size, open());
        let shapes = frame(&mut app, &ctx, size, Vec::new());
        assert!(find(&shapes, "Trip - TikTok").is_some() && find(&shapes, "Stop").is_some());
        assert_eq!(app.export_window.presets, [("TikTok".to_owned(), false)]);
        let until = Instant::now() + Duration::from_secs(60);
        while !app.jobs().is_empty() && Instant::now() < until {
            frame(&mut app, &ctx, size, Vec::new());
            std::thread::sleep(Duration::from_millis(20));
        }
        let shapes = frame(&mut app, &ctx, size, Vec::new());
        assert!(app.queue.iter().all(|export| matches!(export.status, Status::Done(_))) && find(&shapes, "Show in folder").is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn its_buttons_can_be_reached_in_a_small_pane() {
        let dir = std::env::temp_dir().join(format!("streamcuts-small-window-{}", crate::project::new_id()));
        let place = Place { space: None, projects_dir: dir.join("projects"), data_dir: dir.join("data"), exports_dir: dir.join("exports") };
        let ctx = egui::Context::default();
        canopy_ui::install(&ctx);
        let mut app = StreamCuts::new(place, &ctx);
        for n in 0..6 {
            app.queue.push(Queued { status: Status::Failed("There's no room left on the disk for all of this video.".into()), ..Queued::as_is(Project::new("x"), format!("Export {n}")) });
        }
        app.presets = (0..6).map(|n| Preset::of(&app.project, &format!("Mine {n}"))).collect();
        app.export_window.open = true;
        // It also grows with what's in it while it's open.
        let last = app.queue.split_off(1);
        for _ in 0..4 {
            frame(&mut app, &ctx, vec2(1400.0, 1300.0), Vec::new());
        }
        app.queue.extend(last);
        for _ in 0..4 {
            frame(&mut app, &ctx, vec2(1400.0, 1300.0), Vec::new());
        }
        let shapes = frame(&mut app, &ctx, vec2(1400.0, 1300.0), Vec::new());
        for n in 0..6 {
            assert!(find(&shapes, &format!("Export {n}")).is_some(), "Export {n} can't be seen");
        }
        for size in [vec2(560.0, 620.0), vec2(800.0, 640.0), vec2(1400.0, 900.0)] {
            for _ in 0..3 {
                frame(&mut app, &ctx, size, Vec::new());
            }
            let shapes = frame(&mut app, &ctx, size, Vec::new());
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            for text in ["This project as it is", "Cancel"] {
                let at = find(&shapes, text).unwrap_or_else(|| panic!("{text} can't be seen at {size}"));
                assert!(screen.contains_rect(at), "{text} at {at} in {size}");
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
