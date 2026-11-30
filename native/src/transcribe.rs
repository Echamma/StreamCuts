//! Captions from speech. The clip's sound is cut out with FFmpeg (so a 30-second clip of a 12-hour stream transcribes
//! 30 seconds) and read by the faster-whisper script StreamCuts' web backend uses,
//! `backend/long-to-short/python/transcribe.py`, which prints segments with word timings as JSON.

use crate::ffmpeg;
use crate::project::{Caption, Clip, Project, Word, new_id};
use crate::watch::Watch;
use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Duration;

const SCRIPT: &str = "backend/long-to-short/python/transcribe.py";

/// A clip to caption, and the stretch of its media it plays, in source seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Speech {
    pub clip: String,
    pub media_id: String,
    pub path: PathBuf,
    pub from: f64,
    pub length: f64,
}

impl Speech {
    pub fn of(clip: &Clip, path: &Path) -> Self {
        Self {
            clip: clip.id.clone(),
            media_id: clip.media_id.clone(),
            path: path.to_owned(),
            from: clip.source_in,
            length: clip.source_length(),
        }
    }
}

/// Something said, with its words, in source seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub words: Vec<Word>,
}

#[derive(Deserialize)]
struct Transcript {
    #[serde(default)]
    segments: Vec<Segment>,
}

#[derive(Deserialize)]
struct Segment {
    start: f64,
    end: f64,
    text: String,
    #[serde(default)]
    words: Vec<SpokenWord>,
}

#[derive(Deserialize)]
struct SpokenWord {
    word: String,
    start: f64,
    end: f64,
}

/// `STREAMCUTS_TRANSCRIBE`, else the script in the StreamCuts checkout this binary was built in or ships with.
pub fn script() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("STREAMCUTS_TRANSCRIBE")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
    {
        return Some(path);
    }
    script_from(std::env::current_exe().ok()?.parent()?)
}

fn script_from(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .map(|dir| dir.join(SCRIPT))
        .find(|path| path.is_file())
}

/// `STREAMCUTS_PYTHON`, else `python` on PATH.
pub fn python() -> PathBuf {
    std::env::var_os("STREAMCUTS_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("python"))
}

/// What to do when Python can't be started.
pub fn no_python(error: std::io::Error) -> String {
    format!("Python couldn't start ({error}). Install Python with faster-whisper, or set STREAMCUTS_PYTHON.")
}

/// Waits for whatever else is being transcribed. The speech model fills the graphics card, so two at once are slower
/// than one after the other, or don't work at all. Transcribe while holding on to what this returns.
pub fn turn(watch: &Watch) -> Result<MutexGuard<'static, ()>, String> {
    static TURN: Mutex<()> = Mutex::new(());
    loop {
        watch.check()?;
        match TURN.try_lock() {
            Ok(turn) => return Ok(turn),
            Err(TryLockError::Poisoned(turn)) => return Ok(turn.into_inner()),
            Err(TryLockError::WouldBlock) => watch.say("Waiting for another transcript to finish"),
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// What's said in a clip's stretch of its media. Blocking and slow (the speech model loads first): run it on a thread
/// of its own, when it's its [`turn`].
pub fn listen(speech: &Speech, watch: &Watch) -> Result<Vec<Said>, String> {
    let script = script().ok_or("Captions need StreamCuts' transcription script (set STREAMCUTS_TRANSCRIBE to transcribe.py).")?;
    let dir = std::env::temp_dir().join(format!("streamcuts-captions-{}", new_id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let result = transcribe_in(&dir, &script, speech, watch);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(in_source(result?, speech))
}

fn transcribe_in(dir: &Path, script: &Path, speech: &Speech, watch: &Watch) -> Result<Transcript, String> {
    let sound = dir.join("sound.wav");
    let cut = watch.run(
        ffmpeg::command(&ffmpeg::ffmpeg())
            .args(["-v", "error", "-y", "-ss", &format!("{:.3}", speech.from)])
            .arg("-i")
            .arg(&speech.path)
            .args(["-t", &format!("{:.3}", speech.length), "-vn", "-ac", "1", "-ar", "16000"])
            .arg(&sound),
        "",
        |e| format!("FFmpeg couldn't start ({e})."),
        |_| (),
    )?;
    if !cut.worked || !sound.is_file() {
        return Err("This clip has no sound to caption.".into());
    }
    let ran = watch.run(ffmpeg::command(&python()).arg(script).arg("--input").arg(&sound), "", no_python, |_| ())?;
    if !ran.worked {
        return Err(format!("Transcription failed: {}", ran.complaint().unwrap_or("no details")));
    }
    serde_json::from_slice(&ran.output).map_err(|e| format!("Transcription said something unexpected ({e})."))
}

/// Times segments from the start of the file, where they were from the start of the sound cut out of it.
fn in_source(transcript: Transcript, speech: &Speech) -> Vec<Said> {
    let source = |t: f64| speech.from + t.clamp(0.0, speech.length);
    transcript
        .segments
        .into_iter()
        .filter(|segment| !segment.text.trim().is_empty() && segment.start < speech.length)
        .map(|segment| Said {
            start: source(segment.start),
            end: source(segment.end.max(segment.start)),
            text: segment.text.trim().to_owned(),
            words: segment
                .words
                .into_iter()
                .map(|w| Word { text: w.word, start: source(w.start), end: source(w.end) })
                .collect(),
        })
        .collect()
}

/// Puts what's said in `speech` on the timeline as captions: on the clip it's for, wherever that is by now (it may
/// have been moved, trimmed or sped up meanwhile), and on clips made from it since, as by splitting it (`known` are the
/// clips there were before). Returns how many captions that made, or None when none of them plays it any more.
pub fn caption(project: &mut Project, speech: &Speech, known: &HashSet<String>, said: &[Said]) -> Option<usize> {
    let (mut made, mut done) = (None, Vec::<(f64, f64)>::new());
    let clips: Vec<Clip> = project
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .filter(|clip| clip.media_id == speech.media_id && (clip.id == speech.clip || !known.contains(&clip.id)))
        .cloned()
        .collect();
    for clip in clips {
        // The part of the stretch it plays, and where that is on the timeline.
        let (from, to) = (clip.source_in.max(speech.from), (clip.source_in + clip.source_length()).min(speech.from + speech.length));
        if to - from < 1e-3 {
            continue;
        }
        let timeline = |t: f64| clip.start + (t.clamp(from, to) - clip.source_in) / clip.speed;
        let (start, end) = (timeline(from), timeline(to));
        made.get_or_insert(0);
        // A clip and the sound detached from it play the same words at the same time.
        if done.iter().any(|(s, e)| (s - start).abs() < 1e-3 && (e - end).abs() < 1e-3) {
            continue;
        }
        done.push((start, end));
        let captions: Vec<Caption> = said
            .iter()
            .filter(|line| line.start < to && (line.end > from || line.end == line.start && line.start >= from))
            .map(|line| Caption {
                id: new_id(),
                start: timeline(line.start),
                end: timeline(line.end),
                text: line.text.clone(),
                words: line
                    .words
                    .iter()
                    .map(|w| Word { text: w.text.clone(), start: timeline(w.start), end: timeline(w.end) })
                    .collect(),
                clip: Some(clip.id.clone()),
            })
            .collect();
        made = made.map(|count| count + captions.len());
        project.add_captions(start, end, captions);
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Attributes, Media, MediaKind};

    const SPOKEN: &str = r#"{"text":"hi there. bye","segments":[
        {"text":" hi there.","start":0.5,"end":1.75,"words":[{"word":"hi","start":0.5,"end":0.9},{"word":"there.","start":1.0,"end":1.75}]},
        {"text":"  ","start":2.0,"end":2.5},
        {"text":"bye","start":3.0,"end":9.0}]}"#;

    /// A project with a clip on the timeline from 10 to 14 that plays 100 to 104 of its media, what's to be listened to
    /// for it, and the clips there are.
    fn asked() -> (Project, Speech, HashSet<String>) {
        let mut project = Project::new("Talk");
        let media = project.add_media(Media {
            id: "m".into(),
            path: "C:/talk.mp4".into(),
            name: "talk.mp4".into(),
            kind: MediaKind::Video,
            duration: 600.0,
            width: 1920,
            height: 1080,
            has_audio: true,
            frame_rate: 30.0,
            attributes: Attributes::default(),
        });
        let id = project.place(&media, Some(0), 10.0).unwrap();
        let clip = project.clip_mut(&id).unwrap();
        (clip.start, clip.source_in, clip.duration) = (10.0, 100.0, 4.0);
        let speech = Speech::of(project.clip(&id).unwrap(), Path::new("C:/talk.mp4"));
        let known = project.tracks.iter().flat_map(|t| &t.clips).map(|c| c.id.clone()).collect();
        (project, speech, known)
    }

    fn said(speech: &Speech) -> Vec<Said> {
        in_source(serde_json::from_str(SPOKEN).unwrap(), speech)
    }

    /// Each caption's start, end and text.
    fn captions(project: &Project) -> Vec<(f64, f64, &str)> {
        project.captions.iter().map(|c| (c.start, c.end, c.text.as_str())).collect()
    }

    #[test]
    fn captions_land_where_the_clip_is_on_the_timeline() {
        let (mut project, speech, known) = asked();
        let said = said(&speech);
        assert_eq!((said.len(), said[0].start, said[1].end), (2, 100.5, 104.0), "blank segments are dropped, and it ends with the clip");
        assert_eq!(caption(&mut project, &speech, &known, &said), Some(2));
        assert_eq!(captions(&project), [(10.5, 11.75, "hi there."), (13.0, 14.0, "bye")]);
        let first = &project.captions[0];
        assert_eq!((first.words[1].start, first.words[1].text.as_str(), first.clip.as_ref()), (11.0, "there.", Some(&speech.clip)));
        // A clip at 2x says it all in half the time.
        project.captions.clear();
        let clip = project.clip_mut(&speech.clip).unwrap();
        (clip.speed, clip.duration) = (2.0, 2.0);
        caption(&mut project, &speech, &known, &said);
        assert_eq!(captions(&project), [(10.25, 10.875, "hi there."), (11.5, 12.0, "bye")]);
    }

    #[test]
    fn captions_find_a_clip_that_was_edited_while_they_were_made() {
        // Moved, and its first two seconds trimmed off.
        let (mut project, speech, known) = asked();
        let said = said(&speech);
        let clip = project.clip_mut(&speech.clip).unwrap();
        (clip.start, clip.source_in, clip.duration) = (50.0, 102.0, 2.0);
        assert_eq!(caption(&mut project, &speech, &known, &said), Some(1));
        assert_eq!(captions(&project), [(51.0, 52.0, "bye")]);

        // Split in two, with the second part moved along: each has its own.
        let (mut project, speech, known) = asked();
        let second = project.split(&speech.clip, 12.0).unwrap();
        project.clip_mut(&second).unwrap().start = 20.0;
        assert_eq!(caption(&mut project, &speech, &known, &said), Some(2));
        assert_eq!(captions(&project), [(10.5, 11.75, "hi there."), (21.0, 22.0, "bye")]);
        assert_eq!(project.captions[1].clip, Some(second));

        // Deleted: there's nowhere to put them, and another clip of the same video that was there before isn't it.
        let (mut project, speech, mut known) = asked();
        let other = project.place(&speech.media_id, Some(0), 100.0).unwrap();
        (project.clip_mut(&other).unwrap().source_in, project.clip_mut(&other).unwrap().duration) = (100.0, 4.0);
        known.insert(other.clone());
        project.delete(std::slice::from_ref(&speech.clip));
        assert_eq!(caption(&mut project, &speech, &known, &said), None);
        assert!(project.captions.is_empty() && project.clip(&other).is_some());
    }

    #[test]
    fn one_thing_is_transcribed_at_a_time() {
        let (first, second, stopped) = (Watch::default(), Watch::default(), Watch::default());
        let turn_taken = turn(&first).unwrap();
        stopped.stop();
        assert_eq!(turn(&stopped).err().as_deref(), Some(crate::watch::STOPPED), "stopped while waiting");
        let waiting = second.clone();
        let waited = std::thread::spawn(move || turn(&waiting).map(drop));
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while second.step().text.is_empty() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(second.step().text, "Waiting for another transcript to finish");
        assert!(!waited.is_finished());
        drop(turn_taken);
        assert_eq!(waited.join().unwrap(), Ok(()));
    }

    #[test]
    fn finds_the_script_in_the_checkout() {
        // The shared Canopy target directory can put this test executable outside StreamCuts.
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let expected = manifest.parent().unwrap().join(SCRIPT);
        assert_eq!(script_from(manifest), Some(expected));
    }

}
