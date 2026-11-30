//! What's said on the timeline, word by word, for Codex. Each media file's words are worked out once, for the stretches
//! the timeline plays, and kept in the app's data folder (by file, like waveforms), so the timeline's transcript after
//! any edit comes from the cache at once. Refreshing works them out again.
//!
//! The speech model is faster-whisper, run by `speech.py`, which StreamCuts carries inside itself: one Python run per
//! transcription, on the graphics card when it can.

use crate::cache;
use crate::ffmpeg;
use crate::project::{MediaKind, Project, TrackKind};
use crate::transcribe;
use crate::watch::Watch;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const SCRIPT: &str = include_str!("speech.py");
/// Stretches are transcribed in pieces of at most this many seconds.
const PIECE: f64 = 600.0;
/// Extra sound each side of a piece, so a word on its edge is heard whole.
const PAD: f64 = 1.0;

/// A word said on the timeline (or in a source file), in seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spoken {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// A media file's words so far, in source seconds, the stretches they cover, and the noises in them: sound with no words
/// heard (a laugh, a shout, or words the model missed; their text is empty).
#[derive(Debug, Default, Serialize, Deserialize)]
struct Heard {
    covered: Vec<(f64, f64)>,
    words: Vec<Spoken>,
    #[serde(default)]
    noises: Vec<Spoken>,
}

fn entry(data_dir: &Path, media: &Path) -> Option<PathBuf> {
    cache::entry(data_dir, media, "speech.json")
}

fn heard(data_dir: &Path, media: &Path) -> Heard {
    entry(data_dir, media)
        .and_then(|e| cache::read(&e))
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The clips whose speech counts: sound that plays (not muted, not a video whose sound went to an audio track), from
/// media that isn't one of Codex's own additions (in `skip`), at least a couple of seconds long.
fn speaking_clips<'a>(project: &'a Project, skip: &Path) -> Vec<(&'a crate::project::Clip, &'a crate::project::Media)> {
    project
        .tracks
        .iter()
        .filter(|t| !t.muted && !(t.kind == TrackKind::Video && t.hidden))
        .flat_map(|t| t.clips.iter())
        .filter_map(|clip| Some((clip, project.media(&clip.media_id)?)))
        .filter(|(clip, media)| {
            media.has_audio
                && media.kind != MediaKind::Image
                && clip.volume > 0.0
                && !project.sounds_elsewhere(clip)
                && !media.path.starts_with(skip)
                && media.duration >= 2.0
        })
        .collect()
}

/// For each media file, the stretches of it the timeline plays, merged.
pub fn needed(project: &Project, skip: &Path) -> Vec<(PathBuf, Vec<(f64, f64)>)> {
    let mut by_file: Vec<(PathBuf, Vec<(f64, f64)>)> = Vec::new();
    for (clip, media) in speaking_clips(project, skip) {
        let stretch = (clip.source_in, clip.source_in + clip.source_length());
        match by_file.iter_mut().find(|(p, _)| *p == media.path) {
            Some((_, list)) => list.push(stretch),
            None => by_file.push((media.path.clone(), vec![stretch])),
        }
    }
    for (_, list) in &mut by_file {
        *list = merge(std::mem::take(list), 0.5);
    }
    by_file
}

fn merge(mut list: Vec<(f64, f64)>, join: f64) -> Vec<(f64, f64)> {
    list.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (a, b) in list {
        match out.last_mut() {
            Some(last) if a <= last.1 + join => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// What of `wanted` isn't in `covered`, in pieces of at most `PIECE` seconds (shorter bits than half a second are let
/// go).
fn missing(wanted: &[(f64, f64)], covered: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut gaps = Vec::new();
    for &(a, b) in wanted {
        let mut from = a;
        for &(c, d) in covered.iter().filter(|(c, d)| *d > a && *c < b) {
            if c > from {
                gaps.push((from, c.min(b)));
            }
            from = from.max(d);
        }
        if from < b {
            gaps.push((from, b));
        }
    }
    let mut pieces = Vec::new();
    for (a, b) in gaps.into_iter().filter(|(a, b)| b - a >= 0.5) {
        let mut from = a;
        while from < b {
            let to = (from + PIECE).min(b);
            pieces.push((from, to));
            from = to;
        }
    }
    pieces
}

/// How many seconds of speech `transcribe` would have to work out (all of it when `refresh`).
pub fn to_do(data_dir: &Path, needed: &[(PathBuf, Vec<(f64, f64)>)], refresh: bool) -> f64 {
    needed
        .iter()
        .map(|(path, wanted)| {
            let covered = if refresh { Vec::new() } else { heard(data_dir, path).covered };
            missing(wanted, &covered).iter().map(|(a, b)| b - a).sum::<f64>()
        })
        .sum()
}

/// A stretch of a file to work out.
struct Piece {
    path: PathBuf,
    from: f64,
    to: f64,
}

impl Piece {
    /// Where its sound begins in the file, with the padding before it.
    fn sound_from(&self) -> f64 {
        (self.from - PAD).max(0.0)
    }
}

/// How much of `pieces` has been heard (0 to 1): all of the first `done` of them, and `at` seconds into the next one's
/// sound.
fn listened(pieces: &[Piece], done: usize, at: f64) -> f32 {
    let length = |piece: &Piece| piece.to - piece.from;
    let total: f64 = pieces.iter().map(length).sum();
    let heard: f64 = pieces.iter().take(done).map(length).sum();
    let now = pieces.get(done).map_or(0.0, |piece| (at - (piece.from - piece.sound_from())).clamp(0.0, length(piece)));
    ((heard + now) / total.max(1e-9)) as f32
}

/// Works out the words of whatever of `needed` isn't known yet (all of it when `refresh`), in one run of the speech
/// model. Each piece is kept as it's done, so stopping it keeps those. Blocking and slow: run it off the UI thread.
pub fn transcribe(data_dir: &Path, needed: &[(PathBuf, Vec<(f64, f64)>)], refresh: bool, watch: &Watch) -> Result<(), String> {
    let _turn = transcribe::turn(watch)?;
    // Looked up once it's our turn: what went before may have been some of the same.
    let pieces: Vec<Piece> = needed
        .iter()
        .flat_map(|(path, wanted)| {
            let covered = if refresh { Vec::new() } else { heard(data_dir, path).covered };
            missing(wanted, &covered).into_iter().map(|(from, to)| Piece { path: path.clone(), from, to })
        })
        .collect();
    if pieces.is_empty() {
        return Ok(());
    }
    let work = std::env::temp_dir().join(format!("streamcuts-speech-{}", crate::project::new_id()));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = transcribe_in(&work, data_dir, &pieces, watch);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn transcribe_in(work: &Path, data_dir: &Path, pieces: &[Piece], watch: &Watch) -> Result<(), String> {
    let mut manifest = Vec::new();
    for (n, piece) in pieces.iter().enumerate() {
        watch.say(if pieces.len() > 1 { format!("Getting the sound out ({} of {})", n + 1, pieces.len()) } else { "Getting the sound out".into() });
        let from = piece.sound_from();
        let wav = work.join(format!("{n}.wav"));
        let cut = watch.run(
            ffmpeg::command(&ffmpeg::ffmpeg())
                .args(["-v", "error", "-y", "-ss", &format!("{from:.3}")])
                .arg("-i")
                .arg(&piece.path)
                .args(["-t", &format!("{:.3}", piece.to + PAD - from), "-vn", "-ac", "1", "-ar", "16000"])
                .arg(&wav),
            "",
            |e| format!("FFmpeg couldn't start ({e})."),
            |_| (),
        )?;
        if !cut.worked || !wav.is_file() {
            return Err(format!("Couldn't get the sound out of {}.", piece.path.display()));
        }
        manifest.push(serde_json::json!({"wav": wav, "out": work.join(format!("{n}.json"))}));
    }
    let script = work.join("speech.py");
    std::fs::write(&script, SCRIPT).map_err(|e| e.to_string())?;
    let list = work.join("manifest.json");
    std::fs::write(&list, serde_json::to_vec(&manifest).unwrap()).map_err(|e| e.to_string())?;
    watch.say("Loading the speech model");
    let (mut done, mut unkept) = (0, None);
    let ran = watch.run(ffmpeg::command(&transcribe::python()).arg(&script).arg(&list), "", transcribe::no_python, |line| {
        let Ok(said) = serde_json::from_str::<serde_json::Value>(line) else { return };
        if let Some(device) = said["ready"].as_str() {
            watch.say(if device == "cuda" { "Listening, on the graphics card" } else { "Listening, on the processor" });
            watch.progress(listened(pieces, done, 0.0));
        } else if let Some(at) = said["heard"].as_f64() {
            watch.progress(listened(pieces, done, at));
        } else if let Some(piece) = said["done"].as_u64().and_then(|n| pieces.get(n as usize)) {
            if let Err(error) = keep(data_dir, piece, &work.join(format!("{done}.json"))) {
                unkept = Some(error);
            }
            done += 1;
            watch.progress(listened(pieces, done, 0.0));
        }
    })?;
    match unkept {
        _ if !ran.worked => Err(format!("The speech model failed: {}", ran.complaint().unwrap_or("no details"))),
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Adds what the speech model heard in a piece (in `out`) to what's known of its file.
fn keep(data_dir: &Path, piece: &Piece, out: &Path) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Out {
        words: Vec<(f64, f64, String)>,
        #[serde(default)]
        noises: Vec<(f64, f64)>,
    }
    let out: Out = serde_json::from_slice(&std::fs::read(out).map_err(|e| e.to_string())?)
        .map_err(|e| format!("The speech model said something unexpected ({e})."))?;
    let (a, b, from) = (piece.from, piece.to, piece.sound_from());
    let mut known = heard(data_dir, &piece.path);
    // Words whose middle is in the piece (the padding's words belong to the pieces either side).
    let outside = |w: &Spoken| (w.start + w.end) / 2.0 < a || (w.start + w.end) / 2.0 >= b;
    known.words.retain(outside);
    known.noises.retain(outside);
    let inside = |(s, e, text): (f64, f64, String)| {
        let (s, e) = (from + s, from + e);
        let middle = (s + e) / 2.0;
        (middle >= a && middle < b).then_some(Spoken { start: s, end: e, text })
    };
    known.words.extend(out.words.into_iter().filter_map(inside));
    known.noises.extend(out.noises.into_iter().map(|(s, e)| (s, e, String::new())).filter_map(inside));
    known.covered.push((a, b));
    known.words.sort_by(|x, y| x.start.total_cmp(&y.start));
    known.noises.sort_by(|x, y| x.start.total_cmp(&y.start));
    known.covered = merge(known.covered, 0.01);
    if let Some(e) = entry(data_dir, &piece.path) {
        cache::write(&e, &serde_json::to_vec(&known).unwrap());
    }
    Ok(())
}

/// The words said on the timeline, in timeline seconds, from what's known (stretches never transcribed are left out).
pub fn timeline_words(data_dir: &Path, project: &Project, skip: &Path) -> Vec<Spoken> {
    on_timeline(data_dir, project, skip, |heard| &heard.words)
}

/// The noises on the timeline (sound with no words heard), in timeline seconds.
pub fn timeline_noises(data_dir: &Path, project: &Project, skip: &Path) -> Vec<Spoken> {
    on_timeline(data_dir, project, skip, |heard| &heard.noises)
}

fn on_timeline(data_dir: &Path, project: &Project, skip: &Path, pick: fn(&Heard) -> &Vec<Spoken>) -> Vec<Spoken> {
    let mut cached: Vec<(PathBuf, Heard)> = Vec::new();
    let mut out: Vec<Spoken> = Vec::new();
    for (clip, media) in speaking_clips(project, skip) {
        if !cached.iter().any(|(p, _)| *p == media.path) {
            cached.push((media.path.clone(), heard(data_dir, &media.path)));
        }
        let known = &cached.iter().find(|(p, _)| *p == media.path).unwrap().1;
        let (from, to) = (clip.source_in, clip.source_in + clip.source_length());
        for w in pick(known).iter().filter(|w| (w.start + w.end) / 2.0 >= from && (w.start + w.end) / 2.0 < to) {
            let at = |s: f64| clip.start + (s.clamp(from, to) - from) / clip.speed;
            let word = Spoken { start: at(w.start), end: at(w.end), text: w.text.clone() };
            // The same footage on two tracks at once (a Short's layers) says each word once.
            if !out.iter().rev().take(40).any(|o| o.text == word.text && (o.start - word.start).abs() < 0.05) {
                out.push(word);
            }
        }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// Words grouped into lines at pauses (or every so many words), as "[start-end] text".
pub fn lines(words: &[Spoken]) -> Vec<(f64, f64, String)> {
    let mut out: Vec<(f64, f64, String)> = Vec::new();
    let mut count = 0;
    for w in words {
        match out.last_mut() {
            Some(line) if w.start - line.1 < 0.7 && count < 16 => {
                line.1 = w.end;
                line.2.push(' ');
                line.2.push_str(&w.text);
                count += 1;
            }
            _ => {
                out.push((w.start, w.end, w.text.clone()));
                count = 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_isnt_known_is_transcribed_in_pieces() {
        assert_eq!(missing(&[(0.0, 10.0)], &[(2.0, 4.0), (6.0, 7.0)]), vec![(0.0, 2.0), (4.0, 6.0), (7.0, 10.0)]);
        assert_eq!(missing(&[(0.0, 10.0)], &[(0.0, 9.8)]), Vec::<(f64, f64)>::new(), "a sliver is let go");
        assert_eq!(missing(&[(0.0, 1300.0)], &[]).len(), 3, "ten-minute pieces");
        assert_eq!(merge(vec![(5.0, 6.0), (0.0, 2.0), (2.3, 3.0)], 0.5), vec![(0.0, 3.0), (5.0, 6.0)]);
    }

    #[test]
    fn each_piece_is_kept_as_its_done_and_counts_towards_the_whole() {
        let dir = std::env::temp_dir().join(format!("streamcuts-pieces-{}", crate::project::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("talk.mp4");
        std::fs::write(&file, b"not really a video").unwrap();
        let piece = |from, to| Piece { path: file.clone(), from, to };
        let pieces = [piece(0.0, 100.0), piece(300.0, 600.0)];
        assert_eq!((listened(&pieces, 0, 0.0), listened(&pieces, 1, 0.0), listened(&pieces, 2, 0.0)), (0.0, 0.25, 1.0));
        assert_eq!(listened(&pieces, 0, 50.0), 0.125, "the first has no padding before it");
        assert_eq!(listened(&pieces, 1, PAD + 150.0), 0.625, "the second does");
        assert_eq!(listened(&pieces, 1, 9999.0), 1.0);

        // The old words of a piece that's heard again go; those around it stay, as does what's known of the rest.
        let word = |t: f64, text: &str| Spoken { start: t, end: t + 0.5, text: text.into() };
        let known = Heard { covered: vec![(290.0, 700.0)], words: vec![word(295.0, "before"), word(310.0, "old"), word(650.0, "after")], noises: vec![] };
        cache::write(&entry(&dir, &file).unwrap(), &serde_json::to_vec(&known).unwrap());
        let out = dir.join("1.json");
        std::fs::write(&out, r#"{"words":[[0.2,0.6,"padding"],[5.0,5.5,"new"]],"noises":[[20.0,21.0]]}"#).unwrap();
        keep(&dir, &pieces[1], &out).unwrap();
        let now = heard(&dir, &file);
        let words: Vec<(f64, &str)> = now.words.iter().map(|w| (w.start, w.text.as_str())).collect();
        assert_eq!(words, [(295.0, "before"), (304.0, "new"), (650.0, "after")]);
        assert_eq!((now.covered.as_slice(), now.noises[0].start), ([(290.0, 700.0)].as_slice(), 319.0));
        assert!(keep(&dir, &pieces[0], &dir.join("missing.json")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stopped_before_it_starts_it_does_nothing() {
        let watch = Watch::default();
        watch.stop();
        let needed = [(PathBuf::from("Z:/nowhere.mp4"), vec![(0.0, 60.0)])];
        assert_eq!(transcribe(&std::env::temp_dir(), &needed, false, &watch).unwrap_err(), crate::watch::STOPPED);
        assert_eq!(watch.step().text, "", "it didn't get to the sound");
    }

    #[test]
    fn words_land_where_their_clips_play_on_the_timeline() {
        use crate::project::{Attributes, Media};
        let dir = std::env::temp_dir().join(format!("streamcuts-speech-{}", crate::project::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("talk.mp4");
        std::fs::write(&file, b"not really a video").unwrap();
        let mut project = Project::new("Talk");
        let media = project.add_media(Media {
            id: "m".into(),
            path: file.clone(),
            name: "talk.mp4".into(),
            kind: MediaKind::Video,
            duration: 60.0,
            width: 1920,
            height: 1080,
            has_audio: true,
            frame_rate: 30.0,
            attributes: Attributes::default(),
        });
        // Two pieces of the source: 10-20 s at the start of the timeline, then 40-50 s at double speed.
        let first = project.place(&media, Some(0), 0.0).unwrap();
        let second = project.place(&media, Some(0), 10.0).unwrap();
        for (id, start, source_in, duration, speed) in [(&first, 0.0, 10.0, 10.0, 1.0), (&second, 10.0, 40.0, 5.0, 2.0)] {
            let clip = project.clip_mut(id).unwrap();
            (clip.start, clip.source_in, clip.duration, clip.speed) = (start, source_in, duration, speed);
        }
        let wanted = needed(&project, Path::new("Z:/nowhere"));
        assert_eq!(wanted, vec![(file.clone(), vec![(10.0, 20.0), (40.0, 50.0)])]);
        let known = Heard {
            covered: vec![(0.0, 60.0)],
            words: [(5.0, "before"), (12.0, "hello"), (19.0, "there"), (30.0, "cut"), (44.0, "fast")]
                .into_iter()
                .map(|(t, w)| Spoken { start: t, end: t + 0.5, text: w.into() })
                .collect(),
            noises: vec![
                Spoken { start: 15.0, end: 16.0, text: String::new() },
                Spoken { start: 25.0, end: 26.0, text: String::new() },
            ],
        };
        cache::write(&entry(&dir, &file).unwrap(), &serde_json::to_vec(&known).unwrap());
        let words = timeline_words(&dir, &project, Path::new("Z:/nowhere"));
        let said: Vec<(f64, &str)> = words.iter().map(|w| (w.start, w.text.as_str())).collect();
        assert_eq!(said, [(2.0, "hello"), (9.0, "there"), (12.0, "fast")]);
        // A noise where the timeline plays is there (in timeline seconds); one in a stretch it doesn't play isn't.
        let noises: Vec<f64> = timeline_noises(&dir, &project, Path::new("Z:/nowhere")).iter().map(|n| n.start).collect();
        assert_eq!(noises, [5.0]);
        assert_eq!(to_do(&dir, &wanted, false), 0.0);
        assert_eq!(to_do(&dir, &wanted, true), 20.0);
        // Codex's own additions don't count.
        assert!(needed(&project, &dir).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod live {
    use super::*;
    use crate::watch::STOPPED;

    /// Listens to the recording named by STREAMCUTS_SPEECH_CHECK with the real speech models, for Codex and for
    /// captions, then stops while a model loads. Run with --ignored --nocapture.
    #[test]
    #[ignore]
    fn a_real_recording_is_heard_and_can_be_stopped() {
        let file = PathBuf::from(std::env::var("STREAMCUTS_SPEECH_CHECK").expect("STREAMCUTS_SPEECH_CHECK"));
        let length = ffmpeg::probe(&file).unwrap().duration;
        let dir = std::env::temp_dir().join(format!("streamcuts-heard-{}", crate::project::new_id()));
        let needed = [(file.clone(), vec![(0.0, length)])];
        let watch = Watch::default();
        transcribe(&dir, &needed, false, &watch).unwrap();
        let words: Vec<String> = heard(&dir, &file).words.into_iter().map(|word| word.text).collect();
        println!("{:?}\n{}", watch.step(), words.join(" "));
        assert!(!words.is_empty() && to_do(&dir, &needed, false) == 0.0);
        assert!(watch.step().text.starts_with("Listening") && watch.step().progress == Some(1.0));

        let speech = transcribe::Speech { clip: "c".into(), media_id: "m".into(), path: file.clone(), from: 1.0, length: length - 1.0 };
        let said = transcribe::listen(&speech, &Watch::default()).unwrap();
        println!("{said:#?}");
        assert!(!said.is_empty() && said.iter().all(|line| line.start >= 1.0 && line.end <= length && !line.words.is_empty()));

        let watch = Watch::default();
        let stopper = watch.clone();
        let stopping = std::thread::spawn(move || {
            while stopper.step().text != "Loading the speech model" {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            std::thread::sleep(std::time::Duration::from_millis(700));
            stopper.stop();
            std::time::Instant::now()
        });
        assert_eq!(transcribe(&dir, &needed, true, &watch).unwrap_err(), STOPPED);
        let took = stopping.join().unwrap().elapsed();
        println!("stopped in {took:?}");
        assert!(took < std::time::Duration::from_secs(5));
        assert_eq!(heard(&dir, &file).words.len(), words.len(), "what was known still is");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
