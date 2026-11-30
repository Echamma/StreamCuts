//! StreamCuts, native: a video editor that runs on its own (the `streamcuts` binary) or as a pane in Canopy.

pub mod app;
pub mod audio;
pub mod autoedit;
pub mod boss;
pub mod cache;
pub mod captions;
pub mod codex;
pub mod export;
pub mod ffmpeg;
pub mod filmstrip;
pub mod keys;
pub mod preview;
pub mod project;
pub mod scopes;
pub mod speech;
pub mod stock;
pub mod storage;
pub mod svg;
pub mod template;
pub mod timeline;
pub mod transcribe;
pub mod watch;
pub mod waveform;
pub mod worker;

use canopy_ui::{Accent, AppDescriptor, CanopyApp, Document, Place};

fn documents(place: &Place) -> Vec<Document> {
    storage::list(&place.projects_dir)
}

fn create(place: Place, ctx: &egui::Context) -> Box<dyn CanopyApp> {
    // Clears up after exports and transcriptions that were cut off, once, and more than a day later.
    static CLEARED: std::sync::Once = std::sync::Once::new();
    CLEARED.call_once(|| {
        std::thread::spawn(|| export::clear_leftovers(&std::env::temp_dir(), std::time::Duration::from_secs(24 * 3600)));
    });
    Box::new(app::StreamCuts::new(place, ctx))
}

pub static DESCRIPTOR: AppDescriptor = AppDescriptor {
    id: "streamcuts",
    name: "StreamCuts",
    description: "Edit videos and cut clips",
    accent: Accent::Berry,
    initial: "SC",
    folder: "StreamCuts",
    icon_png: include_bytes!("../assets/streamcuts.png"),
    accepts: app::accepts,
    documents,
    create,
};
