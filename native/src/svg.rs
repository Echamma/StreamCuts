//! SVG pictures. Neither FFmpeg here nor the image reader can draw them, so each is drawn with Forma's renderer into a
//! PNG, see-through where the SVG is, and that's what the preview, thumbnails and exports all read. The media is still
//! the SVG itself: when its file changes, it's drawn again.

use crate::cache;
use crate::project::new_id;
use forma_native::svg;
use image::ImageEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// A drawing is as big as fits a 4K frame, either way up: sharp in the biggest export preset, whatever size the SVG
/// says it is (icons are often a couple of dozen pixels across).
const LONG_SIDE: f32 = 3840.0;
const SHORT_SIDE: f32 = 2160.0;
/// Drawings this old are thrown away when a new one is made. One that's wanted again is drawn again.
const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub fn is_svg(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}

/// The size an SVG is drawn at.
pub fn size(path: &Path) -> Result<(u32, u32), String> {
    Ok(drawn_size(svg::size(&svg::parse(&read(path)?)?)))
}

/// What to read for the picture at `path`: the file itself, or for an SVG, the PNG drawn from it. Drawing a detailed
/// SVG can take a second: call it off the UI thread.
pub fn drawn(path: &Path) -> Result<Cow<'_, Path>, String> {
    if !is_svg(path) {
        return Ok(Cow::Borrowed(path));
    }
    drawn_in(&std::env::temp_dir().join("streamcuts-svg"), path).map(Cow::Owned)
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}

fn drawn_size((width, height): (f32, f32)) -> (u32, u32) {
    let scale = (LONG_SIDE / width.max(height)).min(SHORT_SIDE / width.min(height));
    let pixels = |side: f32| ((side * scale).round() as u32).max(1);
    (pixels(width), pixels(height))
}

fn drawn_in(dir: &Path, path: &Path) -> Result<PathBuf, String> {
    // One at a time: a new SVG's thumbnail, preview and export often want it at the same moment.
    static DRAWING: Mutex<()> = Mutex::new(());
    let _one = DRAWING.lock().unwrap_or_else(|e| e.into_inner());
    // Named after the file's path, size and time, like the other looks, so an edited SVG gets a new drawing.
    let entry = cache::entry(dir, path, "png").ok_or("the file can't be read")?;
    if entry.is_file() {
        return Ok(entry);
    }
    let source = read(path)?;
    // An SVG can come from anywhere, and whatever is drawing it has other work to do: a crash in the renderer must not
    // take that down too.
    let png = std::panic::catch_unwind(|| draw(&source)).unwrap_or_else(|_| Err("it can't be drawn".into()))?;
    let folder = entry.parent().unwrap_or(dir);
    let partial = entry.with_extension(format!("{}.partial", new_id()));
    let written = std::fs::create_dir_all(folder)
        .and_then(|()| std::fs::write(&partial, png))
        .and_then(|()| std::fs::rename(&partial, &entry));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&partial);
        // Another StreamCuts may have drawn it meanwhile.
        if !entry.is_file() {
            return Err(format!("its drawing couldn't be saved ({error})"));
        }
    }
    clear_old(folder, &entry);
    Ok(entry)
}

/// An SVG's markup as a PNG.
fn draw(source: &str) -> Result<Vec<u8>, String> {
    let tree = svg::parse(source)?;
    let (width, height) = drawn_size(svg::size(&tree));
    let pixmap = svg::rasterize(&tree, width, height).ok_or("it's too big to draw")?;
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Adaptive)
        .write_image(&crate::template::plain(&pixmap), width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    Ok(png)
}

/// Throws away drawings older than `KEEP`, quietly, so they don't pile up.
fn clear_old(folder: &Path, keep: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEEP));
        if old && path != keep {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("streamcuts-svg-test-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_svg_is_drawn_sharp_and_see_through_whatever_size_it_says() {
        let dir = folder("drawn");
        // A 20x10 icon, nothing on its left half, solid green on its right. It starts with a byte-order mark, as some
        // Windows programs save them.
        let path = dir.join("Icon.SVG");
        let markup = "\u{feff}<svg xmlns='http://www.w3.org/2000/svg' width='20' height='10'><rect x='10' width='10' height='10' fill='#00ff00'/></svg>";
        std::fs::write(&path, markup).unwrap();
        assert!(is_svg(&path) && !is_svg(Path::new("svg")) && !is_svg(Path::new("a.png")));
        assert_eq!(size(&path), Ok((3840, 1920)));
        let drawing = drawn_in(&dir, &path).unwrap();
        let image = image::open(&drawing).unwrap().to_rgba8();
        assert_eq!(image.dimensions(), (3840, 1920));
        assert_eq!(image.get_pixel(900, 900).0[3], 0, "empty parts stay see-through");
        assert_eq!(image.get_pixel(2900, 900).0, [0, 255, 0, 255]);
        // Only an SVG is drawn; anything else is read as it is.
        assert_eq!(drawn(Path::new("C:/a/b.png")).unwrap().as_ref(), Path::new("C:/a/b.png"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_shape_fits_a_4k_frame() {
        for (own, wanted) in [
            ((1920.0, 1080.0), (3840, 2160)),
            ((1080.0, 1920.0), (2160, 3840)),
            ((24.0, 24.0), (2160, 2160)),
            ((190.0, 307.0), (2160, 3490)),
            ((9000.0, 3.0), (3840, 1)),
            ((0.5, 0.25), (3840, 1920)),
        ] {
            assert_eq!(drawn_size(own), wanted, "{own:?}");
        }
    }

    #[test]
    fn an_edited_svg_is_drawn_again_and_old_drawings_are_cleared() {
        let dir = folder("edited");
        let path = dir.join("logo.svg");
        let draw_with = |fill: &str| {
            std::fs::write(&path, format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 4 4'><rect width='4' height='4' fill='{fill}'/></svg>")).unwrap();
            drawn_in(&dir, &path).unwrap()
        };
        let red = draw_with("#ff0000");
        assert_eq!(drawn_in(&dir, &path).as_ref(), Ok(&red), "drawn once");
        // A drawing nobody has made for two months goes when the next is made.
        let stale = red.with_file_name("stale.png");
        std::fs::write(&stale, "x").unwrap();
        let then = std::time::SystemTime::now() - 2 * KEEP;
        std::fs::File::options().write(true).open(&stale).unwrap().set_modified(then).unwrap();
        let blue = draw_with("#0000ffff");
        assert_ne!(blue, red);
        assert_eq!(image::open(&blue).unwrap().to_rgba8().get_pixel(9, 9).0, [0, 0, 255, 255]);
        assert!(!stale.exists() && red.exists(), "only what's old is cleared");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_broken_or_missing_svg_says_so() {
        let dir = folder("broken");
        let path = dir.join("broken.svg");
        std::fs::write(&path, "<svg").unwrap();
        assert!(size(&path).unwrap_err().contains("Invalid SVG"));
        assert!(drawn_in(&dir, &path).unwrap_err().contains("Invalid SVG"));
        assert!(drawn_in(&dir, &dir.join("gone.svg")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
