//! Slow work (probing files, thumbnails, preview stills, waveforms) runs on background threads; results come back on
//! a channel the editor drains every frame.

use crate::ffmpeg::{self, Frame};
use crate::filmstrip::{self, Film};
use crate::project::{Focus, Media, Picture};
use crate::transcribe::{self, Said, Speech};
use crate::watch::Watch;
use crate::waveform::{self, Waveform};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

/// Which picture a still is: media id with its framing, and frame number.
pub type StillKey = (String, i64);

/// Outgoing source and blend progress for one exact frame of a crossfade.
pub struct StillBlend {
    pub path: PathBuf,
    pub at: f64,
    pub picture: Picture,
    pub progress: f32,
    pub transition: crate::project::Transition,
}

pub enum Job {
    Probe(PathBuf),
    /// How long a GIF takes to play once, for media added before GIFs were animated.
    Loop {
        media_id: String,
        path: PathBuf,
    },
    /// The size of an SVG that was saved as a video, before StreamCuts could draw them.
    Svg {
        media_id: String,
        path: PathBuf,
    },
    Thumbnail {
        media_id: String,
        path: PathBuf,
        at: f64,
    },
    Still {
        key: StillKey,
        path: PathBuf,
        at: f64,
        width: u32,
        height: u32,
        picture: Picture,
        blend: Option<StillBlend>,
    },
    /// Waveforms and filmstrips are cached in `cache`.
    Waveform {
        media_id: String,
        path: PathBuf,
        cache: PathBuf,
    },
    Filmstrip {
        media_id: String,
        path: PathBuf,
        duration: f64,
        cache: PathBuf,
    },
    /// Something that takes a while. `watch` follows it and can stop it; `Done::Over` follows however it ends.
    Long {
        task: u64,
        watch: Watch,
        work: Work,
    },
    /// The frame at `source_at` in `path` saved as a PNG at `output`, to become a picture over `clip` at timeline time
    /// `at`.
    GrabFrame {
        clip: String,
        at: f64,
        path: PathBuf,
        source_at: f64,
        output: PathBuf,
    },
}

/// The things that take a while.
pub enum Work {
    /// What's said in these clips, one after another, for captions. `known` are the clips there are now.
    Captions {
        clips: Vec<Speech>,
        known: Arc<HashSet<String>>,
    },
    /// Where a video (`length` seconds of it) cuts to another scene.
    Scenes {
        media_id: String,
        path: PathBuf,
        length: f64,
    },
    /// Where the action is in a clip's stretch of video (auto-reframe).
    Focus {
        clip: String,
        path: PathBuf,
        from: f64,
        length: f64,
    },
    /// An editing proxy of a video (`length` seconds of it), made at `output`.
    Proxy {
        media_id: String,
        path: PathBuf,
        length: f64,
        output: PathBuf,
    },
    /// A clip's loudness; with `normalize`, its volume is then set to reach -14 LUFS.
    Loudness {
        clip: String,
        path: PathBuf,
        from: f64,
        length: f64,
        normalize: bool,
    },
}

/// What long work made.
pub enum Found {
    Speech {
        speech: Speech,
        known: Arc<HashSet<String>>,
        said: Vec<Said>,
    },
    Scenes {
        media_id: String,
        cuts: Vec<f64>,
    },
    Focus {
        clip: String,
        track: Vec<Focus>,
    },
    Proxy {
        media_id: String,
        file: PathBuf,
    },
    Loudness {
        clip: String,
        normalize: bool,
        lufs: f64,
    },
}

pub enum Done {
    Probed(PathBuf, Result<Media, String>),
    /// A GIF's loop length and frame rate; `None` when it's a still.
    Looped(String, Option<(f64, f64)>),
    Svg(String, Result<(u32, u32), String>),
    Thumbnail(String, Result<Frame, String>),
    Still(StillKey, Result<Frame, String>),
    Waveform(String, Result<Waveform, String>),
    Filmstrip(String, Result<Film, String>),
    /// Something a piece of long work made, or why not.
    Found(u64, Result<Found, String>),
    /// A piece of long work is over.
    Over(u64),
    Grabbed {
        clip: String,
        at: f64,
        output: PathBuf,
        result: Result<(), String>,
    },
}

pub struct Worker {
    jobs: Sender<Job>,
    stills: Sender<Job>,
    pub done: Receiver<Done>,
}

impl Worker {
    pub fn new(ctx: egui::Context) -> Self {
        let (jobs, queue) = channel::<Job>();
        let (stills, still_queue) = channel::<Job>();
        let (finished, done) = channel();
        // One decoder handles exact preview frames. While it works, keep only the latest requested frame;
        // scrubbing across a long timeline must not queue every intermediate FFmpeg process.
        let (still_finished, still_ctx) = (finished.clone(), ctx.clone());
        std::thread::spawn(move || {
            while let Ok(mut job) = still_queue.recv() {
                while let Ok(newer) = still_queue.try_recv() {
                    job = newer;
                }
                let Job::Still {
                    key,
                    path,
                    at,
                    width,
                    height,
                    picture,
                    blend,
                } = job
                else {
                    continue;
                };
                let result =
                    ffmpeg::still(&path, at, width, height, picture).and_then(|incoming| {
                        if let Some(blend) = blend {
                            let outgoing =
                                ffmpeg::still(&blend.path, blend.at, width, height, blend.picture)?;
                            Ok(ffmpeg::crossfade_frames(
                                &outgoing,
                                &incoming,
                                blend.progress,
                                blend.transition,
                            ))
                        } else {
                            Ok(incoming)
                        }
                    });
                let result = Done::Still(key, result);
                if still_finished.send(result).is_err() {
                    break;
                }
                still_ctx.request_repaint();
            }
        });
        let queue = Arc::new(Mutex::new(queue));
        for _ in 0..3 {
            let (queue, finished, ctx) = (queue.clone(), finished.clone(), ctx.clone());
            std::thread::spawn(move || {
                loop {
                    let job = match queue.lock().map(|q| q.recv()) {
                        Ok(Ok(job)) => job,
                        _ => break,
                    };
                    let result = match job {
                        Job::Probe(path) => Done::Probed(path.clone(), ffmpeg::probe(&path)),
                        Job::Loop { media_id, path } => {
                            Done::Looped(media_id, ffmpeg::gif_loop(&path))
                        }
                        Job::Svg { media_id, path } => {
                            Done::Svg(media_id, ffmpeg::picture_size(&path))
                        }
                        Job::Thumbnail { media_id, path, at } => {
                            Done::Thumbnail(media_id, ffmpeg::thumbnail(&path, at))
                        }
                        Job::Still { .. } => continue,
                        // Reading a long file through takes a while: it gets a thread of its own, so stills don't wait.
                        Job::Waveform {
                            media_id,
                            path,
                            cache,
                        } => {
                            aside(&finished, &ctx, move || {
                                Done::Waveform(media_id, waveform::cached(&path, &cache))
                            });
                            continue;
                        }
                        Job::Filmstrip {
                            media_id,
                            path,
                            duration,
                            cache,
                        } => {
                            aside(&finished, &ctx, move || {
                                Done::Filmstrip(
                                    media_id,
                                    filmstrip::cached(&path, duration, &cache),
                                )
                            });
                            continue;
                        }
                        Job::Long { task, watch, work } => {
                            long(&finished, &ctx, task, move |found| do_long(work, &watch, found));
                            continue;
                        }
                        Job::GrabFrame { clip, at, path, source_at, output } => {
                            aside(&finished, &ctx, move || Done::Grabbed {
                                clip,
                                at,
                                result: ffmpeg::grab_frame(&path, source_at, &output),
                                output,
                            });
                            continue;
                        }
                    };
                    if finished.send(result).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
        }
        Self { jobs, stills, done }
    }

    pub fn send(&self, job: Job) {
        match job {
            job @ Job::Still { .. } => {
                let _ = self.stills.send(job);
            }
            job => {
                let _ = self.jobs.send(job);
            }
        }
    }
}

/// Runs long work on a thread of its own. It hands what it makes to what it's given, as it makes it; `Done::Over`
/// comes after that however it ends, so nothing waits for work that's gone.
fn long(finished: &Sender<Done>, ctx: &egui::Context, task: u64, work: impl FnOnce(&dyn Fn(Result<Found, String>)) + Send + 'static) {
    struct Over(Sender<Done>, egui::Context, u64);
    impl Drop for Over {
        fn drop(&mut self) {
            let _ = self.0.send(Done::Over(self.2));
            self.1.request_repaint();
        }
    }
    let over = Over(finished.clone(), ctx.clone(), task);
    std::thread::spawn(move || {
        let over = over;
        work(&|found| {
            let _ = over.0.send(Done::Found(task, found));
            over.1.request_repaint();
        });
    });
}

fn do_long(work: Work, watch: &Watch, found: &dyn Fn(Result<Found, String>)) {
    match work {
        Work::Captions { clips, known } => {
            let _turn = match transcribe::turn(watch) {
                Ok(turn) => turn,
                Err(stopped) => return found(Err(stopped)),
            };
            let total: f64 = clips.iter().map(|speech| speech.length).sum();
            let (count, mut heard) = (clips.len(), 0.0);
            for (n, speech) in clips.into_iter().enumerate() {
                if watch.stopped() {
                    return;
                }
                watch.say(if count > 1 { format!("Clip {} of {count}", n + 1) } else { String::new() });
                if count > 1 {
                    watch.progress((heard / total) as f32);
                }
                heard += speech.length;
                found(transcribe::listen(&speech, watch).map(|said| Found::Speech { known: known.clone(), said, speech }));
            }
        }
        Work::Scenes { media_id, path, length } => found(ffmpeg::scenes(&path, length, 0.3, watch).map(|cuts| Found::Scenes { media_id, cuts })),
        Work::Focus { clip, path, from, length } => found(ffmpeg::focus(&path, from, length, watch).map(|track| Found::Focus { clip, track })),
        Work::Proxy { media_id, path, length, output } => {
            found(ffmpeg::proxy(&path, length, &output, watch).map(|()| Found::Proxy { media_id, file: output }));
        }
        Work::Loudness { clip, path, from, length, normalize } => {
            found(ffmpeg::loudness(&path, from, length, watch).map(|lufs| Found::Loudness { clip, normalize, lufs }));
        }
    }
}

/// Runs something slower on a thread of its own and sends back what it makes.
fn aside(
    finished: &Sender<Done>,
    ctx: &egui::Context,
    job: impl FnOnce() -> Done + Send + 'static,
) {
    let (finished, ctx) = (finished.clone(), ctx.clone());
    std::thread::spawn(move || {
        if finished.send(job()).is_ok() {
            ctx.request_repaint();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_work_is_always_over_in_the_end() {
        let (finished, done) = channel();
        let ctx = egui::Context::default();
        long(&finished, &ctx, 7, |found| {
            found(Err("No sound".into()));
            found(Ok(Found::Scenes { media_id: "m".into(), cuts: vec![1.0] }));
        });
        let wait = || done.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(matches!(wait(), Done::Found(7, Err(error)) if error == "No sound"));
        assert!(matches!(wait(), Done::Found(7, Ok(Found::Scenes { cuts, .. })) if cuts == [1.0]));
        assert!(matches!(wait(), Done::Over(7)));
        // Even when it goes wrong halfway.
        long(&finished, &ctx, 8, |_| panic!("on purpose, for this test"));
        assert!(matches!(wait(), Done::Over(8)));
    }

    #[test]
    fn stopped_captions_end_without_listening() {
        let watch = Watch::default();
        watch.stop();
        let speech = Speech { clip: "c".into(), media_id: "m".into(), path: "Z:/nowhere.mp4".into(), from: 0.0, length: 5.0 };
        let heard = std::cell::RefCell::new(Vec::new());
        let work = Work::Captions { clips: vec![speech], known: Arc::default() };
        do_long(work, &watch, &|found| heard.borrow_mut().push(found.map(|_| ())));
        assert_eq!(heard.into_inner(), [Err(crate::watch::STOPPED.to_owned())]);
    }
}
