//! Slow work (probing files, thumbnails, preview stills, waveforms) runs on background threads; results come back on
//! a channel the editor drains every frame.

use crate::ffmpeg::{self, Frame};
use crate::filmstrip::{self, Film};
use crate::project::{Caption, Media, Picture};
use crate::transcribe;
use crate::waveform::{self, Waveform};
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
    /// Captions for `length` source seconds of `path` from `from`, for a clip at `speed` that starts at `at`.
    Transcribe {
        clip: String,
        path: PathBuf,
        from: f64,
        length: f64,
        speed: f64,
        at: f64,
    },
    /// Where a video cuts to another scene.
    Scenes {
        media_id: String,
        path: PathBuf,
    },
    /// Where the action is in a clip's stretch of video (auto-reframe).
    Focus {
        clip: String,
        path: PathBuf,
        from: f64,
        length: f64,
    },
    /// An editing proxy of a video, made at `output`.
    Proxy {
        media_id: String,
        path: PathBuf,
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

pub enum Done {
    Probed(PathBuf, Result<Media, String>),
    /// A GIF's loop length and frame rate; `None` when it's a still.
    Looped(String, Option<(f64, f64)>),
    Svg(String, Result<(u32, u32), String>),
    Thumbnail(String, Result<Frame, String>),
    Still(StillKey, Result<Frame, String>),
    Waveform(String, Result<Waveform, String>),
    Filmstrip(String, Result<Film, String>),
    /// Captions for the timeline stretch `from`..`to`.
    Captions {
        from: f64,
        to: f64,
        result: Result<Vec<Caption>, String>,
    },
    Scenes {
        media_id: String,
        result: Result<Vec<f64>, String>,
    },
    Loudness {
        clip: String,
        normalize: bool,
        result: Result<f64, String>,
    },
    Proxy {
        media_id: String,
        result: Result<PathBuf, String>,
    },
    Focus {
        clip: String,
        result: Result<Vec<crate::project::Focus>, String>,
    },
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
                        Job::Transcribe {
                            clip,
                            path,
                            from,
                            length,
                            speed,
                            at,
                        } => {
                            aside(&finished, &ctx, move || Done::Captions {
                                from: at,
                                to: at + length / speed,
                                result: transcribe::captions(&clip, &path, from, length, speed, at),
                            });
                            continue;
                        }
                        Job::Focus {
                            clip,
                            path,
                            from,
                            length,
                        } => {
                            aside(&finished, &ctx, move || Done::Focus {
                                clip,
                                result: ffmpeg::focus(&path, from, length),
                            });
                            continue;
                        }
                        Job::Proxy {
                            media_id,
                            path,
                            output,
                        } => {
                            aside(&finished, &ctx, move || Done::Proxy {
                                media_id,
                                result: ffmpeg::proxy(&path, &output).map(|()| output),
                            });
                            continue;
                        }
                        Job::Loudness {
                            clip,
                            path,
                            from,
                            length,
                            normalize,
                        } => {
                            aside(&finished, &ctx, move || Done::Loudness {
                                clip,
                                normalize,
                                result: ffmpeg::loudness(&path, from, length),
                            });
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
                        Job::Scenes { media_id, path } => {
                            aside(&finished, &ctx, move || Done::Scenes {
                                media_id,
                                result: ffmpeg::scenes(&path, 0.3),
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

/// Runs a long job on a thread of its own and sends back what it makes.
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
