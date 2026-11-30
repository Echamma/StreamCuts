//! A StreamCuts project: the media it uses and the tracks of clips that place that media in time. Times are seconds.
//! Every edit goes through a method here, so the editor, Canopy hand-offs and tests share one set of rules: clips on a
//! track never overlap, trims stay inside the source media, and every change can be undone.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Still pictures get this long when placed on the timeline.
pub const STILL_SECONDS: f64 = 5.0;
/// The shortest a clip can be trimmed to.
pub const MIN_CLIP: f64 = 0.1;

/// `value` kept between `low` and `high`, or `keep` when they've crossed, which they do when something has nowhere to
/// go: a clip already shorter than `MIN_CLIP`, a file whose length isn't known, or rounding. Use it wherever a limit
/// depends on the project: `f64::clamp` panics on crossed limits, and a panic closes all of Canopy.
pub(crate) fn within(value: f64, low: f64, high: f64, keep: f64) -> f64 {
    if low <= high { value.clamp(low, high) } else { keep }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Video,
    Audio,
    Image,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Media {
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub kind: MediaKind,
    /// Length of the source; 0 for still pictures.
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    /// Frames a second of a video; 0 when unknown (projects saved before it was read) or not a video.
    #[serde(default)]
    pub frame_rate: f64,
    #[serde(default)]
    pub attributes: Attributes,
}

/// What you note about a file, as the web StreamCuts' clip attributes: a star rating (0 unrated, up to 5), tags and
/// notes. Media searches and smart bins go by them.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Attributes {
    #[serde(default)]
    pub rating: u8,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub notes: String,
}

/// A saved Media search (the web StreamCuts' smart bins).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmartBin {
    pub id: String,
    pub name: String,
    pub query: String,
}

impl Media {
    /// Adds a tag, unless it's blank or already there (in any case). Returns whether it was added.
    pub fn add_tag(&mut self, tag: &str) -> bool {
        let tag = tag.trim();
        if tag.is_empty()
            || self
                .attributes
                .tags
                .iter()
                .any(|t| t.to_lowercase() == tag.to_lowercase())
        {
            return false;
        }
        self.attributes.tags.push(tag.to_owned());
        true
    }

    /// Whether it fits a Media search: each word in its name, notes or tags (in any case), `#tag` for a tag it has,
    /// and `3*` or `★★★` for at least that many stars. A blank search fits everything.
    pub fn matches(&self, query: &str) -> bool {
        let attributes = &self.attributes;
        let haystack = format!(
            "{}\n{}\n{}",
            self.name,
            attributes.notes,
            attributes.tags.join("\n")
        )
        .to_lowercase();
        query.split_whitespace().all(|word| {
            let stars = word
                .strip_suffix('*')
                .and_then(|n| n.parse::<u8>().ok())
                .or_else(|| {
                    word.chars()
                        .all(|c| c == '★')
                        .then(|| word.chars().count() as u8)
                });
            if let Some(stars) = stars {
                return attributes.rating >= stars;
            }
            match word.strip_prefix('#').filter(|tag| !tag.is_empty()) {
                Some(tag) => attributes
                    .tags
                    .iter()
                    .any(|t| t.to_lowercase() == tag.to_lowercase()),
                None => haystack.contains(&word.to_lowercase()),
            }
        })
    }

    /// How long an animated picture (a GIF) takes to play once: its clips loop it for as long as they last. `None` for
    /// still pictures, videos and sound.
    pub fn loop_length(&self) -> Option<f64> {
        (self.kind == MediaKind::Image && self.duration > 0.0).then_some(self.duration)
    }

    /// What the web StreamCuts' media info shows: kind, size, frame rate, length, sound, and the file's size.
    pub fn info(&self) -> String {
        let mut parts = vec![
            match self.kind {
                MediaKind::Video => "Video",
                MediaKind::Audio => "Sound",
                MediaKind::Image if self.loop_length().is_some() => "Animated picture",
                MediaKind::Image => "Picture",
            }
            .to_owned(),
        ];
        if self.kind != MediaKind::Audio {
            parts.push(format!("{}×{}", self.width, self.height));
        }
        if self.frame_rate > 0.0 {
            parts.push(format!("{} fps", (self.frame_rate * 100.0).round() / 100.0));
        }
        if let Some(length) = self.loop_length() {
            parts.push(format!("loops every {length:.2} s"));
        }
        if self.kind != MediaKind::Image {
            let seconds = self.duration.round() as u64;
            parts.push(format!(
                "{}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            ));
        }
        if self.kind == MediaKind::Video {
            parts.push(
                if self.has_audio {
                    "with sound"
                } else {
                    "no sound"
                }
                .into(),
            );
        }
        if let Ok(meta) = std::fs::metadata(&self.path) {
            parts.push(format!("{:.1} MB", meta.len() as f64 / 1_048_576.0));
        }
        parts.join(" · ")
    }
    /// How long a clip of this media can be.
    pub fn max_length(&self) -> f64 {
        if self.kind == MediaKind::Image {
            f64::INFINITY
        } else {
            self.duration
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackKind {
    Video,
    Audio,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
    pub id: String,
    pub media_id: String,
    /// Where the clip starts on the timeline.
    pub start: f64,
    /// Where in the source media the clip starts.
    pub source_in: f64,
    pub duration: f64,
    #[serde(default = "full_volume")]
    pub volume: f32,
    /// Seconds the clip takes to fade in at its start and out at its end, picture and sound.
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
    /// Crossfade from the preceding clip on this track, using that clip's unused source tail.
    #[serde(default)]
    pub crossfade_in: f64,
    #[serde(default)]
    pub crossfade_from: Option<String>,
    /// How its crossfade in looks.
    #[serde(default)]
    pub transition: Transition,
    #[serde(default)]
    pub framing: Framing,
    #[serde(default)]
    pub grade: Grade,
    #[serde(default)]
    pub effects: Effects,
    #[serde(default)]
    pub sound: Sound,
    /// A `.cube` color lookup table (a camera's log-to-Rec. 709 LUT, or a look) applied before the grade.
    #[serde(default)]
    pub lut: Option<PathBuf>,
    /// Where the action is over time (auto-reframe): a filled frame keeps its crop on it.
    #[serde(default)]
    pub follow: Vec<Focus>,
    /// The clip this one is linked to: a video clip and its sound on an audio track (Detach sound). Linked clips move,
    /// trim, split and go together, and the video clip plays no sound of its own.
    #[serde(default)]
    pub link: Option<String>,
    /// Clips that go together as one: the layers of a Short from Video Chat (the gameplay, the facecam, the chat), each
    /// a crop of the same footage. Like linked clips they move, trim, split and go together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// How fast the source plays: 2 is twice as fast (the clip covers twice the source in its length).
    #[serde(default = "normal_speed")]
    pub speed: f64,
    /// How a clip at another speed fills the project's frames.
    #[serde(default, skip_serializing_if = "Retime::is_nearest")]
    pub retime: Retime,
    /// Its sound changes pitch with its speed (Resolve's Pitch Correction off): higher sped up, lower slowed down.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pitch_shift: bool,
    /// Where its picture sits in the frame, how big, and what's cropped off (dragged on the preview).
    #[serde(default, skip_serializing_if = "Placement::is_full")]
    pub place: Placement,
}

/// Where a clip's framed picture sits in the frame, moved, resized and cropped on the preview like a picture in a photo
/// editor. The picture (frame-sized once framed) is `scale` times the frame, its middle at `x`, `y` (fractions of the
/// frame), and `crop` cuts fractions of it off its left, top, right and bottom, leaving the rest where it was.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Placement {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub crop: [f32; 4],
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            x: 0.5,
            y: 0.5,
            scale: 1.0,
            crop: [0.0; 4],
        }
    }
}

/// The smallest a placed picture gets, and the least of it a crop leaves, as fractions of the frame or picture.
pub const MIN_SCALE: f32 = 0.05;
pub const MIN_KEPT: f32 = 0.05;

impl Placement {
    /// Filling the frame as it always did: nothing moved, resized or cropped.
    pub fn is_full(&self) -> bool {
        *self == Self::default()
    }

    /// The part of the picture that shows, as fractions of the frame: left, top, right, bottom (may reach past it).
    pub fn shown(&self) -> [f32; 4] {
        let [l, t, r, b] = self.crop;
        let (left, top) = (self.x - self.scale / 2.0, self.y - self.scale / 2.0);
        [
            left + self.scale * l,
            top + self.scale * t,
            left + self.scale * (1.0 - r),
            top + self.scale * (1.0 - b),
        ]
    }

    /// Keeps it usable: not vanishingly small, and some of the picture left after cropping.
    pub fn tidy(mut self) -> Self {
        self.scale = self.scale.clamp(MIN_SCALE, 10.0);
        for c in &mut self.crop {
            *c = c.clamp(0.0, 1.0 - MIN_KEPT);
        }
        let [l, t, r, b] = &mut self.crop;
        if *l + *r > 1.0 - MIN_KEPT {
            *r = 1.0 - MIN_KEPT - *l;
        }
        if *t + *b > 1.0 - MIN_KEPT {
            *b = 1.0 - MIN_KEPT - *t;
        }
        self
    }

    /// The FFmpeg filters that cut and size a framed `width`x`height` picture this way, and where it then goes on the
    /// frame (its top-left in pixels), or None when it fills the frame unchanged.
    pub fn filter(&self, width: u32, height: u32) -> Option<(String, i64, i64)> {
        if self.is_full() {
            return None;
        }
        let [l, t, r, b] = self.crop;
        let even = |v: f32| ((v / 2.0).round() as i64 * 2).max(2);
        let (w, h) = (width as f32, height as f32);
        let (out_w, out_h) = (
            even(w * self.scale * (1.0 - l - r)),
            even(h * self.scale * (1.0 - t - b)),
        );
        let [left, top, ..] = self.shown();
        let mut chain = String::new();
        if self.crop != [0.0; 4] {
            chain.push_str(&format!(
                "crop=iw*{:.4}:ih*{:.4}:iw*{l:.4}:ih*{t:.4},",
                1.0 - l - r,
                1.0 - t - b
            ));
        }
        chain.push_str(&format!("scale={out_w}:{out_h}"));
        Some((chain, (left * w).round() as i64, (top * h).round() as i64))
    }
}

fn normal_speed() -> f64 {
    1.0
}

/// The slowest and fastest a clip can play.
pub const SPEEDS: std::ops::RangeInclusive<f64> = 0.1..=10.0;

/// A clip's color, as FFmpeg's `eq` takes it: brightness from -1 to 1 (0 leaves it), contrast and saturation as
/// multipliers (1 leaves them); then its color wheels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Grade {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    #[serde(default)]
    pub wheels: Wheels,
}

impl Default for Grade {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            wheels: Wheels::default(),
        }
    }
}

impl Grade {
    pub fn is_neutral(self) -> bool {
        self == Self::default()
    }

    pub fn filter(self) -> Option<String> {
        let eq = (self.brightness, self.contrast, self.saturation) != (0.0, 1.0, 1.0);
        let eq = eq.then(|| {
            format!(
                "eq=brightness={:.3}:contrast={:.3}:saturation={:.3}",
                self.brightness, self.contrast, self.saturation
            )
        });
        match (eq, self.wheels.filter()) {
            (Some(eq), Some(wheels)) => Some(format!("{eq},{wheels}")),
            (eq, wheels) => eq.or(wheels),
        }
    }
}

/// A clip's sound shaping, as the web StreamCuts has it: a three-band EQ in dB (a low shelf at 120 Hz, a peak at 1 kHz,
/// a high shelf at 12 kHz) and a pan from -1 (left) to 1 (right) that keeps the near side at full level.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Sound {
    pub low: f32,
    pub mid: f32,
    pub high: f32,
    pub pan: f32,
}

impl Sound {
    pub fn is_neutral(self) -> bool {
        self == Self::default()
    }

    /// FFmpeg's filters for it, on stereo sound (exports and playback both run them); `None` when it changes nothing.
    pub fn filter(self) -> Option<String> {
        let mut chain = Vec::new();
        if self.pan != 0.0 {
            // The web StreamCuts' pan law: the far side fades out, the near side stays at full level.
            let pan = self.pan.clamp(-1.0, 1.0);
            let (left, right) = ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0));
            chain.push(format!("pan=stereo|c0={left:.3}*c0|c1={right:.3}*c1"));
        }
        // The web's shelves have a slope of 1 (the Web Audio spec's), which FFmpeg takes as t=s:w=1.
        if self.low != 0.0 {
            chain.push(format!("lowshelf=f=120:t=s:w=1:g={:.2}", self.low));
        }
        if self.mid != 0.0 {
            chain.push(format!("equalizer=f=1000:t=q:w=1:g={:.2}", self.mid));
        }
        if self.high != 0.0 {
            chain.push(format!("highshelf=f=12000:t=s:w=1:g={:.2}", self.high));
        }
        (!chain.is_empty()).then(|| chain.join(","))
    }
}

/// One color wheel: a push towards a hue (`r`, `g` and `b` add up to about 0; they come from where the wheel's dot
/// sits) and a master level. All 0 leaves the picture alone.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Wheel {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub master: f32,
}

impl Wheel {
    /// The wheel's value for one channel (0 red, 1 green, 2 blue): its push there plus its master.
    fn channel(self, c: usize) -> f32 {
        self.master + [self.r, self.g, self.b][c]
    }
}

/// Lift, gamma and gain wheels, as in the web StreamCuts' color page: lift moves the shadows, gamma the midtones and
/// gain the highlights. Each channel becomes `(gain * (x + lift * (1 - x)))^(1 / gamma)`, with gain and gamma 1 plus
/// their wheel's value.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Wheels {
    pub lift: Wheel,
    pub gamma: Wheel,
    pub gain: Wheel,
}

impl Wheels {
    /// FFmpeg's `lutrgb` with each channel's curve; `None` when the wheels are at rest.
    pub fn filter(self) -> Option<String> {
        if self == Self::default() {
            return None;
        }
        let curve = |c: usize| {
            let (lift, gamma, gain) = (
                self.lift.channel(c),
                (1.0 + self.gamma.channel(c)).max(0.1),
                (1.0 + self.gain.channel(c)).max(0.0),
            );
            format!(
                "'maxval*pow(clip(({gain:.4})*(val/maxval+({lift:.4})*(1-val/maxval)),0,1),{:.4})'",
                1.0 / gamma
            )
        };
        Some(format!(
            "lutrgb=r={}:g={}:b={}",
            curve(0),
            curve(1),
            curve(2)
        ))
    }
}

/// Simple picture effects shared by preview frames, paused stills, and exports.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Effects {
    /// Gaussian blur radius in pixels at the output size.
    pub blur: f32,
    /// Unsharp strength; 0 leaves the picture alone.
    pub sharpen: f32,
    /// A tone curve preset (the web StreamCuts' tone curves); `None` leaves the tones alone.
    #[serde(default)]
    pub look: Option<Look>,
    /// Custom tone curves, after the preset.
    #[serde(default)]
    pub curves: Curves,
}

/// Where a curve's points sit across: black, quarter tones, midtones, three-quarter tones, white.
pub const CURVE_KNOTS: [f32; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

/// Tone curves, as the web StreamCuts' Curves effect has them: one for all channels (master), then one each for red,
/// green and blue. Each is how bright its five points come out (`CURVE_KNOTS` going in), joined smoothly without
/// overshooting (PCHIP, as FFmpeg's `curves` joins them with `interp=pchip`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Curves {
    pub master: [f32; 5],
    pub red: [f32; 5],
    pub green: [f32; 5],
    pub blue: [f32; 5],
}

impl Default for Curves {
    fn default() -> Self {
        Self {
            master: CURVE_KNOTS,
            red: CURVE_KNOTS,
            green: CURVE_KNOTS,
            blue: CURVE_KNOTS,
        }
    }
}

impl Curves {
    /// FFmpeg's `curves` with the channels that aren't straight; `None` when none is bent.
    pub fn filter(self) -> Option<String> {
        let channels: Vec<String> = [
            ("master", self.master),
            ("red", self.red),
            ("green", self.green),
            ("blue", self.blue),
        ]
        .into_iter()
        .filter(|(_, points)| *points != CURVE_KNOTS)
        .map(|(name, points)| {
            let points: Vec<String> = CURVE_KNOTS
                .iter()
                .zip(points)
                .map(|(x, y)| format!("{x}/{:.3}", y.clamp(0.0, 1.0)))
                .collect();
            format!("{name}='{}'", points.join(" "))
        })
        .collect();
        (!channels.is_empty()).then(|| format!("curves=interp=pchip:{}", channels.join(":")))
    }
}

/// A curve's value at `x` (0-1): monotone cubic (PCHIP) through its points at `CURVE_KNOTS`, for drawing it.
pub fn curve_at(points: &[f32; 5], x: f32) -> f32 {
    let (k, h) = (CURVE_KNOTS, 0.25f32);
    let slopes: Vec<f32> = (0..4).map(|i| (points[i + 1] - points[i]) / h).collect();
    // Fritsch-Carlson tangents: the harmonic mean of the slopes either side, flat where the curve turns.
    let mut tangents = [0.0f32; 5];
    tangents[0] = slopes[0];
    tangents[4] = slopes[3];
    for i in 1..4 {
        let (a, b) = (slopes[i - 1], slopes[i]);
        tangents[i] = if a * b <= 0.0 {
            0.0
        } else {
            2.0 * a * b / (a + b)
        };
    }
    let i = ((x.clamp(0.0, 1.0) / h) as usize).min(3);
    let t = (x.clamp(0.0, 1.0) - k[i]) / h;
    let (t2, t3) = (t * t, t * t * t);
    let y = (2.0 * t3 - 3.0 * t2 + 1.0) * points[i]
        + (t3 - 2.0 * t2 + t) * h * tangents[i]
        + (-2.0 * t3 + 3.0 * t2) * points[i + 1]
        + (t3 - t2) * h * tangents[i + 1];
    y.clamp(0.0, 1.0)
}

/// FFmpeg's `curves` presets, as named looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Look {
    Lighter,
    Darker,
    MediumContrast,
    StrongContrast,
    Vintage,
    CrossProcess,
    Negative,
}

impl Look {
    pub const ALL: [Look; 7] = [
        Look::Lighter,
        Look::Darker,
        Look::MediumContrast,
        Look::StrongContrast,
        Look::Vintage,
        Look::CrossProcess,
        Look::Negative,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Look::Lighter => "Lighter",
            Look::Darker => "Darker",
            Look::MediumContrast => "More contrast",
            Look::StrongContrast => "Strong contrast",
            Look::Vintage => "Vintage",
            Look::CrossProcess => "Cross process",
            Look::Negative => "Negative",
        }
    }

    fn preset(self) -> &'static str {
        match self {
            Look::Lighter => "lighter",
            Look::Darker => "darker",
            Look::MediumContrast => "medium_contrast",
            Look::StrongContrast => "strong_contrast",
            Look::Vintage => "vintage",
            Look::CrossProcess => "cross_process",
            Look::Negative => "negative",
        }
    }
}

impl Effects {
    pub fn is_neutral(self) -> bool {
        self.blur == 0.0
            && self.sharpen == 0.0
            && self.look.is_none()
            && self.curves == Curves::default()
    }

    pub fn filter(self) -> String {
        let mut chain = String::new();
        if let Some(look) = self.look {
            chain.push_str(&format!(",curves=preset={}", look.preset()));
        }
        if let Some(curves) = self.curves.filter() {
            chain.push_str(&format!(",{curves}"));
        }
        if self.blur > 0.0 {
            chain.push_str(&format!(",gblur=sigma={:.2}", self.blur.clamp(0.0, 20.0)));
        }
        if self.sharpen > 0.0 {
            chain.push_str(&format!(",unsharp=5:5:{:.2}", self.sharpen.clamp(0.0, 2.0)));
        }
        chain
    }
}

/// A marked moment on the timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub id: String,
    pub t: f64,
    #[serde(default)]
    pub label: String,
}

impl Project {
    /// Marks `t` (timeline seconds), unless a marker is already within a frame of it. Returns whether one was added.
    pub fn add_marker(&mut self, t: f64, label: &str) -> bool {
        let frame = 1.0 / self.fps.max(1) as f64;
        if t < 0.0 || self.markers.iter().any(|m| (m.t - t).abs() < frame) {
            return false;
        }
        let at = self.markers.partition_point(|m| m.t < t);
        self.markers.insert(
            at,
            Marker {
                id: new_id(),
                t,
                label: label.into(),
            },
        );
        true
    }

    /// Marks where a media's scene changes (source seconds) show on the timeline, in every clip that plays them.
    /// Returns how many markers were added.
    pub fn mark_scenes(&mut self, media_id: &str, cuts: &[f64]) -> usize {
        let times: Vec<f64> = self
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter(|c| c.media_id == media_id)
            .flat_map(|c| {
                cuts.iter()
                    .filter(|&&s| s > c.source_in && s < c.source_in + c.source_length())
                    .map(move |&s| c.start + (s - c.source_in) / c.speed)
            })
            .collect();
        times
            .into_iter()
            .filter(|&t| self.add_marker(t, "Scene"))
            .count()
    }

    /// The nearest marker after (or, `back`, before) `t`.
    pub fn next_marker(&self, t: f64, back: bool) -> Option<f64> {
        let frame = 0.5 / self.fps.max(1) as f64;
        if back {
            self.markers
                .iter()
                .rev()
                .map(|m| m.t)
                .find(|&m| m < t - frame)
        } else {
            self.markers.iter().map(|m| m.t).find(|&m| m > t + frame)
        }
    }
}

/// An export's file type and codecs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExportFormat {
    /// H.264 and AAC: plays anywhere, uploads anywhere.
    #[default]
    Mp4,
    /// ProRes 422 HQ and PCM in a MOV, for further editing.
    Prores,
    /// AV1 (SVT-AV1) and AAC in an MP4: smaller files at the same quality.
    Av1,
    /// Only the mixed sound, as a 48 kHz WAV stem.
    Audio,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 4] = [
        ExportFormat::Mp4,
        ExportFormat::Prores,
        ExportFormat::Av1,
        ExportFormat::Audio,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Mp4 => "MP4 (H.264)",
            ExportFormat::Prores => "ProRes (MOV)",
            ExportFormat::Av1 => "AV1 (MP4)",
            ExportFormat::Audio => "Sound only (WAV)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Mp4 | ExportFormat::Av1 => "mp4",
            ExportFormat::Prores => "mov",
            ExportFormat::Audio => "wav",
        }
    }
}

/// How a clip's picture is shown: where it sits in the frame, and its color. Export, stills and playback all draw it
/// through `filter`, so the preview is what gets exported.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Picture {
    pub framing: Framing,
    /// A filled frame's crop follows this (auto-reframe); `Framing::Fill`'s own place is then unused.
    pub follow: Option<FollowRef>,
    pub lut: Option<LutRef>,
    pub grade: Grade,
    pub effects: Effects,
}

/// How a crossfade looks: a plain dissolve, both pictures blurring through it (the outgoing one blurs as it fades out,
/// the incoming one comes into focus as it fades in), or the incoming picture arriving over the outgoing one in a
/// shape or from a side: wipes, slides, a circle, a clock hand, pixels, or a dip through white or black.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Transition {
    #[default]
    Dissolve,
    BlurThrough,
    WipeLeft,
    WipeRight,
    WipeUp,
    WipeDown,
    SlideLeft,
    SlideRight,
    SlideUp,
    SlideDown,
    SoftWipe,
    CircleOpen,
    ClockWipe,
    Pixelate,
    DipToWhite,
    DipToBlack,
}

impl Transition {
    pub const ALL: [Transition; 16] = [
        Transition::Dissolve,
        Transition::BlurThrough,
        Transition::WipeLeft,
        Transition::WipeRight,
        Transition::WipeUp,
        Transition::WipeDown,
        Transition::SlideLeft,
        Transition::SlideRight,
        Transition::SlideUp,
        Transition::SlideDown,
        Transition::SoftWipe,
        Transition::CircleOpen,
        Transition::ClockWipe,
        Transition::Pixelate,
        Transition::DipToWhite,
        Transition::DipToBlack,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Transition::Dissolve => "Dissolve",
            Transition::BlurThrough => "Blur through",
            Transition::WipeLeft => "Wipe left",
            Transition::WipeRight => "Wipe right",
            Transition::WipeUp => "Wipe up",
            Transition::WipeDown => "Wipe down",
            Transition::SlideLeft => "Slide in from the right",
            Transition::SlideRight => "Slide in from the left",
            Transition::SlideUp => "Slide in from below",
            Transition::SlideDown => "Slide in from above",
            Transition::SoftWipe => "Soft wipe",
            Transition::CircleOpen => "Circle",
            Transition::ClockWipe => "Clock wipe",
            Transition::Pixelate => "Pixelate",
            Transition::DipToWhite => "Flash (dip to white)",
            Transition::DipToBlack => "Dip to black",
        }
    }

    /// Its name in project files (and for Codex): "wipe-left", "dip-to-black".
    pub fn key(self) -> String {
        serde_json::to_value(self).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.key() == key.trim().to_lowercase())
    }

    /// The FFmpeg `xfade` transition that draws it in exports, on the incoming clip coming in over a transparent
    /// start (so whatever is under it, the outgoing clip, shows where it hasn't arrived yet). None for the dissolve and
    /// the blur-through, which fade the clip's alpha.
    pub fn xfade(self) -> Option<&'static str> {
        Some(match self {
            Transition::Dissolve | Transition::BlurThrough => return None,
            Transition::WipeLeft => "wipeleft",
            Transition::WipeRight => "wiperight",
            Transition::WipeUp => "wipeup",
            Transition::WipeDown => "wipedown",
            Transition::SlideLeft => "slideleft",
            Transition::SlideRight => "slideright",
            Transition::SlideUp => "slideup",
            Transition::SlideDown => "slidedown",
            Transition::SoftWipe => "smoothleft",
            Transition::CircleOpen => "circleopen",
            Transition::ClockWipe => "radial",
            Transition::Pixelate => "pixelize",
            Transition::DipToWhite => "fadewhite",
            Transition::DipToBlack => "fadeblack",
        })
    }
}

/// How a clip played at another speed fills the project's frames (Resolve's Retime Process). Whatever it is, exports
/// stay at the project's frame rate: sped up, frames are skipped; slowed down, there are frames to make.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Retime {
    /// The nearest source frame: sharp, but slow motion shows each frame several times.
    #[default]
    Nearest,
    /// Neighbouring frames mixed: smoother slow motion, a little soft.
    Blend,
    /// Frames made from the motion between them (FFmpeg's minterpolate): the smoothest, and slow to export.
    Flow,
}

impl Retime {
    pub const ALL: [Retime; 3] = [Retime::Nearest, Retime::Blend, Retime::Flow];

    pub fn label(self) -> &'static str {
        match self {
            Retime::Nearest => "Repeat frames (sharp)",
            Retime::Blend => "Blend frames (smoother)",
            Retime::Flow => "Optical flow (smoothest, slow to export)",
        }
    }

    pub fn is_nearest(&self) -> bool {
        *self == Retime::Nearest
    }

    /// The FFmpeg filter that brings a sped-up or slowed-down picture to `fps` frames a second.
    pub fn filter(self, fps: u32) -> String {
        match self {
            Retime::Nearest => format!("fps={fps}"),
            Retime::Blend => format!("framerate=fps={fps}"),
            Retime::Flow => format!("minterpolate=fps={fps}:mi_mode=mci:mc_mode=aobmc:me_mode=bidir:vsbmc=1"),
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// How blurred a blur-through gets at its blurriest: a Gaussian this fraction of the frame's height across.
pub const BLUR_THROUGH: f32 = 0.02;

/// Where the action is at source time `t`: `x` and `y` from 0 to 1 across and down the picture.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Focus {
    pub t: f64,
    pub x: f32,
    pub y: f32,
}

/// The focus tracks clips follow this run, so a `Picture` (which is `Copy`) can name one by number.
static FOLLOWS: Mutex<Vec<std::sync::Arc<Vec<Focus>>>> = Mutex::new(Vec::new());

/// A focus track, by its number in this run's list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FollowRef(usize);

impl FollowRef {
    pub fn of(track: &[Focus]) -> Self {
        let mut follows = FOLLOWS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self(
            follows
                .iter()
                .position(|f| f.as_slice() == track)
                .unwrap_or_else(|| {
                    follows.push(std::sync::Arc::new(track.to_vec()));
                    follows.len() - 1
                }),
        )
    }

    pub fn track(self) -> std::sync::Arc<Vec<Focus>> {
        FOLLOWS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())[self.0]
            .clone()
    }
}

/// A focus track as an FFmpeg expression of a filter's frame time `t`: straight between its points, level before the
/// first and after the last. `origin` is the source time of the filter's first frame, and `rate` how many source
/// seconds a second of its frames covers (the clip's speed, once `setpts` has paced it).
fn focus_expression(
    track: &[Focus],
    origin: f64,
    rate: f64,
    value: impl Fn(&Focus) -> f32,
) -> String {
    let at = |focus: &Focus| (focus.t - origin) / rate.max(1e-6);
    let (first, last) = (&track[0], &track[track.len() - 1]);
    let mut terms = vec![format!("{:.4}*lt(t,{:.3})", value(first), at(first))];
    for pair in track.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let (from, to) = (at(a), at(b));
        if to <= 0.0 || to <= from {
            continue;
        }
        let slope = (value(b) - value(a)) as f64 / (to - from);
        terms.push(format!(
            "({:.4}+{slope:.6}*(t-({from:.3})))*gte(t,{from:.3})*lt(t,{to:.3})",
            value(a)
        ));
    }
    terms.push(format!("{:.4}*gte(t,{:.3})", value(last), at(last)));
    terms.join("+")
}

/// Fills a `width`x`height` frame like `Framing::Fill`, the crop's middle on the focus as it moves (or as near as the
/// picture's edges allow).
fn follow_filter(track: &[Focus], width: u32, height: u32, origin: f64, rate: f64) -> String {
    let (x, y) = (
        focus_expression(track, origin, rate, |f| f.x),
        focus_expression(track, origin, rate, |f| f.y),
    );
    format!(
        "scale={width}:{height}:force_original_aspect_ratio=increase,crop={width}:{height}:'clip(({x})*iw-ow/2,0,iw-ow)':'clip(({y})*ih-oh/2,0,ih-oh)'"
    )
}

/// Keeps the fewest points that stay within `tolerance` of the track (Ramer-Douglas-Peucker), loosening it until at
/// most `most` are left, so the crop expression stays short.
pub fn simplify_track(track: &[Focus], tolerance: f32, most: usize) -> Vec<Focus> {
    fn keep(track: &[Focus], tolerance: f32, kept: &mut Vec<bool>, from: usize, to: usize) {
        let (a, b) = (track[from], track[to]);
        let mut worst = (0.0f32, from);
        for (i, p) in track.iter().enumerate().take(to).skip(from + 1) {
            let k = if b.t > a.t {
                ((p.t - a.t) / (b.t - a.t)) as f32
            } else {
                0.0
            };
            let off = (a.x + (b.x - a.x) * k - p.x)
                .abs()
                .max((a.y + (b.y - a.y) * k - p.y).abs());
            if off > worst.0 {
                worst = (off, i);
            }
        }
        if worst.0 > tolerance {
            kept[worst.1] = true;
            keep(track, tolerance, kept, from, worst.1);
            keep(track, tolerance, kept, worst.1, to);
        }
    }
    if track.len() <= 2 {
        return track.to_vec();
    }
    let mut tolerance = tolerance;
    loop {
        let mut kept = vec![false; track.len()];
        (kept[0], kept[track.len() - 1]) = (true, true);
        keep(track, tolerance, &mut kept, 0, track.len() - 1);
        let out: Vec<Focus> = track
            .iter()
            .zip(&kept)
            .filter(|(_, k)| **k)
            .map(|(f, _)| *f)
            .collect();
        if out.len() <= most.max(2) {
            return out;
        }
        tolerance *= 1.5;
    }
}

/// The LUT files clips use this run, so a `Picture` (which is `Copy`, and goes to the worker and to FFmpeg command
/// lines) can name one by number.
static LUTS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// A LUT file, by its number in this run's list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LutRef(usize);

impl LutRef {
    pub fn of(path: &Path) -> Self {
        let mut luts = LUTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        Self(luts.iter().position(|p| p == path).unwrap_or_else(|| {
            luts.push(path.to_owned());
            luts.len() - 1
        }))
    }

    pub fn path(self) -> PathBuf {
        LUTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())[self.0].clone()
    }
}

/// A file path as an FFmpeg filter option inside a filter graph: forward slashes, and the characters options and
/// graphs give meaning to (a drive's colon, commas, brackets) escaped for both.
pub fn filter_path(path: &Path) -> String {
    let mut out = String::new();
    for c in path.to_string_lossy().chars() {
        match c {
            '\\' => out.push('/'),
            // Escaped for the option (a backslash), and that backslash escaped for the graph.
            ':' | '\'' => {
                out.push_str("\\\\");
                out.push(c);
            }
            ',' | ';' | '[' | ']' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

impl Picture {
    pub fn filter(self, width: u32, height: u32) -> String {
        self.filter_at(width, height, 0.0, 1.0)
    }

    /// The filters for frames from source time `origin` on, each second of them covering `rate` seconds of source (a
    /// moving crop needs to know when each frame is).
    pub fn filter_at(self, width: u32, height: u32, origin: f64, rate: f64) -> String {
        let mut color = match (self.framing, self.follow.map(FollowRef::track)) {
            (Framing::Fill { .. }, Some(track)) if !track.is_empty() => {
                follow_filter(&track, width, height, origin, rate)
            }
            (framing, _) => framing.filter(width, height),
        };
        // The LUT first (it turns a camera's log footage into normal color), then the grade. A LUT file that's gone is
        // left out rather than failing every picture.
        if let Some(lut) = self.lut.map(LutRef::path).filter(|path| path.is_file()) {
            color.push_str(&format!(",lut3d=file={}", filter_path(&lut)));
        }
        if let Some(grade) = self.grade.filter() {
            color.push_str(&format!(",{grade}"));
        }
        format!("{color}{}", self.effects.filter())
    }
}

/// How a picture sits in the frame when their shapes differ (16:9 footage in a 9:16 short).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum Framing {
    /// All of it, with black bars.
    #[default]
    Fit,
    /// Filling the frame, cropped. `x` and `y` pick the part that stays: 0 is the left (top) edge, 1 the right (bottom).
    Fill { x: f32, y: f32 },
}

impl Framing {
    /// The FFmpeg filters that put a picture into a `width`x`height` frame this way.
    pub fn filter(self, width: u32, height: u32) -> String {
        match self {
            // The bars are see-through, so a picture or video of another shape shows the tracks under it there (over
            // black when there's nothing under it).
            Framing::Fit => format!(
                "scale={width}:{height}:force_original_aspect_ratio=decrease,format=yuva420p,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color=black@0"
            ),
            Framing::Fill { x, y } => format!(
                "scale={width}:{height}:force_original_aspect_ratio=increase,crop={width}:{height}:(iw-ow)*{:.3}:(ih-oh)*{:.3}",
                x.clamp(0.0, 1.0),
                y.clamp(0.0, 1.0)
            ),
        }
    }
}

fn full_volume() -> f32 {
    1.0
}

impl Clip {
    pub fn end(&self) -> f64 {
        self.start + self.duration
    }
    /// The source time shown at timeline time `t`.
    pub fn source_time(&self, t: f64) -> f64 {
        self.source_in + (t - self.start) * self.speed
    }
    /// How much of the source the clip covers, in source seconds.
    pub fn source_length(&self) -> f64 {
        self.duration * self.speed
    }
    pub fn contains(&self, t: f64) -> bool {
        t >= self.start && t < self.end()
    }
    pub fn picture(&self) -> Picture {
        let follow = (!self.follow.is_empty()).then(|| FollowRef::of(&self.follow));
        Picture {
            framing: self.framing,
            follow,
            lut: self.lut.as_deref().map(LutRef::of),
            grade: self.grade,
            effects: self.effects,
        }
    }
    /// How far faded in the clip is at timeline time `t`: 0 is black (silent), 1 is full.
    pub fn fade_at(&self, t: f64) -> f64 {
        let fade_in = if self.fade_in > 0.0 {
            (t - self.start) / self.fade_in
        } else {
            1.0
        };
        let fade_out = if self.fade_out > 0.0 {
            (self.end() - t) / self.fade_out
        } else {
            1.0
        };
        fade_in.min(fade_out).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    pub kind: TrackKind,
    pub name: String,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub hidden: bool,
    /// Locked tracks keep their clips as they are: nothing on them can be picked, moved, trimmed or dropped onto.
    #[serde(default)]
    pub locked: bool,
    pub clips: Vec<Clip>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub version: u32,
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub media: Vec<Media>,
    /// Top to bottom as the timeline shows them: video tracks first (the top one is in front), then audio.
    pub tracks: Vec<Track>,
    /// Captions in timeline time, in order. They stay put when clips move.
    #[serde(default)]
    pub captions: Vec<Caption>,
    /// Text placed on the picture for a while: titles, labels, end cards.
    #[serde(default)]
    pub titles: Vec<Title>,
    /// Moments marked on the timeline, in order: by hand (M) or by scene detection.
    #[serde(default)]
    pub markers: Vec<Marker>,
    /// Parts of the picture blurred for a while (a face, a name, a screen), over every track but under titles and
    /// captions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blurs: Vec<Blur>,
    /// Saved Media searches.
    #[serde(default)]
    pub smart_bins: Vec<SmartBin>,
    /// Exports even out the loudness to what social video expects (-14 LUFS).
    #[serde(default)]
    pub even_loudness: bool,
    /// What Export makes (the web StreamCuts' Deliver page offers the same).
    #[serde(default)]
    pub export_format: ExportFormat,
    /// The gap under captions, as a fraction of the frame's height (shorts often want them higher).
    #[serde(default = "caption_gap")]
    pub caption_bottom: f32,
    /// Where the middle of captions sits across the frame (0 left, 1 right), and their text size as a fraction of the
    /// frame's height.
    #[serde(default = "middle")]
    pub caption_x: f32,
    #[serde(default = "caption_size")]
    pub caption_size: f32,
    /// Captions light up each word as it's said (the web StreamCuts' word-by-word captions), where they have word times.
    #[serde(default)]
    pub caption_words: bool,
    /// Where the project came from, when another app made it: a Short handed over from Video Chat is
    /// `videochat:<project>:<start>-<end>`, so handing it over again opens this edit instead of starting another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default)]
    pub saved_at: u64,
}

/// A box of the picture blurred from `start` to `end`: `x`, `y` its top-left corner and `w`, `h` its size, each a part
/// of the frame (0-1), and how strongly (0-1). Exports blur it with FFmpeg's gblur; the preview blurs the same box.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Blur {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default = "blur_strength")]
    pub strength: f32,
    /// The video track (by id) it blurs, with every track under it: what's on tracks above stays sharp. None (or a
    /// track that's gone) blurs every track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
}

fn blur_strength() -> f32 {
    0.5
}

/// A blur box can't get smaller than this part of the frame.
pub const SMALLEST_BLUR: f32 = 0.02;

impl Blur {
    /// The box in pixels of a `width` x `height` frame: even numbers (for 4:2:0 video), at least 2, inside the frame.
    pub fn pixels(&self, width: u32, height: u32) -> (u32, u32, u32, u32) {
        let even_down = |v: f32, most: u32| ((v.max(0.0) as u32) / 2 * 2).min(most.saturating_sub(2) / 2 * 2);
        let even_up = |v: f32, most: u32| (((v.max(0.0).ceil() as u32) + 1) / 2 * 2).min(most / 2 * 2);
        let (x0, y0) = (even_down(self.x * width as f32, width), even_down(self.y * height as f32, height));
        let x1 = even_up((self.x + self.w) * width as f32, width).max(x0 + 2);
        let y1 = even_up((self.y + self.h) * height as f32, height).max(y0 + 2);
        (x0, y0, x1 - x0, y1 - y0)
    }

    /// How far it blurs, as a Gaussian's sigma in pixels of a frame `height` tall (strength 1 is 4% of the height).
    pub fn sigma(&self, height: u32) -> f32 {
        self.strength.clamp(0.05, 1.0) * 0.04 * height as f32
    }

    /// Kept inside the frame and no smaller than [`SMALLEST_BLUR`].
    pub fn tidy(&mut self) {
        self.w = self.w.clamp(SMALLEST_BLUR, 1.0);
        self.h = self.h.clamp(SMALLEST_BLUR, 1.0);
        self.x = self.x.clamp(0.0, 1.0 - self.w);
        self.y = self.y.clamp(0.0, 1.0 - self.h);
        self.strength = self.strength.clamp(0.05, 1.0);
    }

    pub fn shows_at(&self, t: f64) -> bool {
        t >= self.start && t < self.end
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Title {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// Where the middle of the text sits, from the top (0) to the bottom (1) of the frame, and from its left (0) to its
    /// right (1).
    #[serde(default = "middle")]
    pub y: f32,
    #[serde(default = "middle")]
    pub x: f32,
    /// Text size as a fraction of the frame's height.
    #[serde(default = "title_size")]
    pub size: f32,
    /// Which text track it sits on in the timeline (0 is the first): titles at the same time go on separate ones.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub row: usize,
    /// An animated template (slam, wave, lower third...): drawn by `template` instead of as plain text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<crate::template::Look>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forma: Option<crate::template::FormaTitle>,
}

impl Title {
    pub fn animated(&self) -> bool {
        self.look.is_some() || self.forma.is_some()
    }
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn caption_gap() -> f32 {
    0.08
}

pub fn caption_size() -> f32 {
    0.055
}

fn middle() -> f32 {
    0.5
}

fn title_size() -> f32 {
    0.09
}

/// A line of captions: shown from `start` to `end` on the timeline, with each word's timing for styles that follow
/// the speech.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Caption {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub text: String,
    #[serde(default)]
    pub words: Vec<Word>,
    /// The clip whose speech it is; it moves with that clip. Without one, it goes with whatever clip it sits inside.
    #[serde(default)]
    pub clip: Option<String>,
}

/// Where each word of `text` is (each run of anything but whitespace), as byte ranges.
pub fn word_spans(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut spans = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        match (c.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(from)) => {
                spans.push(from..i);
                start = None;
            }
            _ => {}
        }
    }
    spans.extend(start.map(|from| from..text.len()));
    spans
}

impl Caption {
    /// Which of its words is being said at `t`: each from its start until the next one's, the last until the caption
    /// ends. `None` before the first, or when its word times don't match its text word for word.
    pub fn word_at(&self, t: f64) -> Option<usize> {
        if self.words.is_empty()
            || self.words.len() != word_spans(&self.text).len()
            || t >= self.end
        {
            return None;
        }
        self.words.iter().rposition(|w| w.start <= t)
    }

    /// Whether this caption goes with `clip_id`, a clip that covered `from`..`to`.
    fn belongs_to(&self, clip_id: &str, from: f64, to: f64) -> bool {
        match &self.clip {
            Some(clip) => clip == clip_id,
            None => self.start >= from - 1e-6 && self.end <= to + 1e-6,
        }
    }

    fn shift(&mut self, by: f64) {
        self.start += by;
        self.end += by;
        for word in &mut self.words {
            word.start += by;
            word.end += by;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

/// A clip found on the timeline, with where it lives.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipRef {
    pub track: usize,
    pub index: usize,
}

pub fn new_id() -> String {
    canopy_ui::canopy_core::spaces::new_id()
}

impl Project {
    pub fn new(name: &str) -> Self {
        Project {
            version: 1,
            id: new_id(),
            name: name.to_string(),
            width: 1920,
            height: 1080,
            fps: 30,
            media: Vec::new(),
            tracks: vec![
                Track {
                    id: new_id(),
                    kind: TrackKind::Video,
                    name: "Video 1".into(),
                    muted: false,
                    hidden: false,
                    locked: false,
                    clips: Vec::new(),
                },
                Track {
                    id: new_id(),
                    kind: TrackKind::Audio,
                    name: "Audio 1".into(),
                    muted: false,
                    hidden: false,
                    locked: false,
                    clips: Vec::new(),
                },
            ],
            captions: Vec::new(),
            markers: Vec::new(),
            smart_bins: Vec::new(),
            titles: Vec::new(),
            blurs: Vec::new(),
            even_loudness: false,
            export_format: ExportFormat::default(),
            caption_bottom: caption_gap(),
            caption_x: middle(),
            caption_size: caption_size(),
            caption_words: false,
            origin: None,
            saved_at: 0,
        }
    }

    /// Adds a three-second title in the middle of the frame at `at` and returns its id.
    pub fn add_title(&mut self, at: f64) -> String {
        let title = Title {
            id: new_id(),
            start: at,
            end: at + 3.0,
            text: "Your title".into(),
            y: middle(),
            x: middle(),
            size: title_size(),
            row: 0,
            look: None,
            forma: None,
        };
        let id = title.id.clone();
        // On the first text track that's free for its whole time, or a new one below the others.
        self.settle_title_rows();
        let rows = self.title_rows();
        let taken = |row: usize| {
            self.titles
                .iter()
                .zip(&rows)
                .any(|(t, r)| *r == row && t.start < title.end && title.start < t.end)
        };
        let row = (0..).find(|row| !taken(*row)).unwrap_or(0);
        self.titles.push(Title { row, ..title });
        self.titles.sort_by(|a, b| a.start.total_cmp(&b.start));
        id
    }

    /// The text track each title is shown on, in `titles`' order. A title keeps its own `row` unless another one
    /// there overlaps it in time; then it goes on the first track that's free. Tracks nothing is on close up, so the
    /// numbers run from 0 with no gaps.
    pub fn title_rows(&self) -> Vec<usize> {
        // Empty tracks close up first, so titles that stay where they are keep their place on the screen.
        let mut used: Vec<usize> = self.titles.iter().map(|t| t.row).collect();
        used.sort_unstable();
        used.dedup();
        let mut rows: Vec<usize> = self
            .titles
            .iter()
            .map(|t| used.binary_search(&t.row).unwrap_or(0))
            .collect();
        let mut order: Vec<usize> = (0..self.titles.len()).collect();
        order.sort_by(|&a, &b| {
            rows[a]
                .cmp(&rows[b])
                .then(self.titles[a].start.total_cmp(&self.titles[b].start))
        });
        // Those that fit stay; the ones in the way of an earlier title on their track move once the others are down.
        let mut placed: Vec<usize> = Vec::new();
        let mut bumped = Vec::new();
        let fits = |placed: &[usize], rows: &[usize], i: usize, row: usize| {
            let t = &self.titles[i];
            !placed.iter().any(|&j| {
                rows[j] == row && self.titles[j].start < t.end && t.start < self.titles[j].end
            })
        };
        for i in order {
            if fits(&placed, &rows, i, rows[i]) {
                placed.push(i);
            } else {
                bumped.push(i);
            }
        }
        for i in bumped {
            rows[i] = (0..).find(|&r| fits(&placed, &rows, i, r)).unwrap_or(0);
            placed.push(i);
        }
        rows
    }

    /// Blurs the whole picture from `start` to `end` (the box is then dragged on the preview to blur just part of it):
    /// video track `track` and those under it, or every track.
    pub fn add_blur(&mut self, start: f64, end: f64, track: Option<String>) -> String {
        let id = new_id();
        let start = start.max(0.0);
        self.blurs.push(Blur { id: id.clone(), start, end: end.max(start + 0.1), x: 0.0, y: 0.0, w: 1.0, h: 1.0, strength: blur_strength(), track });
        self.blurs.sort_by(|a, b| a.start.total_cmp(&b.start));
        id
    }

    pub fn blur_mut(&mut self, id: &str) -> Option<&mut Blur> {
        self.blurs.iter_mut().find(|b| b.id == id)
    }

    /// The index of the video track a blur blurs (with those under it), or None when it blurs every track.
    pub fn blur_track(&self, blur: &Blur) -> Option<usize> {
        let id = blur.track.as_deref()?;
        self.tracks.iter().position(|t| t.id == id && t.kind == TrackKind::Video)
    }

    /// Stores where `title_rows` shows each title, so titles stay on their tracks from then on.
    pub fn settle_title_rows(&mut self) {
        let rows = self.title_rows();
        for (title, row) in self.titles.iter_mut().zip(rows) {
            title.row = row;
        }
    }

    pub fn title_mut(&mut self, id: &str) -> Option<&mut Title> {
        self.titles.iter_mut().find(|t| t.id == id)
    }

    /// Whether there is any text to put on the picture.
    /// Whether there are captions or plain titles (templates are drawn on their own).
    pub fn has_text(&self) -> bool {
        !self.captions.is_empty() || self.titles.iter().any(|t| !t.animated())
    }

    /// Puts new captions for the stretch `from`..`to` of the timeline, replacing the ones there.
    pub fn add_captions(&mut self, from: f64, to: f64, captions: Vec<Caption>) {
        self.captions.retain(|c| c.end <= from || c.start >= to);
        self.captions.extend(captions);
        self.captions.sort_by(|a, b| a.start.total_cmp(&b.start));
    }

    /// The caption showing at timeline time `t`.
    pub fn caption_at(&self, t: f64) -> Option<&Caption> {
        self.captions.iter().find(|c| t >= c.start && t < c.end)
    }

    /// Takes media out of the project, if no clip uses it.
    pub fn remove_media(&mut self, id: &str) -> bool {
        let used = self
            .tracks
            .iter()
            .any(|t| t.clips.iter().any(|c| c.media_id == id));
        let before = self.media.len();
        if !used {
            self.media.retain(|m| m.id != id);
        }
        self.media.len() < before
    }

    /// How many clips on the timeline use this media.
    pub fn clips_using(&self, id: &str) -> usize {
        self.tracks
            .iter()
            .map(|t| t.clips.iter().filter(|c| c.media_id == id).count())
            .sum()
    }

    /// Takes media out of the project with every clip that uses it (and the clips linked to those) and the captions
    /// of those clips. The file itself stays where it is. Returns how many clips went, or None if there's no such media.
    pub fn remove_media_with_clips(&mut self, id: &str) -> Option<usize> {
        if !self.media.iter().any(|m| m.id == id) {
            return None;
        }
        let using: Vec<String> = self
            .tracks
            .iter()
            .flat_map(|t| {
                t.clips
                    .iter()
                    .filter(|c| c.media_id == id)
                    .map(|c| c.id.clone())
            })
            .collect();
        let gone = self.with_linked(&using);
        self.captions
            .retain(|c| !c.clip.as_ref().is_some_and(|clip| gone.contains(clip)));
        let removed = self.delete(&gone);
        self.media.retain(|m| m.id != id);
        Some(removed)
    }

    /// Media the timeline uses whose file isn't where the project says it is.
    pub fn missing_media(&self) -> Vec<&Media> {
        let used: Vec<&str> = self
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter().map(|c| c.media_id.as_str()))
            .collect();
        self.media
            .iter()
            .filter(|m| used.contains(&m.id.as_str()) && !m.path.is_file())
            .collect()
    }

    pub fn media(&self, id: &str) -> Option<&Media> {
        self.media.iter().find(|m| m.id == id)
    }

    /// The end of the last clip.
    /// Where the last clip or title ends: a title after the clips shows over black (an end card).
    pub fn duration(&self) -> f64 {
        let clips = self
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter().map(Clip::end))
            .fold(0.0, f64::max);
        self.titles.iter().map(|t| t.end).fold(clips, f64::max)
    }

    pub fn find(&self, clip_id: &str) -> Option<ClipRef> {
        self.tracks.iter().enumerate().find_map(|(track, t)| {
            t.clips
                .iter()
                .position(|c| c.id == clip_id)
                .map(|index| ClipRef { track, index })
        })
    }

    pub fn clip(&self, clip_id: &str) -> Option<&Clip> {
        self.find(clip_id)
            .map(|r| &self.tracks[r.track].clips[r.index])
    }

    pub fn clip_mut(&mut self, clip_id: &str) -> Option<&mut Clip> {
        self.find(clip_id)
            .map(|r| &mut self.tracks[r.track].clips[r.index])
    }

    /// The most this clip can crossfade from its immediate predecessor without reaching past the old source.
    pub fn crossfade_limit(&self, clip_id: &str) -> f64 {
        let Some(at) = self.find(clip_id) else {
            return 0.0;
        };
        if self.tracks[at.track].kind != TrackKind::Video || at.index == 0 {
            return 0.0;
        }
        let incoming = &self.tracks[at.track].clips[at.index];
        let outgoing = &self.tracks[at.track].clips[at.index - 1];
        if (outgoing.end() - incoming.start).abs() > 0.002 {
            return 0.0;
        }
        let Some(media) = self.media(&outgoing.media_id) else {
            return 0.0;
        };
        if media.kind != MediaKind::Video
            || self
                .media(&incoming.media_id)
                .is_none_or(|m| m.kind != MediaKind::Video)
        {
            return 0.0;
        }
        let tail =
            (media.max_length() - outgoing.source_in - outgoing.source_length()) / outgoing.speed;
        tail.max(0.0)
            .min(incoming.duration)
            .min(outgoing.duration)
            .min(3.0)
    }

    pub fn crossfade_before(&self, clip_id: &str) -> Option<(&Clip, f64)> {
        let at = self.find(clip_id)?;
        if at.index == 0 {
            return None;
        }
        let incoming = &self.tracks[at.track].clips[at.index];
        let outgoing = &self.tracks[at.track].clips[at.index - 1];
        if incoming.crossfade_from.as_deref() != Some(outgoing.id.as_str()) {
            return None;
        }
        let duration = incoming.crossfade_in.min(self.crossfade_limit(clip_id));
        (duration > 0.0).then_some((outgoing, duration))
    }

    pub fn set_crossfade(&mut self, clip_id: &str, seconds: f64) {
        let Some(at) = self.find(clip_id) else { return };
        let duration = seconds.clamp(0.0, self.crossfade_limit(clip_id));
        let from = (duration > 0.0).then(|| self.tracks[at.track].clips[at.index - 1].id.clone());
        let clip = &mut self.tracks[at.track].clips[at.index];
        clip.crossfade_in = duration;
        clip.crossfade_from = from;
    }

    /// How the crossfade out of `clip_id` into the next clip looks (the next clip's transition), if it has one.
    pub fn transition_after(&self, clip_id: &str) -> Option<Transition> {
        let at = self.find(clip_id)?;
        let next = self.tracks[at.track].clips.get(at.index + 1)?;
        self.crossfade_before(&next.id).map(|_| next.transition)
    }

    pub fn crossfade_after(&self, clip_id: &str) -> f64 {
        let Some(at) = self.find(clip_id) else {
            return 0.0;
        };
        self.tracks[at.track]
            .clips
            .get(at.index + 1)
            .and_then(|next| self.crossfade_before(&next.id).map(|(_, d)| d))
            .unwrap_or(0.0)
    }

    /// The two clips that should be blended at `t`, if the visible clip is entering with a crossfade.
    pub fn crossfade_at(&self, t: f64) -> Option<(&Clip, &Media, &Clip, &Media, f64)> {
        let (incoming, incoming_media) = self.front_clip(t)?;
        let (outgoing, duration) = self.crossfade_before(&incoming.id)?;
        if t >= incoming.start + duration {
            return None;
        }
        let outgoing_media = self.media(&outgoing.media_id)?;
        Some((
            outgoing,
            outgoing_media,
            incoming,
            incoming_media,
            (t - incoming.start) / duration,
        ))
    }

    /// Adds media, or returns the one already added from the same file.
    pub fn add_media(&mut self, media: Media) -> String {
        if let Some(existing) = self.media.iter().find(|m| m.path == media.path) {
            return existing.id.clone();
        }
        let id = media.id.clone();
        self.media.push(media);
        id
    }

    /// Makes media that was saved as something else the picture it is: before StreamCuts could draw SVGs, it took them
    /// for videos of no length. Their clips were slivers, as short as clips go; each now shows for as long as a newly
    /// placed picture does, or until the next clip. Returns whether it changed.
    pub fn make_picture(&mut self, media_id: &str, width: u32, height: u32) -> bool {
        let Some(media) = self
            .media
            .iter_mut()
            .find(|m| m.id == media_id && m.kind != MediaKind::Image)
        else {
            return false;
        };
        media.kind = MediaKind::Image;
        (media.width, media.height) = (width, height);
        (media.duration, media.frame_rate, media.has_audio) = (0.0, 0.0, false);
        let mut slivers = Vec::new();
        for clip in self
            .tracks
            .iter_mut()
            .flat_map(|track| &mut track.clips)
            .filter(|c| c.media_id == media_id)
        {
            // A picture is the same all the way through, and plays at no speed.
            (clip.source_in, clip.speed) = (0.0, 1.0);
            if clip.duration < MIN_CLIP + 1e-6 {
                slivers.push((clip.id.clone(), clip.start + STILL_SECONDS));
            }
        }
        for (id, end) in slivers {
            self.trim_end_alone(&id, end);
        }
        true
    }

    /// The track kind a medium's clips go on.
    pub fn track_kind_for(kind: MediaKind) -> TrackKind {
        if kind == MediaKind::Audio {
            TrackKind::Audio
        } else {
            TrackKind::Video
        }
    }

    /// The first track of a kind, adding one if the project has none.
    pub fn track_of_kind(&mut self, kind: TrackKind) -> usize {
        if let Some(index) = self.tracks.iter().position(|t| t.kind == kind) {
            return index;
        }
        self.add_track(kind)
    }

    /// Adds a track: a video track goes above the others (in front), an audio track at the bottom.
    pub fn add_track(&mut self, kind: TrackKind) -> usize {
        let count = self.tracks.iter().filter(|t| t.kind == kind).count();
        let name = match kind {
            TrackKind::Video => format!("Video {}", count + 1),
            TrackKind::Audio => format!("Audio {}", count + 1),
        };
        let track = Track {
            id: new_id(),
            kind,
            name,
            muted: false,
            hidden: false,
            locked: false,
            clips: Vec::new(),
        };
        match kind {
            TrackKind::Video => {
                self.tracks.insert(0, track);
                0
            }
            TrackKind::Audio => {
                self.tracks.push(track);
                self.tracks.len() - 1
            }
        }
    }

    fn overlaps(track: &Track, start: f64, end: f64, ignore: Option<&str>) -> bool {
        track.clips.iter().any(|c| {
            Some(c.id.as_str()) != ignore && start < c.end() - 1e-9 && end > c.start + 1e-9
        })
    }

    /// The earliest start at or after `at` where a clip this long fits on the track.
    pub fn free_start(&self, track: usize, at: f64, duration: f64, ignore: Option<&str>) -> f64 {
        let mut start = at.max(0.0);
        let mut clips: Vec<&Clip> = self.tracks[track]
            .clips
            .iter()
            .filter(|c| Some(c.id.as_str()) != ignore)
            .collect();
        clips.sort_by(|a, b| a.start.total_cmp(&b.start));
        for clip in clips {
            if start + duration <= clip.start + 1e-9 {
                break;
            }
            if start < clip.end() {
                start = start.max(clip.end());
            }
        }
        start
    }

    /// Places a clip of the media on a track at `at` (or the first free spot after it). Returns the clip's id.
    pub fn place(&mut self, media_id: &str, track: Option<usize>, at: f64) -> Option<String> {
        let media = self.media(media_id)?.clone();
        let kind = Self::track_kind_for(media.kind);
        let track = match track {
            Some(t) if self.tracks.get(t).map(|t| t.kind) == Some(kind) => t,
            _ => self.track_of_kind(kind),
        };
        let duration = if media.kind == MediaKind::Image {
            STILL_SECONDS
        } else {
            media.duration.max(MIN_CLIP)
        };
        let start = self.free_start(track, at, duration, None);
        let clip = Self::new_clip(&media, start, duration);
        let id = clip.id.clone();
        self.tracks[track].clips.push(clip);
        self.sort_track(track);
        Some(id)
    }

    /// Puts a clip of the media where the pointer let go of it: at `at` on the track (or the first of its kind) when
    /// it fits there; on top of other clips, in at the nearest cut, with everything after moving later to make room
    /// (see `land`). Returns the clip's id and how it landed.
    pub fn place_at(&mut self, media_id: &str, track: Option<usize>, at: f64) -> Option<(String, Landing)> {
        let media = self.media(media_id)?.clone();
        let kind = Self::track_kind_for(media.kind);
        let track = match track {
            Some(t) if self.tracks.get(t).map(|t| t.kind) == Some(kind) => t,
            _ => self.track_of_kind(kind),
        };
        if self.tracks[track].locked {
            return None;
        }
        let duration = if media.kind == MediaKind::Image { STILL_SECONDS } else { media.duration.max(MIN_CLIP) };
        let clip = Self::new_clip(&media, at.max(0.0), duration);
        let id = clip.id.clone();
        let landing = self.land(vec![(track, clip)], Vec::new())?;
        Some((id, landing))
    }

    /// A picture grabbed from a frame of the clip `from` (`media_id`), put in front of it: at `at`, on a free video
    /// track above `from`'s (a new one when there's none), half the frame wide in the middle so it's plain to see
    /// that it can be moved, and colored like `from`. Returns its id.
    pub fn place_grab(&mut self, media_id: &str, from: &str, at: f64) -> Option<String> {
        let media = self.media(media_id)?.clone();
        let source = self.clip(from)?.clone();
        let main = self.find(from)?.track;
        let start = at.max(0.0);
        let track = crate::autoedit::free_track(self, TrackKind::Video, start, start + STILL_SECONDS, Some(main));
        let mut clip = Self::new_clip(&media, start, STILL_SECONDS);
        clip.place = crate::autoedit::overlay_place(self, &media, 0.5, 0.5, 0.5);
        (clip.grade, clip.lut, clip.effects) = (source.grade, source.lut, source.effects);
        let id = clip.id.clone();
        self.tracks[track].clips.push(clip);
        self.sort_track(track);
        Some(id)
    }

    /// A grabbed frame laid exactly over the clip it came from, to be edited (in Folio): in front of it, the same
    /// size, framing, place and color, from `at` for a still's usual length but not past the clip's end, so it
    /// reads as the video paused with the edit on it.
    pub fn place_frame_edit(&mut self, media_id: &str, from: &str, at: f64) -> Option<String> {
        let media = self.media(media_id)?.clone();
        let source = self.clip(from)?.clone();
        let main = self.find(from)?.track;
        let start = at.max(0.0);
        let duration = STILL_SECONDS.min(source.end() - start).max(MIN_CLIP);
        let track = crate::autoedit::free_track(self, TrackKind::Video, start, start + duration, Some(main));
        let mut clip = Self::new_clip(&media, start, duration);
        (clip.framing, clip.place) = (source.framing, source.place);
        (clip.grade, clip.lut, clip.effects) = (source.grade, source.lut, source.effects);
        let id = clip.id.clone();
        self.tracks[track].clips.push(clip);
        self.sort_track(track);
        Some(id)
    }

    fn new_clip(media: &Media, start: f64, duration: f64) -> Clip {
        Clip {
            id: new_id(),
            media_id: media.id.clone(),
            start,
            source_in: 0.0,
            duration,
            volume: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            crossfade_in: 0.0,
            crossfade_from: None,
            transition: Transition::default(),
            framing: Framing::Fit,
            grade: Grade::default(),
            effects: Effects::default(),
            sound: Sound::default(),
            lut: None,
            follow: Vec::new(),
            link: None,
            group: None,
            speed: 1.0,
            retime: Retime::Nearest,
            pitch_shift: false,
            place: Placement::default(),
        }
    }

    fn sort_track(&mut self, track: usize) {
        self.tracks[track]
            .clips
            .sort_by(|a, b| a.start.total_cmp(&b.start));
    }

    /// The clip linked to `clip_id`, if it's still there.
    pub fn linked(&self, clip_id: &str) -> Option<String> {
        self.clip(clip_id)?
            .link
            .clone()
            .filter(|id| self.find(id).is_some())
    }

    /// Whether a video clip's sound plays from its linked clip on an audio track instead.
    pub fn sounds_elsewhere(&self, clip: &Clip) -> bool {
        let kind = |id: &str| self.find(id).map(|at| self.tracks[at.track].kind);
        kind(&clip.id) == Some(TrackKind::Video)
            && clip.link.as_deref().and_then(kind) == Some(TrackKind::Audio)
    }

    /// The clips that go wherever `clip_id` goes: the one linked to it, the others in its group, and theirs.
    pub fn partners(&self, clip_id: &str) -> Vec<String> {
        let mut family = vec![clip_id.to_owned()];
        let mut i = 0;
        while i < family.len() {
            let Some(clip) = self.clip(&family[i]) else {
                i += 1;
                continue;
            };
            let mut more: Vec<String> = self.linked(&clip.id).into_iter().collect();
            if let Some(group) = &clip.group {
                more.extend(
                    self.tracks
                        .iter()
                        .flat_map(|t| &t.clips)
                        .filter(|c| c.group.as_ref() == Some(group))
                        .map(|c| c.id.clone()),
                );
            }
            for id in more {
                if !family.contains(&id) {
                    family.push(id);
                }
            }
            i += 1;
        }
        family.remove(0);
        family
    }

    /// Runs `edit` on a clip, then moves, trims and slips its partners (the clip linked to it, the rest of its group)
    /// by as much, so they stay in step. If a partner has no room for that on its track, nothing changes. Returns
    /// whether anything did.
    fn keep_linked(&mut self, clip_id: &str, edit: impl FnOnce(&mut Self) -> bool) -> bool {
        let partners = self.partners(clip_id);
        if partners.is_empty() {
            return edit(self);
        }
        let (tracks, captions) = (self.tracks.clone(), self.captions.clone());
        let Some(was) = self.clip(clip_id).cloned() else {
            return false;
        };
        if !edit(self) {
            return false;
        }
        let Some(clip) = self.clip(clip_id).cloned() else {
            return true;
        };
        let (moved, slipped) = (clip.start - was.start, clip.source_in - was.source_in);
        for partner in partners {
            let at = self.find(&partner).unwrap();
            let before = self.tracks[at.track].clips[at.index].clone();
            // Partners keep their own place (a linked pair shares one; a group's layers start together too).
            let start = before.start + moved;
            if Self::overlaps(
                &self.tracks[at.track],
                start,
                start + clip.duration,
                Some(&partner),
            ) {
                (self.tracks, self.captions) = (tracks, captions);
                return false;
            }
            let other = &mut self.tracks[at.track].clips[at.index];
            (other.start, other.duration, other.speed) = (start, clip.duration, clip.speed);
            other.source_in = (before.source_in + slipped).max(0.0);
            self.sort_track(at.track);
            // Captions made from the partner's speech go with it.
            if moved != 0.0 {
                self.captions
                    .iter_mut()
                    .filter(|c| c.clip.as_deref() == Some(partner.as_str()))
                    .for_each(|c| c.shift(moved));
            }
        }
        self.captions.sort_by(|a, b| a.start.total_cmp(&b.start));
        true
    }

    /// Takes a clip and the rest of its group apart: they move and trim on their own from then on. Returns whether
    /// it was in a group.
    pub fn ungroup(&mut self, clip_id: &str) -> bool {
        let Some(group) = self.clip(clip_id).and_then(|c| c.group.clone()) else {
            return false;
        };
        for clip in self.tracks.iter_mut().flat_map(|t| &mut t.clips) {
            if clip.group.as_ref() == Some(&group) {
                clip.group = None;
            }
        }
        true
    }

    /// Moves everything from timeline time `at` on (clips on every track, captions, titles and markers) `by` seconds
    /// later.
    fn push_later(&mut self, at: f64, by: f64) {
        let from = at - 1e-6;
        for track in &mut self.tracks {
            for clip in track.clips.iter_mut().filter(|c| c.start >= from) {
                clip.start += by;
            }
        }
        for caption in self.captions.iter_mut().filter(|c| c.start >= from) {
            caption.shift(by);
        }
        for title in self.titles.iter_mut().filter(|t| t.start >= from) {
            title.start += by;
            title.end += by;
        }
        for blur in self.blurs.iter_mut().filter(|b| b.start >= from) {
            blur.start += by;
            blur.end += by;
        }
        for marker in self.markers.iter_mut().filter(|m| m.t >= from) {
            marker.t += by;
        }
    }

    /// Shows up to `seconds` more of a clip's footage before where it starts now (as far as the source goes), with
    /// its partners. When the clip sits at the very start of the timeline or right after another clip, everything
    /// from it on moves later to make room. Returns how much it grew.
    pub fn extend_start(&mut self, clip_id: &str, seconds: f64) -> f64 {
        let Some(clip) = self.clip(clip_id).cloned() else {
            return 0.0;
        };
        let mut family = self.partners(clip_id);
        family.push(clip_id.to_owned());
        let mut grow = seconds.max(0.0);
        let mut room = f64::INFINITY;
        for id in &family {
            let Some(c) = self.clip(id) else { continue };
            grow = grow.min(self.source_room(c).0);
            let at = self.find(id).unwrap();
            let previous_end = self.tracks[at.track]
                .clips
                .iter()
                .filter(|o| o.id != c.id && o.end() <= c.start + 1e-9)
                .map(Clip::end)
                .fold(0.0, f64::max);
            room = room.min(c.start - previous_end);
        }
        if grow < 1e-6 {
            return 0.0;
        }
        if grow > room {
            self.push_later(clip.start, grow - room);
        }
        let start = self.clip(clip_id).map_or(clip.start, |c| c.start) - grow;
        if self.trim_start(clip_id, start) {
            grow
        } else {
            0.0
        }
    }

    /// Shows up to `seconds` more of a clip's footage after where it ends now (as far as the source goes), with its
    /// partners. When another clip comes right after it, everything from there on moves later to make room. Returns
    /// how much it grew.
    pub fn extend_end(&mut self, clip_id: &str, seconds: f64) -> f64 {
        let Some(clip) = self.clip(clip_id).cloned() else {
            return 0.0;
        };
        let mut family = self.partners(clip_id);
        family.push(clip_id.to_owned());
        let mut grow = seconds.max(0.0);
        let mut room = f64::INFINITY;
        for id in &family {
            let Some(c) = self.clip(id) else { continue };
            grow = grow.min(self.source_room(c).1);
            let at = self.find(id).unwrap();
            let next_start = self.tracks[at.track]
                .clips
                .iter()
                .filter(|o| o.id != c.id && o.start >= c.end() - 1e-9)
                .map(|o| o.start)
                .fold(f64::INFINITY, f64::min);
            room = room.min(next_start - c.end());
        }
        if grow < 1e-6 {
            return 0.0;
        }
        if grow > room {
            self.push_later(clip.end(), grow - room);
        }
        if self.trim_end(clip_id, clip.end() + grow) {
            grow
        } else {
            0.0
        }
    }

    /// Puts a video clip's sound on an audio track as a clip of its own, linked to it (the first audio track with room,
    /// or a new one). The sound clip takes the volume, fades and sound settings; the video clip goes quiet. Returns the
    /// sound clip's id.
    pub fn detach_sound(&mut self, clip_id: &str) -> Option<String> {
        let at = self.find(clip_id)?;
        let clip = self.tracks[at.track].clips[at.index].clone();
        if self.tracks[at.track].kind != TrackKind::Video
            || self.linked(clip_id).is_some()
            || !self.media(&clip.media_id)?.has_audio
        {
            return None;
        }
        let track = (0..self.tracks.len())
            .find(|&t| {
                self.tracks[t].kind == TrackKind::Audio
                    && !self.tracks[t].locked
                    && !Self::overlaps(&self.tracks[t], clip.start, clip.end(), None)
            })
            .unwrap_or_else(|| self.add_track(TrackKind::Audio));
        let sound = Clip {
            id: new_id(),
            link: Some(clip.id.clone()),
            crossfade_in: 0.0,
            crossfade_from: None,
            framing: Framing::Fit,
            grade: Grade::default(),
            effects: Effects::default(),
            lut: None,
            follow: Vec::new(),
            ..clip.clone()
        };
        let id = sound.id.clone();
        self.tracks[track].clips.push(sound);
        self.sort_track(track);
        self.clip_mut(clip_id)?.link = Some(id.clone());
        Some(id)
    }

    /// Unlinks a clip from the one linked to it. A video clip whose sound was detached stays quiet (its volume goes
    /// to 0), so nothing plays twice. Returns whether it was linked.
    pub fn unlink(&mut self, clip_id: &str) -> bool {
        let Some(partner) = self.linked(clip_id) else {
            return false;
        };
        for id in [clip_id.to_owned(), partner] {
            let quiet = self.clip(&id).is_some_and(|c| self.sounds_elsewhere(c));
            let clip = self.clip_mut(&id).unwrap();
            clip.link = None;
            if quiet {
                clip.volume = 0.0;
            }
        }
        true
    }

    /// Moves a clip to `start` on `track` (same kind), and the clip linked to it by as much on its own track. If it
    /// would overlap a neighbor it lands against that neighbor's nearer edge; if there's no room at all it stays put.
    /// Returns whether it moved.
    pub fn move_clip(&mut self, clip_id: &str, start: f64, track: usize) -> bool {
        self.keep_linked(clip_id, |project| {
            project.move_clip_alone(clip_id, start, track)
        })
    }

    fn move_clip_alone(&mut self, clip_id: &str, start: f64, track: usize) -> bool {
        let Some(from) = self.find(clip_id) else {
            return false;
        };
        if self.tracks.get(track).map(|t| t.kind) != Some(self.tracks[from.track].kind) {
            return false;
        }
        let clip = self.tracks[from.track].clips[from.index].clone();
        let mut start = start.max(0.0);
        if Self::overlaps(
            &self.tracks[track],
            start,
            start + clip.duration,
            Some(clip_id),
        ) {
            // Try just after and just before whatever is in the way, and take the closer one that fits.
            let after = self.free_start(track, start, clip.duration, Some(clip_id));
            let before = self.tracks[track]
                .clips
                .iter()
                .filter(|c| c.id != clip_id && c.start < start + clip.duration && c.end() > start)
                .map(|c| c.start - clip.duration)
                .fold(f64::INFINITY, f64::min);
            let fits_before = before >= 0.0
                && !Self::overlaps(
                    &self.tracks[track],
                    before,
                    before + clip.duration,
                    Some(clip_id),
                );
            start = if fits_before && (start - before).abs() < (after - start).abs() {
                before
            } else {
                after
            };
            if Self::overlaps(
                &self.tracks[track],
                start,
                start + clip.duration,
                Some(clip_id),
            ) {
                return false;
            }
        }
        self.tracks[from.track].clips.remove(from.index);
        self.tracks[track].clips.push(Clip {
            start,
            ..clip.clone()
        });
        self.sort_track(track);
        // The clip's captions go with it.
        let by = start - clip.start;
        if by != 0.0 {
            self.captions
                .iter_mut()
                .filter(|c| c.belongs_to(&clip.id, clip.start, clip.end()))
                .for_each(|c| c.shift(by));
            self.captions.sort_by(|a, b| a.start.total_cmp(&b.start));
        }
        true
    }

    /// Moves clips together, `dt` seconds later (earlier when negative), with their partners (linked sound, the rest
    /// of their groups); the given clips also go `rows` tracks down (up when negative) when every one of them has a
    /// track of its kind there that isn't locked, else they stay on their tracks. Where they fit, they go exactly
    /// there; where they'd land on other clips, they go in at the nearest cut and what's after makes room (see
    /// `land`). Their captions go with them. Returns how they landed, or None, changing nothing, when they can't move.
    pub fn move_clips(&mut self, clip_ids: &[String], dt: f64, rows: isize) -> Option<Landing> {
        let before = self.clone();
        let landing = self.try_move_clips(clip_ids, dt, rows);
        if landing.is_none() {
            *self = before;
        }
        landing
    }

    fn try_move_clips(&mut self, clip_ids: &[String], dt: f64, rows: isize) -> Option<Landing> {
        let ids = self.with_linked(clip_ids);
        let mut picked = Vec::new();
        for id in &ids {
            let at = self.find(id)?;
            if self.tracks[at.track].locked {
                return None;
            }
            picked.push((id.clone(), at.track, self.tracks[at.track].clips[at.index].start));
        }
        let earliest = picked.iter().map(|p| p.2).reduce(f64::min)?;
        let dt = dt.max(-earliest);
        let targets = |rows: isize| -> Option<Vec<usize>> {
            picked
                .iter()
                .map(|(id, track, _)| {
                    if !clip_ids.contains(id) || rows == 0 {
                        return Some(*track);
                    }
                    let to = usize::try_from(*track as isize + rows).ok()?;
                    let t = self.tracks.get(to)?;
                    (t.kind == self.tracks[*track].kind && !t.locked).then_some(to)
                })
                .collect()
        };
        let targets = targets(rows).or_else(|| targets(0))?;
        let mut lifted = Vec::new();
        let mut captions = Vec::new();
        for ((id, _, _), target) in picked.iter().zip(targets) {
            let at = self.find(id)?;
            let clip = self.tracks[at.track].clips.remove(at.index);
            let (start, end) = (clip.start, clip.end());
            let mut i = 0;
            while i < self.captions.len() {
                if self.captions[i].belongs_to(id, start, end) {
                    let mut caption = self.captions.remove(i);
                    caption.shift(dt);
                    captions.push(caption);
                } else {
                    i += 1;
                }
            }
            lifted.push((target, Clip { start: clip.start + dt, ..clip }));
        }
        self.land(lifted, captions)
    }

    /// Puts lifted clips down, each `(track, clip)` aimed at its own start, and their captions with them. Where they
    /// all fit, that's where they go. Where they'd land on other clips, they move together to the nearest spot that
    /// works: starting at a cut, with everything from that cut on (clips on unlocked tracks, titles, captions,
    /// markers) moving later just enough to make room, or ending at a cut, in a gap. Clips that start before the cut
    /// never move, so a spot where one of them is in the way doesn't work. Returns how they landed, or None (nothing
    /// changed) when no spot works.
    fn land(&mut self, lifted: Vec<(usize, Clip)>, captions: Vec<Caption>) -> Option<Landing> {
        let first = lifted.iter().map(|(_, c)| c.start).reduce(f64::min)?;
        let last = lifted.iter().map(|(_, c)| c.end()).reduce(f64::max)?;
        let fits = |shift: f64| {
            lifted.iter().all(|(t, c)| !Self::overlaps(&self.tracks[*t], c.start + shift, c.end() + shift, None))
        };
        // (shift, cut, push) of the nearest spot that works.
        let mut best: Option<(f64, Option<f64>, f64)> = None;
        if fits(0.0) {
            best = Some((0.0, None, 0.0));
        } else {
            let mut cuts: Vec<f64> = lifted
                .iter()
                .flat_map(|(t, _)| self.tracks[*t].clips.iter().flat_map(|c| [c.start, c.end()]))
                .collect();
            cuts.sort_by(|a, b| (a - first).abs().total_cmp(&(b - first).abs()));
            cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
            let mut tried = Vec::new();
            for cut in cuts {
                for (shift, starts_there) in [(cut - first, true), (cut - last, false)] {
                    tried.push((shift, cut, starts_there));
                }
            }
            tried.sort_by(|a, b| a.0.abs().total_cmp(&b.0.abs()));
            for (shift, cut, starts_there) in tried {
                if first + shift < -1e-9 {
                    continue;
                }
                if starts_there {
                    if let Some(push) = self.room_at(&lifted, shift, cut) {
                        best = Some((shift, Some(cut), push));
                        break;
                    }
                } else if fits(shift) {
                    best = Some((shift, None, 0.0));
                    break;
                }
            }
        }
        let (shift, cut, push) = best?;
        let insert_at = cut.filter(|_| push > 1e-9);
        if let Some(cut) = insert_at {
            self.push_from(cut, push);
        }
        let mut touched = Vec::new();
        for (track, mut clip) in lifted {
            clip.start += shift;
            self.tracks[track].clips.push(clip);
            touched.push(track);
        }
        for track in touched {
            self.sort_track(track);
        }
        for mut caption in captions {
            caption.shift(shift);
            self.captions.push(caption);
        }
        self.captions.sort_by(|a, b| a.start.total_cmp(&b.start));
        Some(Landing { insert_at, pushed: if insert_at.is_some() { push } else { 0.0 } })
    }

    /// How much everything from `cut` on would have to move later for the lifted clips, moved by `shift`, to fit on
    /// their tracks; None when a clip that starts before the cut (which stays put) is in their way.
    fn room_at(&self, lifted: &[(usize, Clip)], shift: f64, cut: f64) -> Option<f64> {
        let mut push = 0.0;
        for _ in 0..64 {
            let mut more: f64 = 0.0;
            for (t, c) in lifted {
                let (start, end) = (c.start + shift, c.end() + shift);
                for other in &self.tracks[*t].clips {
                    let moves = other.start >= cut - 1e-6;
                    let from = other.start + if moves { push } else { 0.0 };
                    if start < from + other.duration - 1e-9 && end > from + 1e-9 {
                        if !moves {
                            return None;
                        }
                        more = more.max(end - from);
                    }
                }
            }
            if more < 1e-9 {
                return Some(push);
            }
            push += more;
        }
        None
    }

    /// Moves everything from timeline time `at` on `by` seconds later, as an insert does: clips on unlocked tracks
    /// (locked ones keep their clips where they are), captions (but those of a locked track's clips), titles and
    /// markers.
    fn push_from(&mut self, at: f64, by: f64) {
        let from = at - 1e-6;
        let mut stay = Vec::new();
        for track in &mut self.tracks {
            if track.locked {
                stay.extend(track.clips.iter().map(|c| c.id.clone()));
                continue;
            }
            for clip in track.clips.iter_mut().filter(|c| c.start >= from) {
                clip.start += by;
            }
        }
        for caption in self
            .captions
            .iter_mut()
            .filter(|c| c.start >= from && !c.clip.as_ref().is_some_and(|id| stay.contains(id)))
        {
            caption.shift(by);
        }
        for title in self.titles.iter_mut().filter(|t| t.start >= from) {
            title.start += by;
            title.end += by;
        }
        for blur in self.blurs.iter_mut().filter(|b| b.start >= from) {
            blur.start += by;
            blur.end += by;
        }
        for marker in self.markers.iter_mut().filter(|m| m.t >= from) {
            marker.t += by;
        }
    }

    /// The clip that ends exactly where `clip_id` starts on its track, if any (the two share a cut).
    pub fn left_neighbor(&self, clip_id: &str) -> Option<String> {
        let at = self.find(clip_id)?;
        let clip = &self.tracks[at.track].clips[at.index];
        self.tracks[at.track]
            .clips
            .iter()
            .find(|c| c.id != clip.id && (c.end() - clip.start).abs() < 1e-6)
            .map(|c| c.id.clone())
    }

    /// The clip that starts exactly where `clip_id` ends on its track, if any.
    pub fn right_neighbor(&self, clip_id: &str) -> Option<String> {
        let at = self.find(clip_id)?;
        let clip = &self.tracks[at.track].clips[at.index];
        self.tracks[at.track]
            .clips
            .iter()
            .find(|c| c.id != clip.id && (c.start - clip.end()).abs() < 1e-6)
            .map(|c| c.id.clone())
    }

    /// How far a clip could grow, in timeline seconds: its start back into the footage before its in point, and its
    /// end on into the footage after its out point. Pictures have no limit.
    fn source_room(&self, clip: &Clip) -> (f64, f64) {
        match self.media(&clip.media_id) {
            Some(media) if media.kind != MediaKind::Image => (
                clip.source_in / clip.speed,
                (media.max_length() - clip.source_in - clip.source_length()) / clip.speed,
            ),
            _ => (f64::INFINITY, f64::INFINITY),
        }
    }

    /// Slides a clip to `start`, keeping the footage it plays: the clip touching it before ends where it now starts and
    /// the one touching it after starts where it now ends, each within its source and no shorter than the shortest
    /// clip. A side with a gap instead keeps the clip off the clip beyond it. Returns whether it changed.
    pub fn slide(&mut self, clip_id: &str, start: f64) -> bool {
        let Some(at) = self.find(clip_id) else {
            return false;
        };
        let clip = self.tracks[at.track].clips[at.index].clone();
        let (left, right) = (self.left_neighbor(clip_id), self.right_neighbor(clip_id));
        let others = || {
            self.tracks[at.track]
                .clips
                .iter()
                .filter(|c| c.id != clip.id)
        };
        let (mut lo, mut hi) = (-clip.start, f64::INFINITY);
        match left.as_deref().and_then(|id| self.clip(id)) {
            Some(l) => {
                lo = lo.max(MIN_CLIP - l.duration);
                hi = hi.min(self.source_room(l).1);
            }
            None => {
                lo = lo.max(
                    others()
                        .filter(|c| c.end() <= clip.start + 1e-9)
                        .map(Clip::end)
                        .fold(0.0, f64::max)
                        - clip.start,
                )
            }
        }
        match right.as_deref().and_then(|id| self.clip(id)) {
            Some(r) => {
                hi = hi.min(r.duration - MIN_CLIP);
                lo = lo.max(-self.source_room(r).0);
            }
            None => {
                hi = hi.min(
                    others()
                        .filter(|c| c.start >= clip.end() - 1e-9)
                        .map(|c| c.start)
                        .fold(f64::INFINITY, f64::min)
                        - clip.end(),
                )
            }
        }
        let by = (start - clip.start).max(lo).min(hi);
        if by.abs() < 1e-9 {
            return false;
        }
        if let Some(l) = left.as_deref().and_then(|id| self.clip_mut(id)) {
            l.duration += by;
        }
        let right_still = right
            .as_deref()
            .and_then(|id| self.clip(id))
            .and_then(|r| self.media(&r.media_id))
            .is_some_and(|m| m.kind == MediaKind::Image);
        if let Some(r) = right.as_deref().and_then(|id| self.clip_mut(id)) {
            r.start += by;
            r.duration -= by;
            if !right_still {
                r.source_in += by * r.speed;
            }
        }
        self.tracks[at.track].clips[at.index].start += by;
        // The clip's captions go with it.
        self.captions
            .iter_mut()
            .filter(|c| c.belongs_to(&clip.id, clip.start, clip.end()))
            .for_each(|c| c.shift(by));
        self.captions.sort_by(|a, b| a.start.total_cmp(&b.start));
        true
    }

    /// Rolls the cut between two touching clips to `t`: the first ends there and the second starts there, each
    /// within the footage its source has, and neither shorter than the shortest clip. Returns whether it changed.
    pub fn roll(&mut self, left_id: &str, right_id: &str, t: f64) -> bool {
        let (Some(left), Some(right)) = (self.clip(left_id).cloned(), self.clip(right_id).cloned())
        else {
            return false;
        };
        let Some(right_media) = self.media(&right.media_id).cloned() else {
            return false;
        };
        // How far each can grow into the other: the first by the footage after its out point, the second by the
        // footage before its in point.
        let (left_room, right_room) = (self.source_room(&left).1, self.source_room(&right).0);
        let cut = right.start;
        let t = within(
            t,
            (left.start + MIN_CLIP).max(cut - right_room),
            (right.end() - MIN_CLIP).min(cut + left_room),
            cut,
        );
        if (t - cut).abs() < 1e-9 {
            return false;
        }
        let left_clip = self.clip_mut(left_id).unwrap();
        left_clip.duration = t - left_clip.start;
        let right_clip = self.clip_mut(right_id).unwrap();
        let shift = t - right_clip.start;
        if right_media.kind != MediaKind::Image {
            right_clip.source_in += shift * right_clip.speed;
        }
        right_clip.start = t;
        right_clip.duration -= shift;
        true
    }

    /// Slips a clip: it stays where it is on the timeline and plays a different stretch of its source, from
    /// `source_in` (kept inside the source). Pictures have nothing to slip. Returns whether it changed.
    pub fn slip(&mut self, clip_id: &str, source_in: f64) -> bool {
        self.keep_linked(clip_id, |project| project.slip_alone(clip_id, source_in))
    }

    fn slip_alone(&mut self, clip_id: &str, source_in: f64) -> bool {
        let Some(at) = self.find(clip_id) else {
            return false;
        };
        let clip = &self.tracks[at.track].clips[at.index];
        let Some(media) = self.media(&clip.media_id) else {
            return false;
        };
        if media.kind == MediaKind::Image {
            return false;
        }
        let latest = (media.max_length() - clip.source_length()).max(0.0);
        let source_in = source_in.clamp(0.0, latest);
        let clip = &mut self.tracks[at.track].clips[at.index];
        if (clip.source_in - source_in).abs() < 1e-9 {
            return false;
        }
        clip.source_in = source_in;
        true
    }

    /// Moves a clip's start edge to `start`, keeping its end where it is.
    pub fn trim_start(&mut self, clip_id: &str, start: f64) -> bool {
        self.keep_linked(clip_id, |project| project.trim_start_alone(clip_id, start))
    }

    fn trim_start_alone(&mut self, clip_id: &str, start: f64) -> bool {
        let Some(at) = self.find(clip_id) else {
            return false;
        };
        let clip = self.tracks[at.track].clips[at.index].clone();
        let previous_end = self.tracks[at.track]
            .clips
            .iter()
            .filter(|c| c.end() <= clip.start + 1e-9 && c.id != clip.id)
            .map(Clip::end)
            .fold(0.0, f64::max);
        let is_still = self
            .media(&clip.media_id)
            .map(|m| m.kind == MediaKind::Image)
            .unwrap_or(false);
        let earliest = if is_still {
            previous_end
        } else {
            previous_end.max(clip.start - clip.source_in / clip.speed)
        };
        let start = within(start, earliest, clip.end() - MIN_CLIP, clip.start);
        let delta = start - clip.start;
        let c = &mut self.tracks[at.track].clips[at.index];
        c.start = start;
        c.duration -= delta;
        if !is_still {
            c.source_in += delta * c.speed;
        }
        true
    }

    /// Changes how fast a clip plays, keeping the stretch of source it shows: it gets shorter when faster and longer
    /// when slower, though never into the next clip on its track (then it shows less of the source).
    pub fn set_speed(&mut self, clip_id: &str, speed: f64) -> bool {
        self.keep_linked(clip_id, |project| project.set_speed_alone(clip_id, speed))
    }

    /// Sets a clip's speed and moves everything after it on the timeline by however much longer or shorter it got
    /// (Resolve's Ripple Sequence): the clips that start at or after its end on every unlocked track, and the titles,
    /// captions and markers there. Its linked clip changes with it.
    pub fn set_speed_ripple(&mut self, clip_id: &str, speed: f64) -> bool {
        let Some(clip) = self.clip(clip_id).cloned() else {
            return false;
        };
        let speed = speed.clamp(*SPEEDS.start(), *SPEEDS.end());
        let duration = (clip.source_length() / speed).max(MIN_CLIP);
        let delta = duration - clip.duration;
        let end = clip.end();
        // The clip and the clips that go with it (linked sound, grouped layers).
        let mut family = self.partners(clip_id);
        family.push(clip_id.to_owned());
        let after = |t: f64| t >= end - 1e-9;
        for track in self.tracks.iter_mut().filter(|t| !t.locked) {
            for c in track.clips.iter_mut() {
                if family.contains(&c.id) {
                    c.duration = duration;
                    c.speed = speed;
                    c.fade_in = c.fade_in.min(duration / 2.0);
                    c.fade_out = c.fade_out.min(duration / 2.0);
                } else if after(c.start) {
                    c.start = (c.start + delta).max(0.0);
                }
            }
        }
        for title in self.titles.iter_mut().filter(|t| after(t.start)) {
            title.start = (title.start + delta).max(0.0);
            title.end = (title.end + delta).max(title.start);
        }
        for blur in self.blurs.iter_mut().filter(|b| after(b.start)) {
            blur.start = (blur.start + delta).max(0.0);
            blur.end = (blur.end + delta).max(blur.start);
        }
        for caption in self.captions.iter_mut().filter(|c| after(c.start)) {
            caption.start = (caption.start + delta).max(0.0);
            caption.end = (caption.end + delta).max(caption.start);
        }
        for marker in self.markers.iter_mut().filter(|m| after(m.t)) {
            marker.t = (marker.t + delta).max(0.0);
        }
        true
    }

    /// How long a clip would be at `speed`: its source footage played at that speed.
    pub fn length_at(&self, clip_id: &str, speed: f64) -> Option<f64> {
        self.clip(clip_id).map(|c| (c.source_length() / speed.clamp(*SPEEDS.start(), *SPEEDS.end())).max(MIN_CLIP))
    }

    fn set_speed_alone(&mut self, clip_id: &str, speed: f64) -> bool {
        let Some(at) = self.find(clip_id) else {
            return false;
        };
        let clip = self.tracks[at.track].clips[at.index].clone();
        let speed = speed.clamp(*SPEEDS.start(), *SPEEDS.end());
        let next_start = self.tracks[at.track]
            .clips
            .iter()
            .filter(|c| c.start >= clip.end() - 1e-9 && c.id != clip.id)
            .map(|c| c.start)
            .fold(f64::INFINITY, f64::min);
        let c = &mut self.tracks[at.track].clips[at.index];
        c.duration = (clip.source_length() / speed)
            .min(next_start - clip.start)
            .max(MIN_CLIP);
        c.speed = speed;
        c.fade_in = c.fade_in.min(c.duration / 2.0);
        c.fade_out = c.fade_out.min(c.duration / 2.0);
        true
    }

    /// Moves a clip's end edge to `end`, keeping its start where it is.
    pub fn trim_end(&mut self, clip_id: &str, end: f64) -> bool {
        self.keep_linked(clip_id, |project| project.trim_end_alone(clip_id, end))
    }

    fn trim_end_alone(&mut self, clip_id: &str, end: f64) -> bool {
        let Some(at) = self.find(clip_id) else {
            return false;
        };
        let clip = self.tracks[at.track].clips[at.index].clone();
        let next_start = self.tracks[at.track]
            .clips
            .iter()
            .filter(|c| c.start >= clip.end() - 1e-9 && c.id != clip.id)
            .map(|c| c.start)
            .fold(f64::INFINITY, f64::min);
        let source_left = self
            .media(&clip.media_id)
            .map(|m| (m.max_length() - clip.source_in) / clip.speed)
            .unwrap_or(f64::INFINITY);
        let latest = next_start.min(clip.start + source_left);
        let end = within(end, clip.start + MIN_CLIP, latest, clip.end());
        self.tracks[at.track].clips[at.index].duration = end - clip.start;
        true
    }

    /// Splits a clip in two at timeline time `t`, and the clip linked to it too (the right halves are linked to each
    /// other). Returns the new right-hand clip's id.
    pub fn split(&mut self, clip_id: &str, t: f64) -> Option<String> {
        // The clip and its partners (the clip linked to it, the rest of its group) are cut together: the right halves
        // are linked to each other as the left ones were, and make a group of their own.
        let mut family = vec![clip_id.to_owned()];
        family.extend(self.partners(clip_id));
        let right = self.split_alone(clip_id, t)?;
        let mut halves = vec![(clip_id.to_owned(), right.clone())];
        for id in &family[1..] {
            if let Some(other_right) = self.split_alone(id, t) {
                halves.push((id.clone(), other_right));
            }
        }
        let group = self.clip(clip_id)?.group.as_ref().map(|_| new_id());
        for (left, right) in &halves {
            let left = self.clip(left)?.clone();
            let link = left.link.as_ref().and_then(|partner| {
                halves
                    .iter()
                    .find(|(l, _)| l == partner)
                    .map(|(_, r)| r.clone())
            });
            let clip = self.clip_mut(right)?;
            clip.link = link;
            clip.group = left.group.as_ref().and(group.clone());
        }
        Some(right)
    }

    fn split_alone(&mut self, clip_id: &str, t: f64) -> Option<String> {
        let at = self.find(clip_id)?;
        let clip = self.tracks[at.track].clips[at.index].clone();
        if t <= clip.start + MIN_CLIP / 2.0 || t >= clip.end() - MIN_CLIP / 2.0 {
            return None;
        }
        let is_still = self
            .media(&clip.media_id)
            .map(|m| m.kind == MediaKind::Image)
            .unwrap_or(false);
        let left = t - clip.start;
        // The left half keeps the fade in, the right half the fade out.
        let right = Clip {
            id: new_id(),
            start: t,
            source_in: if is_still {
                clip.source_in
            } else {
                clip.source_in + left * clip.speed
            },
            duration: clip.duration - left,
            fade_in: 0.0,
            crossfade_in: 0.0,
            crossfade_from: None,
            link: None,
            ..clip.clone()
        };
        let id = right.id.clone();
        self.tracks[at.track].clips[at.index].duration = left;
        self.tracks[at.track].clips[at.index].fade_out = 0.0;
        // Captions of the right half's speech now belong to the right half.
        for caption in self
            .captions
            .iter_mut()
            .filter(|c| c.clip.as_deref() == Some(clip.id.as_str()) && c.start >= t - 1e-6)
        {
            caption.clip = Some(id.clone());
        }
        self.tracks[at.track].clips.insert(at.index + 1, right);
        Some(id)
    }

    /// Splits every clip under timeline time `t` (when nothing is selected, the split button cuts across all tracks).
    pub fn split_all(&mut self, t: f64) -> Vec<String> {
        let ids: Vec<String> = self
            .tracks
            .iter()
            .filter(|track| !track.locked)
            .flat_map(|track| {
                track
                    .clips
                    .iter()
                    .filter(|c| c.contains(t))
                    .map(|c| c.id.clone())
            })
            .collect();
        ids.iter().filter_map(|id| self.split(id, t)).collect()
    }

    /// The ids with their partners (linked clips, the rest of their groups) added.
    pub fn with_linked(&self, clip_ids: &[String]) -> Vec<String> {
        let mut ids = clip_ids.to_vec();
        for id in clip_ids {
            for partner in self.partners(id) {
                if !ids.contains(&partner) {
                    ids.push(partner);
                }
            }
        }
        ids
    }

    /// The clips (with the ones linked or grouped with them) and the tracks they are on, to paste later.
    pub fn copy_clips(&self, clip_ids: &[String]) -> Vec<(usize, Clip)> {
        let ids = self.with_linked(clip_ids);
        let mut copies = Vec::new();
        for (index, track) in self.tracks.iter().enumerate() {
            copies.extend(track.clips.iter().filter(|c| ids.contains(&c.id)).map(|c| (index, c.clone())));
        }
        copies
    }

    /// Where the last of these clips ends on the timeline (where a duplicate goes).
    pub fn end_of(&self, clip_ids: &[String]) -> Option<f64> {
        let ids = self.with_linked(clip_ids);
        self.tracks.iter().flat_map(|t| t.clips.iter()).filter(|c| ids.contains(&c.id)).map(Clip::end).reduce(f64::max)
    }

    /// Pastes copied clips so the earliest starts at `at`, or at the first spot after it where they all fit, each on
    /// the track it came from (or the first of its kind, when that track is gone or locked). They keep their settings,
    /// their spacing and their links to each other; crossfades from clips left behind are dropped. Returns the new ids.
    pub fn paste_clips(&mut self, clips: &[(usize, Clip)], at: f64) -> Vec<String> {
        let mut placed: Vec<(usize, Clip)> = Vec::new();
        for (track, clip) in clips {
            let Some((kind, sounds)) = self.media(&clip.media_id).map(|m| (Self::track_kind_for(m.kind), m.has_audio)) else { continue };
            // A video's detached sound lives on an audio track, and goes back to one.
            let track = match self.tracks.get(*track) {
                Some(t) if !t.locked && (t.kind == kind || (t.kind == TrackKind::Audio && sounds)) => *track,
                _ => self.track_of_kind(kind),
            };
            placed.push((track, clip.clone()));
        }
        let Some(first) = placed.iter().map(|(_, c)| c.start).reduce(f64::min) else { return Vec::new() };
        // One shift for all of them, pushed later until none lands on a clip that's already there.
        let mut shift = at.max(0.0) - first;
        for _ in 0..200 {
            let push = placed.iter().map(|(track, c)| self.free_start(*track, c.start + shift, c.duration, None) - (c.start + shift)).fold(0.0, f64::max);
            if push < 1e-9 {
                break;
            }
            shift += push;
        }
        let ids: std::collections::HashMap<String, String> = placed.iter().map(|(_, c)| (c.id.clone(), new_id())).collect();
        let mut groups: std::collections::HashMap<String, String> = Default::default();
        let mut made = Vec::new();
        for (track, mut clip) in placed {
            clip.id = ids[&clip.id].clone();
            clip.start += shift;
            clip.link = clip.link.and_then(|other| ids.get(&other).cloned());
            clip.group = clip.group.map(|group| groups.entry(group).or_insert_with(new_id).clone());
            match clip.crossfade_from.take().and_then(|from| ids.get(&from).cloned()) {
                Some(from) => clip.crossfade_from = Some(from),
                None => clip.crossfade_in = 0.0,
            }
            made.push(clip.id.clone());
            self.tracks[track].clips.push(clip);
            self.sort_track(track);
        }
        made
    }

    /// The nearest clip edge before (`back`) or after `t`: Up and Down step through the cuts.
    pub fn next_cut(&self, t: f64, back: bool) -> Option<f64> {
        let edges = self.tracks.iter().flat_map(|track| track.clips.iter()).flat_map(|c| [c.start, c.end()]);
        if back { edges.filter(|e| *e < t - 1e-6).reduce(f64::max) } else { edges.filter(|e| *e > t + 1e-6).reduce(f64::min) }
    }

    /// Deletes clips (and the clips linked to them) and captions by id.
    pub fn delete(&mut self, clip_ids: &[String]) -> usize {
        let clip_ids = &self.with_linked(clip_ids);
        let text = self.captions.len() + self.titles.len() + self.blurs.len();
        self.captions.retain(|c| !clip_ids.contains(&c.id));
        self.titles.retain(|t| !clip_ids.contains(&t.id));
        self.blurs.retain(|b| !clip_ids.contains(&b.id));
        let mut removed = text - self.captions.len() - self.titles.len() - self.blurs.len();
        for track in &mut self.tracks {
            let before = track.clips.len();
            track.clips.retain(|c| !clip_ids.contains(&c.id));
            removed += before - track.clips.len();
        }
        removed
    }

    /// Deletes clips and closes the gaps they leave: later clips on the same track move left by what was deleted.
    pub fn ripple_delete(&mut self, clip_ids: &[String]) -> usize {
        let clip_ids = &self.with_linked(clip_ids);
        let mut removed = 0;
        for track in &mut self.tracks {
            let gone: Vec<(String, f64, f64)> = track
                .clips
                .iter()
                .filter(|c| clip_ids.contains(&c.id))
                .map(|c| (c.id.clone(), c.start, c.duration))
                .collect();
            if gone.is_empty() {
                continue;
            }
            track.clips.retain(|c| !clip_ids.contains(&c.id));
            removed += gone.len();
            // Captions of what's left move with their clips: those of a clip that moves by `shift` move by it too.
            let mut moves = Vec::new();
            for clip in &mut track.clips {
                let shift: f64 = gone
                    .iter()
                    .filter(|(_, start, _)| *start < clip.start)
                    .map(|(_, _, duration)| duration)
                    .sum();
                let start = (clip.start - shift).max(0.0);
                moves.push((clip.id.clone(), clip.start, clip.end(), start - clip.start));
                clip.start = start;
            }
            // The deleted clips' own captions go with them.
            self.captions.retain(|c| {
                !gone
                    .iter()
                    .any(|(id, start, duration)| c.belongs_to(id, *start, start + duration))
            });
            for (id, from, to, by) in moves.into_iter().filter(|m| m.3 != 0.0) {
                self.captions
                    .iter_mut()
                    .filter(|c| c.belongs_to(&id, from, to))
                    .for_each(|c| c.shift(by));
            }
        }
        removed
    }

    /// The timeline from `from` to `to` on its own, starting at 0: every track (locked ones too) cut at both ends,
    /// titles, captions and markers with it. What "Export this part" renders.
    pub fn excerpt(&self, from: f64, to: f64) -> Project {
        let mut part = self.clone();
        for track in &mut part.tracks {
            track.locked = false;
        }
        let (from, to) = (from.max(0.0), to.max(from));
        let end = part.duration();
        if to < end {
            part.remove_range(to, end);
        }
        if from > 0.0 {
            part.remove_range(0.0, from);
        }
        part
    }

    /// Takes the stretch `from`..`to` out of the timeline: on every unlocked track, clips across its ends are cut there
    /// and what's inside goes, then everything after moves up by its length; titles, captions and markers in it go
    /// (or are shortened), and those after it move up too. Locked tracks stay as they are. Returns whether anything
    /// changed.
    pub fn remove_range(&mut self, from: f64, to: f64) -> bool {
        let (from, to) = (from.max(0.0), to.min(self.duration()));
        let length = to - from;
        if length < 0.01 {
            return false;
        }
        // A clip across the start is cut there (with its partners, so linked halves stay linked).
        let across: Vec<String> = self
            .tracks
            .iter()
            .filter(|t| !t.locked)
            .flat_map(|t| t.clips.iter())
            .filter(|c| c.start < from - 1e-6 && c.end() > from + 1e-6)
            .map(|c| c.id.clone())
            .collect();
        for id in across {
            if self.clip(&id).is_some_and(|c| c.start < from - 1e-6 && c.end() > from + 1e-6) {
                self.split(&id, from);
            }
        }
        let mut gone = Vec::new();
        for track in self.tracks.iter_mut().filter(|t| !t.locked) {
            for clip in &mut track.clips {
                // Too close to the start to have been cut there: it ends at the start instead.
                if clip.start < from - 1e-6 && clip.end() > from + 1e-6 {
                    clip.duration = from - clip.start;
                    clip.fade_out = clip.fade_out.min(clip.duration / 2.0);
                }
                // From inside the stretch to past its end: it now starts at the end, playing on from there.
                if clip.start >= from - 1e-6 && clip.start < to - 1e-6 && clip.end() > to + 1e-6 {
                    let cut = to - clip.start;
                    clip.source_in += cut * clip.speed;
                    clip.duration -= cut;
                    clip.start = to;
                    clip.fade_in = clip.fade_in.min(clip.duration / 2.0);
                    clip.crossfade_in = 0.0;
                    clip.crossfade_from = None;
                }
                if clip.start >= from - 1e-6 && clip.end() <= to + 1e-6 {
                    gone.push(clip.id.clone());
                }
            }
            track.clips.retain(|c| !gone.contains(&c.id));
            for clip in track.clips.iter_mut().filter(|c| c.start >= to - 1e-6) {
                clip.start -= length;
            }
        }
        // Text: what's inside goes, what overlaps is shortened, what's after moves up.
        let squeeze = |start: &mut f64, end: &mut f64| -> bool {
            let shift = |t: f64| if t >= to { t - length } else if t > from { from } else { t };
            let (s, e) = (shift(*start), shift(*end));
            if e - s < 0.05 {
                return false;
            }
            (*start, *end) = (s, e);
            true
        };
        self.titles.retain_mut(|t| squeeze(&mut t.start, &mut t.end));
        self.blurs.retain_mut(|b| squeeze(&mut b.start, &mut b.end));
        self.captions.retain_mut(|c| {
            let keep = squeeze(&mut c.start, &mut c.end);
            if keep {
                c.words.retain(|w| w.end <= from || w.start >= to);
                for w in c.words.iter_mut().filter(|w| w.start >= to) {
                    w.start -= length;
                    w.end -= length;
                }
            }
            keep
        });
        self.markers.retain(|m| m.t < from || m.t >= to);
        for marker in self.markers.iter_mut().filter(|m| m.t >= to) {
            marker.t -= length;
        }
        true
    }

    /// The clip in front at time `t`: the topmost visible video track with a clip there.
    pub fn front_clip(&self, t: f64) -> Option<(&Clip, &Media)> {
        self.tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Video && !track.hidden)
            .find_map(|track| track.clips.iter().find(|c| c.contains(t)))
            .and_then(|clip| self.media(&clip.media_id).map(|m| (clip, m)))
    }

    /// The clip showing on video track `track` at `t`, if the track is shown.
    pub fn clip_on(&self, track: usize, t: f64) -> Option<(&Clip, &Media)> {
        let track = self.tracks.get(track)?;
        if track.kind != TrackKind::Video || track.hidden {
            return None;
        }
        let clip = track.clips.iter().find(|c| c.contains(t))?;
        self.media(&clip.media_id).map(|m| (clip, m))
    }

    /// The video tracks whose clips show at `t`, front first: down to the first that covers the whole frame (it hides
    /// the rest, as exports stack them). A picture can be see-through (a PNG with no background), and a clip fitted
    /// into a frame of another shape leaves see-through bars, so what's under those shows too.
    pub fn layers_at(&self, t: f64) -> Vec<usize> {
        let mut layers = Vec::new();
        for track in 0..self.tracks.len() {
            if let Some((clip, media)) = self.clip_on(track, t) {
                layers.push(track);
                let same_shape = media.height > 0
                    && ((media.width as f64 / media.height as f64) - (self.width as f64 / self.height.max(1) as f64)).abs() < 0.01;
                let fills = matches!(clip.framing, Framing::Fill { .. }) || same_shape;
                if clip.place.is_full() && media.kind != MediaKind::Image && fills {
                    break;
                }
            }
        }
        layers
    }

    /// Every clip that makes sound, with its track muted state taken into account.
    pub fn audible_clips(&self) -> Vec<(&Clip, &Media)> {
        self.tracks
            .iter()
            .filter(|track| !track.muted && !(track.kind == TrackKind::Video && track.hidden))
            .flat_map(|track| track.clips.iter())
            .filter_map(|clip| self.media(&clip.media_id).map(|m| (clip, m)))
            .filter(|(clip, media)| {
                media.has_audio && clip.volume > 0.0 && !self.sounds_elsewhere(clip)
            })
            .collect()
    }

    /// Clip edges and the playhead, for snapping.
    pub fn snap_points(&self, ignore: &[&str]) -> Vec<f64> {
        let mut points = vec![0.0];
        for clip in self
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter(|c| !ignore.contains(&c.id.as_str()))
        {
            points.push(clip.start);
            points.push(clip.end());
        }
        points
    }
}

/// How moved or dropped clips came down (see `Project::move_clips` and `Project::place_at`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Landing {
    /// The cut they went in at, when what was from there on moved later to make room for them.
    pub insert_at: Option<f64>,
    /// How far it moved.
    pub pushed: f64,
}

/// Undo and redo as whole-project snapshots: projects are small, and this can't drift out of step with the edits.
#[derive(Default)]
pub struct History {
    undo: Vec<Project>,
    redo: Vec<Project>,
}

impl History {
    /// Call before changing the project.
    pub fn record(&mut self, before: &Project) {
        if self.undo.last() == Some(before) {
            return;
        }
        self.undo.push(before.clone());
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }
    pub fn undo(&mut self, current: &mut Project) -> bool {
        match self.undo.pop() {
            Some(previous) => {
                self.redo.push(std::mem::replace(current, previous));
                true
            }
            None => false,
        }
    }
    pub fn redo(&mut self, current: &mut Project) -> bool {
        match self.redo.pop() {
            Some(next) => {
                self.undo.push(std::mem::replace(current, next));
                true
            }
            None => false,
        }
    }
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(kind: MediaKind, duration: f64) -> Media {
        Media {
            id: new_id(),
            path: PathBuf::from(format!("C:/m/{}.mp4", new_id())),
            name: "m".into(),
            kind,
            duration,
            width: 1920,
            height: 1080,
            has_audio: kind != MediaKind::Image,
            frame_rate: 30.0,
            attributes: Attributes::default(),
        }
    }

    #[test]
    fn a_slower_clip_moves_what_comes_after_it() {
        let (mut project, media) = project_with(4.0);
        let first = project.place(&media, Some(0), 0.0).unwrap();
        let second = project.place(&media, Some(0), 4.0).unwrap();
        let title = project.add_title(5.0);
        project.add_marker(6.0, "");
        // Without the ripple a slower clip stops at the next one.
        let mut kept = project.clone();
        kept.set_speed(&first, 0.5);
        assert_eq!(kept.clip(&first).unwrap().duration, 4.0);
        assert_eq!(kept.clip(&second).unwrap().start, 4.0);
        // With it, everything after moves along by the 4 seconds it grew.
        assert!(project.set_speed_ripple(&first, 0.5));
        assert_eq!(project.clip(&first).unwrap().duration, 8.0);
        assert_eq!(project.clip(&second).unwrap().start, 8.0);
        let moved = project.titles.iter().find(|t| t.id == title).unwrap();
        assert_eq!((moved.start, moved.end), (9.0, 9.0 + 3.0));
        assert_eq!(project.markers[0].t, 10.0);
        // Faster again, and they come back.
        assert!(project.set_speed_ripple(&first, 2.0));
        assert_eq!(project.clip(&first).unwrap().duration, 2.0);
        assert_eq!(project.clip(&second).unwrap().start, 2.0);
    }

    #[test]
    fn a_blur_box_is_whole_even_pixels_inside_the_frame_and_moves_with_time() {
        let (mut project, video) = project_with(20.0);
        project.place(&video, None, 0.0).unwrap();
        let id = project.add_blur(2.0, 5.0, None);
        let full = project.blurs[0].clone();
        assert_eq!(full.pixels(1920, 1080), (0, 0, 1920, 1080));
        let part = Blur { x: 0.1001, y: 0.333, w: 0.25, h: 0.1, ..full.clone() };
        let (x, y, w, h) = part.pixels(1920, 1080);
        assert!([x, y, w, h].iter().all(|n| n % 2 == 0), "{:?}", (x, y, w, h));
        assert!(x <= 192 && x + w >= 672 && y <= 360 && y + h >= 467, "covers the box: {:?}", (x, y, w, h));
        let mut wild = Blur { x: 0.95, y: -0.2, w: 0.5, h: 0.001, strength: 4.0, ..full.clone() };
        wild.tidy();
        assert!(wild.x + wild.w <= 1.0 && wild.y >= 0.0 && wild.h >= SMALLEST_BLUR && wild.strength <= 1.0);
        assert!((part.sigma(1080) - 0.5 * 0.04 * 1080.0).abs() < 1e-3);
        // It moves with what's after a stretch taken out, goes when its time does, and is deleted by id.
        project.blurs.push(Blur { id: "late".into(), start: 10.0, end: 12.0, ..full.clone() });
        project.remove_range(0.0, 1.0);
        assert_eq!((project.blurs[0].start, project.blurs[0].end), (1.0, 4.0));
        assert_eq!(project.blurs[1].start, 9.0);
        assert_eq!(project.delete(&[id]), 1);
        assert_eq!(project.blurs.len(), 1);
    }

    #[test]
    fn what_is_under_a_full_frame_picture_still_shows() {
        let (mut project, video) = project_with(10.0);
        let under = project.place(&video, None, 0.0).unwrap();
        let top = project.add_track(TrackKind::Video);
        let picture = project.add_media(media(MediaKind::Image, 0.0));
        let logo = project.place(&picture, Some(top), 0.0).unwrap();
        project.clip_mut(&logo).unwrap().place = Placement::default();
        let layers = project.layers_at(1.0);
        assert_eq!(layers.len(), 2, "the picture and the video under it: {layers:?}");
        assert_eq!(project.clip_on(layers[1], 1.0).unwrap().0.id, under);
        // A full-frame video on top still hides what's under it.
        let cover = project.place(&video, Some(top), 6.0).unwrap();
        project.clip_mut(&cover).unwrap().place = Placement::default();
        assert_eq!(project.layers_at(7.0).len(), 1);
    }

    #[test]
    fn an_excerpt_is_the_timeline_between_two_times_from_zero() {
        let (mut project, video) = project_with(20.0);
        let first = project.place(&video, None, 0.0).unwrap();
        project.trim_end(&first, 6.0);
        let second = project.place(&video, None, 6.0).unwrap();
        project.trim_end(&second, 12.0);
        project.clip_mut(&second).unwrap().source_in = 3.0;
        // A locked overlay across the whole stretch is cut too: the part shows what the timeline shows there.
        let overlay = project.add_track(TrackKind::Video);
        let over = project.place(&video, Some(overlay), 1.0).unwrap();
        project.trim_end(&over, 11.0);
        project.tracks[overlay].locked = true;
        project.add_title(4.0);
        let part = project.excerpt(4.0, 9.0);
        assert!((part.duration() - 5.0).abs() < 1e-6, "{}", part.duration());
        let mut clips: Vec<(f64, f64, f64)> = part.tracks.iter().flat_map(|t| t.clips.iter()).map(|c| (c.start, c.duration, c.source_in)).collect();
        clips.sort_by(|a, b| a.partial_cmp(b).unwrap());
        // The first clip's last 2 s, the overlay from 4 s to 9 s (3 s into it), and the second clip's first 3 s.
        assert_eq!(clips, [(0.0, 2.0, 4.0), (0.0, 5.0, 3.0), (2.0, 3.0, 3.0)]);
        assert_eq!((part.titles[0].start, part.titles[0].end), (0.0, 3.0));
        // The project itself is untouched.
        assert_eq!(project.clip(&first).unwrap().duration, 6.0);
        assert!(project.tracks[overlay].locked);
    }

    #[test]
    fn a_stretch_taken_out_closes_up_every_unlocked_track() {
        let (mut project, footage) = project_with(10.0);
        // One 10 s clip with its sound on an audio track, a title and a marker after the stretch, and a locked track.
        let video = project.place(&footage, Some(0), 0.0).unwrap();
        let sound = project.detach_sound(&video).unwrap();
        let title = project.add_title(6.0);
        project.add_marker(8.0, "");
        project.add_marker(3.0, "inside");
        let locked = project.add_track(TrackKind::Video);
        let still = project.place(&footage, Some(locked), 2.0).unwrap();
        project.tracks[locked].locked = true;
        assert!(project.remove_range(2.0, 5.0));
        // The clip is in two: 0-2 and the rest (from 5 s of its source) right after; its sound the same, still linked.
        let main: Vec<(f64, f64, f64)> = project.tracks.iter().find(|t| t.clips.iter().any(|c| c.id == video)).unwrap()
            .clips.iter().map(|c| (c.start, c.duration, c.source_in)).collect();
        assert_eq!(main, [(0.0, 2.0, 0.0), (2.0, 5.0, 5.0)]);
        let right = project.right_neighbor(&video).unwrap();
        assert!(project.linked(&right).is_some_and(|s| s != sound && project.clip(&s).unwrap().start == 2.0));
        let t = project.titles.iter().find(|t| t.id == title).unwrap();
        assert_eq!((t.start, t.end), (3.0, 6.0));
        assert_eq!(project.markers.iter().map(|m| m.t).collect::<Vec<_>>(), [5.0]);
        assert_eq!(project.clip(&still).unwrap().start, 2.0, "the locked track stays");
        assert_eq!(project.duration(), 12.0);
    }

    /// Four 4-second clips end to end on the first video track, from 0 to 16.
    fn four_in_a_row(project: &mut Project, footage: &str, track: usize) -> Vec<String> {
        (0..4).map(|i| project.place(footage, Some(track), i as f64 * 4.0).unwrap()).collect()
    }

    fn starts(project: &Project, ids: &[String]) -> Vec<f64> {
        ids.iter().map(|id| (project.clip(id).unwrap().start * 1000.0).round() / 1000.0).collect()
    }

    #[test]
    fn dragged_clips_go_in_between_and_what_follows_makes_room() {
        let (mut project, footage) = project_with(4.0);
        // An overlay on a second video track (on top, so the main track is 1), and music on a locked audio track.
        let overlay_track = project.add_track(TrackKind::Video);
        let row = four_in_a_row(&mut project, &footage, 1);
        let overlay = project.place(&footage, Some(overlay_track), 9.0).unwrap();
        let music = project.add_media(media(MediaKind::Audio, 30.0));
        let song = project.place(&music, Some(2), 9.0).unwrap();
        project.tracks[2].locked = true;
        project.add_marker(10.0, "");
        let title = project.add_title(11.0);
        // The second clip, dragged so it starts just past where the third did: it goes in before the third, and
        // everything from there on moves later by its length, on every track but the locked one.
        let landing = project.move_clips(&[row[1].clone()], 4.5, 0).unwrap();
        assert_eq!(landing, Landing { insert_at: Some(8.0), pushed: 4.0 });
        assert_eq!(starts(&project, &row), [0.0, 8.0, 12.0, 16.0]);
        assert_eq!(project.clip(&overlay).unwrap().start, 13.0);
        assert_eq!(project.clip(&song).unwrap().start, 9.0);
        assert_eq!(project.markers[0].t, 14.0);
        assert_eq!(project.titles.iter().find(|t| t.id == title).unwrap().start, 15.0);
    }

    #[test]
    fn a_clip_nudged_among_others_stays_and_a_reordered_one_goes_in_at_the_cut() {
        let (mut project, footage) = project_with(4.0);
        let row = four_in_a_row(&mut project, &footage, 0);
        let before = project.clone();
        // Half a second right: it would cover the next clip, and the nearest cut is where it already is.
        assert_eq!(project.move_clips(&[row[1].clone()], 0.5, 0), Some(Landing::default()));
        assert_eq!(project, before);
        // Dropped onto the last clip: it goes in before it, and its old spot stays open.
        let landing = project.move_clips(&[row[1].clone()], 8.2, 0).unwrap();
        assert_eq!(landing.insert_at, Some(12.0));
        assert_eq!(starts(&project, &row), [0.0, 12.0, 8.0, 16.0]);
    }

    #[test]
    fn selected_clips_move_together_keeping_their_spacing() {
        let (mut project, footage) = project_with(4.0);
        let row = four_in_a_row(&mut project, &footage, 0);
        let picked = [row[0].clone(), row[2].clone()];
        // Past the end, where they fit as they are.
        assert_eq!(project.move_clips(&picked, 20.0, 0), Some(Landing::default()));
        assert_eq!(starts(&project, &row), [20.0, 4.0, 28.0, 12.0]);
        // Not before the start of the timeline: the earliest stops at 0 (where the first clip was).
        let (mut project, footage) = project_with(4.0);
        let row = four_in_a_row(&mut project, &footage, 0);
        project.move_clips(&[row[2].clone(), row[3].clone()], -30.0, 0).unwrap();
        assert_eq!(starts(&project, &row), [8.0, 12.0, 0.0, 4.0]);
    }

    #[test]
    fn selected_clips_change_tracks_only_when_all_of_them_can() {
        let (mut project, footage) = project_with(4.0);
        let top = project.add_track(TrackKind::Video);
        let row = four_in_a_row(&mut project, &footage, 1);
        // One row up: onto the top video track.
        project.move_clips(&[row[0].clone()], 0.0, -1).unwrap();
        assert_eq!(project.find(&row[0]).unwrap().track, top);
        // Two rows up there's no track: it stays on its own, moving in time only.
        project.move_clips(&[row[1].clone()], 20.0, -2).unwrap();
        assert_eq!(project.find(&row[1]).unwrap().track, 1);
        assert_eq!(project.clip(&row[1]).unwrap().start, 24.0);
        // Down onto the audio track: not a video track, so it stays.
        project.move_clips(&[row[2].clone()], 0.0, 1).unwrap();
        assert_eq!(project.find(&row[2]).unwrap().track, 1);
    }

    #[test]
    fn dropped_media_goes_where_it_is_let_go() {
        let (mut project, footage) = project_with(4.0);
        let row: Vec<String> = (0..2).map(|i| project.place(&footage, Some(0), i as f64 * 4.0).unwrap()).collect();
        // Onto the second clip, nearer its start: in before it, and it moves on.
        let (new, landing) = project.place_at(&footage, Some(0), 5.0).unwrap();
        assert_eq!(landing.insert_at, Some(4.0));
        assert_eq!(project.clip(&new).unwrap().start, 4.0);
        assert_eq!(starts(&project, &row), [0.0, 8.0]);
        // In empty space it goes exactly there.
        let (far, landing) = project.place_at(&footage, Some(0), 20.0).unwrap();
        assert_eq!((project.clip(&far).unwrap().start, landing), (20.0, Landing::default()));
        // A little too late for a gap: it ends against the clip after the gap, and nothing moves.
        let (fitted, landing) = project.place_at(&footage, Some(0), 17.0).unwrap();
        assert_eq!((project.clip(&fitted).unwrap().start, landing), (16.0, Landing::default()));
        // Not on a locked track.
        project.tracks[0].locked = true;
        assert!(project.place_at(&footage, Some(0), 30.0).is_none());
    }

    fn project_with(duration: f64) -> (Project, String) {
        let mut project = Project::new("Test");
        let id = project.add_media(media(MediaKind::Video, duration));
        (project, id)
    }

    #[test]
    fn a_grabbed_frame_goes_in_front_of_its_clip_half_size_and_colored_alike() {
        let (mut project, video) = project_with(20.0);
        let source = project.place(&video, None, 0.0).unwrap();
        project.clip_mut(&source).unwrap().lut = Some(PathBuf::from("C:/looks/warm.cube"));
        let below = project.find(&source).unwrap().track;
        let frame = project.add_media(media(MediaKind::Image, 0.0));
        let grab = project.place_grab(&frame, &source, 3.0).unwrap();
        let (track, clip) = (project.find(&grab).unwrap().track, project.clip(&grab).unwrap().clone());
        let below = project.find(&source).unwrap().track.max(below);
        assert!(track < below, "in front of the video: track {track}, video on {below}");
        assert_eq!((clip.start, clip.duration), (3.0, STILL_SECONDS));
        let shown = clip.place.shown();
        assert!((shown[2] - shown[0] - 0.5).abs() < 0.01, "half the frame wide: {:?}", clip.place);
        assert_eq!(clip.lut, project.clip(&source).unwrap().lut);
        // A second grab overlapping the first doesn't cover it: it gets a track of its own.
        let again = project.place_grab(&frame, &source, 4.0).unwrap();
        assert_ne!(project.find(&again).unwrap().track, project.find(&grab).unwrap().track);
        assert_eq!(project.clip(&again).unwrap().start, 4.0);
    }

    #[test]
    fn a_frame_to_edit_lies_exactly_over_its_clip_until_the_clip_ends() {
        let (mut project, video) = project_with(20.0);
        let source = project.place(&video, None, 0.0).unwrap();
        project.trim_end(&source, 8.0);
        {
            let clip = project.clip_mut(&source).unwrap();
            clip.framing = Framing::Fill { x: 0.3, y: 0.5 };
            clip.place.scale = 0.8;
        }
        let frame = project.add_media(media(MediaKind::Image, 0.0));
        let edit = project.place_frame_edit(&frame, &source, 6.0).unwrap();
        let (track, clip) = (project.find(&edit).unwrap().track, project.clip(&edit).unwrap().clone());
        assert!(track < project.find(&source).unwrap().track, "in front of the video");
        let from = project.clip(&source).unwrap();
        assert_eq!((clip.framing, clip.place), (from.framing, from.place), "lined up with the video");
        assert_eq!((clip.start, clip.duration), (6.0, 2.0), "stops where the clip does");
        let early = project.place_frame_edit(&frame, &source, 1.0).unwrap();
        assert_eq!(project.clip(&early).unwrap().duration, STILL_SECONDS);
    }

    #[test]
    fn pasted_clips_keep_their_settings_and_spacing_and_never_overlap() {
        let (mut project, video) = project_with(10.0);
        let first = project.place(&video, None, 0.0).unwrap();
        project.trim_end(&first, 2.0);
        let second = project.place(&video, None, 3.0).unwrap();
        project.trim_end(&second, 5.0);
        project.clip_mut(&first).unwrap().volume = 0.5;
        let sound = project.detach_sound(&second).unwrap();
        let copied = project.copy_clips(&[first.clone(), second.clone()]);
        assert_eq!(copied.len(), 3, "the detached sound goes with its video clip");

        // A duplicate goes right after the last of them.
        let end = project.end_of(&[first.clone(), second.clone()]).unwrap();
        assert_eq!(end, 5.0);
        let made = project.paste_clips(&copied, end);
        assert_eq!(made.len(), 3);
        let starts: Vec<f64> = made.iter().map(|id| project.clip(id).unwrap().start).collect();
        assert_eq!(starts, [5.0, 8.0, 8.0]);
        assert_eq!(project.clip(&made[0]).unwrap().volume, 0.5);
        // The copies are linked to each other, not to the originals.
        let copy_sound = made.iter().find(|id| project.clip(id).unwrap().link.as_deref() == Some(made[1].as_str())).unwrap();
        assert_ne!(copy_sound, &sound);
        assert_eq!(project.linked(&made[1]).as_ref(), Some(copy_sound));

        // Pasting where clips already are moves the whole paste to the first place it fits.
        let again = project.paste_clips(&copied, 1.0);
        let starts: Vec<f64> = again.iter().map(|id| project.clip(id).unwrap().start).collect();
        assert_eq!(starts, [10.0, 13.0, 13.0]);
        for track in &project.tracks {
            for pair in track.clips.windows(2) {
                assert!(pair[0].end() <= pair[1].start + 1e-9, "{:?}", track.clips.iter().map(|c| (c.start, c.duration)).collect::<Vec<_>>());
            }
        }
        assert_eq!(project.next_cut(2.5, false), Some(3.0));
        assert_eq!(project.next_cut(2.5, true), Some(2.0));
        assert_eq!(project.next_cut(0.0, true), None);
    }

    #[test]
    fn placing_puts_clips_on_the_right_kind_of_track_without_overlap() {
        let (mut project, video) = project_with(10.0);
        let audio = project.add_media(media(MediaKind::Audio, 4.0));
        let first = project.place(&video, None, 0.0).unwrap();
        let second = project.place(&video, None, 5.0).unwrap();
        assert_eq!(
            project.clip(&second).unwrap().start,
            10.0,
            "a clip placed over another moves after it"
        );
        let sound = project.place(&audio, Some(0), 2.0).unwrap();
        let at = project.find(&sound).unwrap();
        assert_eq!(
            project.tracks[at.track].kind,
            TrackKind::Audio,
            "audio never lands on a video track"
        );
        assert_eq!(
            project.find(&first).unwrap().track,
            project.find(&second).unwrap().track
        );
        assert_eq!(project.duration(), 20.0);
    }

    /// A minute of a ten-minute video at the start of the timeline, with a second layer of it grouped on a track
    /// above (as Video Chat hands over a stacked Short), and a caption.
    fn grouped_short() -> (Project, String, String) {
        let (mut project, video) = project_with(600.0);
        let base = project.place(&video, None, 0.0).unwrap();
        let top = project.add_track(TrackKind::Video);
        let layer = project.place(&video, Some(top), 0.0).unwrap();
        for id in [&base, &layer] {
            let clip = project.clip_mut(id).unwrap();
            (clip.source_in, clip.duration, clip.group) = (120.0, 60.0, Some("g".into()));
        }
        project.captions.push(Caption {
            id: new_id(),
            start: 1.0,
            end: 2.0,
            text: "hi".into(),
            words: Vec::new(),
            clip: Some(base.clone()),
        });
        (project, base, layer)
    }

    #[test]
    fn grouped_layers_trim_move_split_and_delete_together() {
        let (mut project, base, layer) = grouped_short();
        assert_eq!(project.partners(&base), vec![layer.clone()]);
        assert!(project.trim_end(&base, 50.0));
        assert_eq!(project.clip(&layer).unwrap().duration, 50.0);
        assert!(project.trim_start(&layer, 10.0));
        let (b, l) = (project.clip(&base).unwrap(), project.clip(&layer).unwrap());
        assert_eq!((b.start, b.source_in, b.duration), (10.0, 130.0, 40.0));
        assert_eq!((l.start, l.source_in, l.duration), (10.0, 130.0, 40.0));
        assert!(project.move_clip(&base, 20.0, project.find(&base).unwrap().track));
        assert_eq!(project.clip(&layer).unwrap().start, 20.0);
        let right = project.split(&base, 40.0).unwrap();
        let right_layer = project.partners(&right);
        assert_eq!(
            right_layer.len(),
            1,
            "the right halves make a group of their own"
        );
        assert_ne!(project.clip(&right).unwrap().group, Some("g".into()));
        assert_eq!(project.partners(&base), vec![layer.clone()]);
        assert_eq!(project.delete(&[right.clone()]), 2);
        assert!(project.ungroup(&base));
        assert!(project.partners(&base).is_empty());
    }

    #[test]
    fn a_clip_at_the_start_shows_earlier_footage_by_moving_everything_along() {
        let (mut project, base, layer) = grouped_short();
        let (video, title) = (
            project.clip(&base).unwrap().media_id.clone(),
            project.add_title(30.0),
        );
        let after = project
            .place(&video, Some(project.find(&base).unwrap().track), 60.0)
            .unwrap();
        assert_eq!(project.extend_start(&base, 5.0), 5.0);
        let (b, l) = (project.clip(&base).unwrap(), project.clip(&layer).unwrap());
        assert_eq!((b.start, b.source_in, b.duration), (0.0, 115.0, 65.0));
        assert_eq!((l.start, l.source_in, l.duration), (0.0, 115.0, 65.0));
        assert_eq!(
            project.clip(&after).unwrap().start,
            65.0,
            "what came after moves along"
        );
        assert_eq!(
            project.titles.iter().find(|t| t.id == title).unwrap().start,
            35.0
        );
        assert_eq!(
            project.captions[0].start, 6.0,
            "captions stay on their words"
        );
        // Footage only goes back so far.
        assert_eq!(project.extend_start(&base, 500.0), 115.0);
        assert_eq!(project.clip(&layer).unwrap().source_in, 0.0);
        assert_eq!(project.extend_start(&base, 1.0), 0.0);
    }

    #[test]
    fn a_clip_shows_later_footage_and_the_next_clip_moves_along() {
        let (mut project, base, layer) = grouped_short();
        let video = project.clip(&base).unwrap().media_id.clone();
        let after = project
            .place(&video, Some(project.find(&base).unwrap().track), 60.0)
            .unwrap();
        assert_eq!(project.extend_end(&base, 5.0), 5.0);
        assert_eq!(project.clip(&layer).unwrap().duration, 65.0);
        assert_eq!(project.clip(&after).unwrap().start, 65.0);
        assert_eq!(project.extend_end(&base, 1000.0), 600.0 - 120.0 - 65.0);
    }

    #[test]
    fn the_same_file_is_added_once() {
        let mut project = Project::new("Test");
        let m = media(MediaKind::Video, 3.0);
        let first = project.add_media(m.clone());
        let second = project.add_media(Media { id: new_id(), ..m });
        assert_eq!(first, second);
        assert_eq!(project.media.len(), 1);
    }

    #[test]
    fn stills_get_five_seconds_and_can_be_stretched() {
        let mut project = Project::new("Test");
        let still = project.add_media(media(MediaKind::Image, 0.0));
        let clip = project.place(&still, None, 1.0).unwrap();
        assert_eq!(project.clip(&clip).unwrap().duration, STILL_SECONDS);
        assert!(project.trim_end(&clip, 30.0));
        assert_eq!(project.clip(&clip).unwrap().end(), 30.0);
        assert!(project.trim_start(&clip, 0.0));
        assert_eq!(project.clip(&clip).unwrap().start, 0.0);
        assert_eq!(project.clip(&clip).unwrap().source_in, 0.0);
    }

    #[test]
    fn crossfade_uses_the_previous_clips_unused_source_tail() {
        let mut project = Project::new("Crossfade");
        let first = project.add_media(media(MediaKind::Video, 10.0));
        let second = project.add_media(media(MediaKind::Video, 10.0));
        let outgoing = project.place(&first, None, 0.0).unwrap();
        project.trim_end(&outgoing, 8.0);
        let incoming = project.place(&second, None, 8.0).unwrap();
        assert_eq!(project.crossfade_limit(&incoming), 2.0);
        project.set_crossfade(&incoming, 1.0);
        let (old, _, new, _, progress) = project.crossfade_at(8.5).unwrap();
        assert_eq!(
            (old.id.as_str(), new.id.as_str()),
            (outgoing.as_str(), incoming.as_str())
        );
        assert!((progress - 0.5).abs() < 1e-9);
        assert_eq!(project.crossfade_after(&outgoing), 1.0);
        assert!(project.crossfade_at(9.0).is_none());
        project.clip_mut(&outgoing).unwrap().source_in = 2.0;
        assert_eq!(
            project.crossfade_after(&outgoing),
            0.0,
            "no source handle means no transition"
        );
    }

    #[test]
    fn focus_tracks_become_short_crop_expressions() {
        let line: Vec<Focus> = (0..=40)
            .map(|i| Focus {
                t: i as f64 * 0.25,
                x: i as f32 / 40.0,
                y: 0.5,
            })
            .collect();
        assert_eq!(
            simplify_track(&line, 0.02, 40).len(),
            2,
            "a straight pan needs only its ends"
        );
        let zigzag: Vec<Focus> = (0..200)
            .map(|i| Focus {
                t: i as f64 * 0.25,
                x: (i % 2) as f32,
                y: 0.5,
            })
            .collect();
        assert!(simplify_track(&zigzag, 0.02, 30).len() <= 30);
        let two = [
            Focus {
                t: 1.0,
                x: 0.2,
                y: 0.5,
            },
            Focus {
                t: 3.0,
                x: 0.8,
                y: 0.5,
            },
        ];
        // From source time 2 at double speed: the first point was half a second of frames ago, the last is in half.
        assert_eq!(
            focus_expression(&two, 2.0, 2.0, |f| f.x),
            "0.2000*lt(t,-0.500)+(0.2000+0.600000*(t-(-0.500)))*gte(t,-0.500)*lt(t,0.500)+0.8000*gte(t,0.500)"
        );
    }

    #[test]
    fn media_searches_go_by_words_tags_and_stars() {
        let mut clip = Media {
            name: "Stream Highlights.mp4".into(),
            ..media(MediaKind::Video, 10.0)
        };
        assert!(clip.add_tag("Funny") && !clip.add_tag(" funny ") && !clip.add_tag(""));
        clip.attributes.notes = "the boss fight".into();
        clip.attributes.rating = 3;
        for query in [
            "",
            "highlights",
            "BOSS stream",
            "#funny",
            "3*",
            "★★",
            "funny 1*",
        ] {
            assert!(clip.matches(query), "{query:?} should match");
        }
        for query in ["#fun", "4*", "★★★★", "boss intro"] {
            assert!(!clip.matches(query), "{query:?} shouldn't match");
        }
    }

    #[test]
    fn tone_curves_bend_only_what_was_moved() {
        assert_eq!(Curves::default().filter(), None);
        let lifted = Curves {
            master: [0.0, 0.3, 0.5, 0.75, 1.0],
            ..Default::default()
        };
        assert_eq!(
            lifted.filter().unwrap(),
            "curves=interp=pchip:master='0/0.000 0.25/0.300 0.5/0.500 0.75/0.750 1/1.000'"
        );
        // Straight stays straight; a bent curve passes through its points and never overshoots them.
        for x in [0.0, 0.1, 0.5, 0.9, 1.0] {
            assert!((curve_at(&CURVE_KNOTS, x) - x).abs() < 1e-5);
        }
        assert!((curve_at(&lifted.master, 0.25) - 0.3).abs() < 1e-5);
        let samples: Vec<f32> = (0..=100)
            .map(|i| curve_at(&lifted.master, i as f32 / 100.0))
            .collect();
        assert!(
            samples.windows(2).all(|w| w[1] >= w[0]),
            "a rising curve keeps rising"
        );
    }

    #[test]
    fn detached_sound_stays_with_its_video() {
        let (mut project, video) = project_with(10.0);
        let picture = project.place(&video, None, 0.0).unwrap();
        let sound = project.detach_sound(&picture).unwrap();
        let track_of = |p: &Project, id: &str| p.tracks[p.find(id).unwrap().track].kind;
        assert_eq!(
            (track_of(&project, &picture), track_of(&project, &sound)),
            (TrackKind::Video, TrackKind::Audio)
        );
        assert_eq!(
            project
                .audible_clips()
                .iter()
                .map(|(c, _)| c.id.clone())
                .collect::<Vec<_>>(),
            vec![sound.clone()],
            "only the sound clip plays"
        );
        assert!(project.detach_sound(&picture).is_none(), "already detached");
        let span = |p: &Project, id: &str| {
            let c = p.clip(id).unwrap();
            (c.start, c.end(), c.source_in)
        };
        // Moves, trims and slips go to both.
        assert!(project.move_clip(&picture, 2.0, project.find(&picture).unwrap().track));
        project.trim_end(&sound, 8.0);
        project.slip(&picture, 1.0);
        assert_eq!(
            (span(&project, &picture), span(&project, &sound)),
            ((2.0, 8.0, 1.0), (2.0, 8.0, 1.0))
        );
        // A move the sound has no room for moves neither.
        let other = project.add_media(media(MediaKind::Audio, 3.0));
        let audio_track = project.find(&sound).unwrap().track;
        project.place(&other, Some(audio_track), 9.0).unwrap();
        assert!(!project.move_clip(&picture, 5.0, project.find(&picture).unwrap().track));
        assert_eq!(span(&project, &picture), (2.0, 8.0, 1.0));
        // Splits split both, and the right halves are linked to each other; deleting one deletes the other.
        let right = project.split(&picture, 4.0).unwrap();
        let right_sound = project.linked(&right).unwrap();
        assert_eq!(
            (span(&project, &right_sound), project.linked(&sound)),
            ((4.0, 8.0, 3.0), Some(picture.clone()))
        );
        assert_eq!(project.delete(&[right.clone()]), 2);
        assert!(project.clip(&right_sound).is_none());
        // Unlinked, the video clip stays quiet and the sound clip plays on.
        assert!(project.unlink(&sound));
        assert_eq!(
            (
                project.clip(&picture).unwrap().volume,
                project.linked(&picture)
            ),
            (0.0, None)
        );
        let playing: Vec<String> = project
            .audible_clips()
            .iter()
            .map(|(c, _)| c.id.clone())
            .collect();
        assert!(
            playing.contains(&sound) && !playing.contains(&picture),
            "{playing:?}"
        );
    }

    #[test]
    fn captions_know_which_word_is_said() {
        assert_eq!(word_spans(" Hi  there\nyou"), vec![1..3, 5..10, 11..14]);
        let word = |text: &str, start: f64, end: f64| Word {
            text: text.into(),
            start,
            end,
        };
        let mut caption = Caption {
            id: "c".into(),
            start: 1.0,
            end: 3.0,
            text: "Hi there".into(),
            words: vec![word("Hi", 1.2, 1.5), word(" there", 2.0, 2.4)],
            clip: None,
        };
        assert_eq!(
            [1.1, 1.2, 1.9, 2.0, 2.9, 3.0].map(|t| caption.word_at(t)),
            [None, Some(0), Some(0), Some(1), Some(1), None]
        );
        caption.text = "Hi there you".into();
        assert_eq!(
            caption.word_at(2.0),
            None,
            "edited text no longer matches its word times"
        );
    }

    #[test]
    fn sound_becomes_pan_and_eq_filters() {
        assert_eq!(Sound::default().filter(), None);
        let shaped = Sound {
            pan: 0.5,
            low: 3.0,
            ..Default::default()
        };
        assert_eq!(
            shaped.filter().unwrap(),
            "pan=stereo|c0=0.500*c0|c1=1.000*c1,lowshelf=f=120:t=s:w=1:g=3.00"
        );
    }

    #[test]
    fn color_wheels_at_rest_add_no_filter() {
        assert_eq!(Grade::default().filter(), None);
        let warm = Grade {
            wheels: Wheels {
                gain: Wheel {
                    r: 0.2,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let filter = warm.filter().unwrap();
        assert!(
            filter.starts_with("lutrgb=r='maxval*pow(clip((1.2000)*")
                && filter.contains(":g='maxval*pow(clip((1.0000)*"),
            "{filter}"
        );
    }

    #[test]
    fn sliding_moves_a_clip_between_its_neighbors() {
        let (mut project, video) = project_with(10.0);
        let a = project.place(&video, None, 0.0).unwrap();
        project.trim_end(&a, 3.0); // 0..3, source 0..3
        let b = project.place(&video, None, 3.0).unwrap();
        project.trim_end(&b, 5.0); // 3..5, source 0..2
        let c = project.place(&video, None, 5.0).unwrap();
        project.trim_start(&c, 7.0);
        project.move_clip(&c, 5.0, project.find(&c).unwrap().track); // 5..13, source 2..10
        assert_eq!(
            (project.left_neighbor(&b), project.right_neighbor(&b)),
            (Some(a.clone()), Some(c.clone()))
        );
        assert!(project.slide(&b, 4.0));
        let at = |p: &Project, id: &str| {
            let clip = p.clip(id).unwrap();
            (clip.start, clip.end(), clip.source_in)
        };
        assert_eq!(
            (at(&project, &a), at(&project, &b), at(&project, &c)),
            ((0.0, 4.0, 0.0), (4.0, 6.0, 0.0), (6.0, 13.0, 3.0))
        );
        // Back towards the start: c has only 3 s of footage before its in point.
        project.slide(&b, 0.0);
        assert_eq!(
            (at(&project, &a), at(&project, &b), at(&project, &c)),
            ((0.0, 1.0, 0.0), (1.0, 3.0, 0.0), (3.0, 13.0, 0.0))
        );
    }

    #[test]
    fn rolling_moves_the_cut_within_both_sources() {
        let (mut project, video) = project_with(10.0);
        let a = project.place(&video, None, 0.0).unwrap();
        project.trim_end(&a, 4.0); // source 0..4
        let b = project.place(&video, None, 4.0).unwrap();
        project.trim_start(&b, 6.0); // at 6, source 2..10
        project.move_clip(&b, 4.0, project.find(&b).unwrap().track); // touching at 4, source 2..10 (ends at 12)
        assert_eq!(project.left_neighbor(&b), Some(a.clone()));
        assert!(project.roll(&a, &b, 5.0));
        let (ca, cb) = (
            project.clip(&a).unwrap().clone(),
            project.clip(&b).unwrap().clone(),
        );
        assert_eq!(
            (ca.duration, cb.start, cb.source_in, cb.end()),
            (5.0, 5.0, 3.0, 12.0)
        );
        project.roll(&a, &b, 0.0);
        assert_eq!(
            project.clip(&b).unwrap().start,
            2.0,
            "b can only reach back to its source's start (in point 0)"
        );
        assert_eq!(project.clip(&a).unwrap().end(), 2.0);
    }

    #[test]
    fn slipping_changes_the_source_not_the_place() {
        let (mut project, video) = project_with(10.0);
        let clip = project.place(&video, None, 2.0).unwrap();
        project.trim_end(&clip, 6.0); // plays source 0..4 at 2..6
        assert!(project.slip(&clip, 3.0));
        let slipped = project.clip(&clip).unwrap();
        assert_eq!(
            (slipped.start, slipped.duration, slipped.source_in),
            (2.0, 4.0, 3.0)
        );
        project.slip(&clip, 9.0);
        assert_eq!(
            project.clip(&clip).unwrap().source_in,
            6.0,
            "the source ends at 10"
        );
        project.slip(&clip, -2.0);
        assert_eq!(project.clip(&clip).unwrap().source_in, 0.0);
    }

    #[test]
    fn markers_stay_in_order_and_apart() {
        let (mut project, _) = project_with(10.0);
        assert!(project.add_marker(5.0, ""));
        assert!(project.add_marker(2.0, "scene"));
        assert!(!project.add_marker(5.01, ""), "within a frame of another");
        assert_eq!(
            project.markers.iter().map(|m| m.t).collect::<Vec<_>>(),
            vec![2.0, 5.0]
        );
        assert_eq!(
            (
                project.next_marker(2.0, false),
                project.next_marker(5.0, true),
                project.next_marker(6.0, false)
            ),
            (Some(5.0), Some(2.0), None)
        );
    }

    #[test]
    fn scene_cuts_become_markers_where_clips_play_them() {
        let (mut project, video) = project_with(10.0);
        let clip = project.place(&video, None, 2.0).unwrap();
        project.trim_start(&clip, 3.0); // plays source 1..10 from timeline 3
        assert_eq!(
            project.mark_scenes(&video, &[0.5, 4.0, 9.0]),
            2,
            "0.5 s is trimmed off"
        );
        assert_eq!(
            project.markers.iter().map(|m| m.t).collect::<Vec<_>>(),
            vec![6.0, 11.0]
        );
        assert_eq!(project.mark_scenes(&video, &[4.0]), 0, "already marked");
    }

    #[test]
    fn locked_tracks_keep_their_clips_whole() {
        let (mut project, video) = project_with(10.0);
        let clip = project.place(&video, None, 0.0).unwrap();
        let at = project.find(&clip).unwrap().track;
        project.tracks[at].locked = true;
        assert!(project.split_all(5.0).is_empty());
        project.tracks[at].locked = false;
        assert_eq!(project.split_all(5.0).len(), 1);
        let json = serde_json::to_string(&project).unwrap();
        assert!(json.contains("\"locked\":false"));
    }

    #[test]
    fn split_makes_two_clips_that_play_the_same_source() {
        let (mut project, video) = project_with(10.0);
        let clip = project.place(&video, None, 2.0).unwrap();
        let right = project.split(&clip, 5.0).unwrap();
        let (l, r) = (
            project.clip(&clip).unwrap().clone(),
            project.clip(&right).unwrap().clone(),
        );
        assert_eq!((l.start, l.duration, l.source_in), (2.0, 3.0, 0.0));
        assert_eq!((r.start, r.duration, r.source_in), (5.0, 7.0, 3.0));
        assert_eq!(project.split(&clip, 2.01), None, "no slivers at the edges");
        assert_eq!(project.split_all(8.0).len(), 1);
    }

    #[test]
    fn ripple_delete_closes_the_gap_on_that_track_only() {
        let (mut project, video) = project_with(10.0);
        let a = project.place(&video, None, 0.0).unwrap();
        let b = project.place(&video, None, 10.0).unwrap();
        let c = project.place(&video, None, 25.0).unwrap();
        let other = project.add_track(TrackKind::Video);
        let d = project.place(&video, Some(other), 30.0).unwrap();
        assert_eq!(project.ripple_delete(&[b.clone()]), 1);
        assert!(project.clip(&b).is_none());
        let starts: Vec<f64> = [&a, &c, &d]
            .iter()
            .map(|id| project.clip(id).unwrap().start)
            .collect();
        assert_eq!(
            starts,
            vec![0.0, 15.0, 30.0],
            "c moves left by b's length; the other track stays"
        );
    }

    #[test]
    fn new_captions_replace_the_ones_in_their_stretch() {
        let (mut project, _) = project_with(10.0);
        let caption = |id: &str, start: f64, end: f64| Caption {
            id: id.into(),
            start,
            end,
            text: id.into(),
            words: Vec::new(),
            clip: None,
        };
        project.add_captions(
            0.0,
            30.0,
            vec![
                caption("a", 1.0, 2.0),
                caption("b", 12.0, 14.0),
                caption("c", 25.0, 27.0),
            ],
        );
        project.add_captions(10.0, 20.0, vec![caption("d", 11.0, 13.0)]);
        let ids: Vec<&str> = project.captions.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "d", "c"]);
        assert_eq!(project.caption_at(12.5).map(|c| c.id.as_str()), Some("d"));
        assert_eq!(project.caption_at(5.0), None);
        assert_eq!(project.delete(&["d".to_string()]), 1);
        assert_eq!(project.captions.len(), 2);
    }

    #[test]
    fn titles_last_three_seconds_and_can_make_an_end_card() {
        let (mut project, video) = project_with(10.0);
        project.place(&video, None, 0.0).unwrap();
        let id = project.add_title(9.0);
        assert_eq!(
            project.duration(),
            12.0,
            "a title past the clips makes the cut longer"
        );
        assert!(project.has_text());
        assert_eq!(project.delete(&[id]), 1);
        assert_eq!(project.duration(), 10.0);
    }

    #[test]
    fn titles_at_the_same_time_go_on_their_own_text_tracks() {
        let (mut project, _) = project_with(10.0);
        let a = project.add_title(2.0);
        let b = project.add_title(2.0);
        let c = project.add_title(3.0);
        // After the others are over, a title goes back on the first track.
        let d = project.add_title(6.0);
        let row = |p: &Project, id: &str| {
            let rows = p.title_rows();
            rows[p.titles.iter().position(|t| t.id == id).unwrap()]
        };
        assert_eq!(
            [&a, &b, &c, &d].map(|id| row(&project, id)),
            [0, 1, 2, 0]
        );
        // Moved onto a title on its track, a title goes on the first free one; emptied tracks close up.
        project.delete(&[b.clone()]);
        assert_eq!([&a, &c].map(|id| row(&project, id)), [0, 1]);
        project.title_mut(&d).unwrap().start = 3.5;
        project.title_mut(&d).unwrap().end = 6.5;
        assert_eq!(
            [&a, &c, &d].map(|id| row(&project, id)),
            [0, 1, 2],
            "d overlaps a and c"
        );
        // Old projects have no rows saved: overlapping titles still come apart.
        let json = serde_json::to_string(&project.titles[0]).unwrap();
        assert!(!json.contains("\"row\""), "row 0 isn't written: {json}");
    }

    #[test]
    fn speed_keeps_the_source_and_respects_the_next_clip() {
        let (mut project, video) = project_with(10.0);
        let a = project.place(&video, None, 0.0).unwrap();
        let b = project.place(&video, None, 12.0).unwrap();
        assert!(project.set_speed(&a, 2.0));
        let clip = project.clip(&a).unwrap().clone();
        assert_eq!((clip.duration, clip.source_time(2.0)), (5.0, 4.0));
        assert!(project.set_speed(&a, 0.5));
        assert_eq!(
            project.clip(&a).unwrap().duration,
            12.0,
            "slower would run into b at 12 s: it stops there"
        );
        // Splitting and trimming a fast clip move the source by twice the timeline.
        project.set_speed(&b, 2.0);
        let right = project.split(&b, 13.0).unwrap();
        assert_eq!(project.clip(&right).unwrap().source_in, 2.0);
        project.trim_start(&right, 13.5);
        assert_eq!(project.clip(&right).unwrap().source_in, 3.0);
    }

    #[test]
    fn only_unused_media_can_be_removed() {
        let (mut project, video) = project_with(10.0);
        let spare = project.add_media(media(MediaKind::Audio, 5.0));
        project.place(&video, None, 0.0).unwrap();
        assert!(!project.remove_media(&video), "a clip uses it");
        assert!(project.remove_media(&spare));
        assert_eq!(project.media.len(), 1);
    }

    #[test]
    fn a_placed_picture_is_cut_sized_and_put_where_it_shows() {
        let full = Placement::default();
        assert!(full.is_full());
        assert_eq!(full.shown(), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(
            full.filter(1920, 1080),
            None,
            "a full picture keeps its old graph"
        );
        // Half size in the top-right quarter, a quarter cut off its left.
        let place = Placement {
            x: 0.75,
            y: 0.25,
            scale: 0.5,
            crop: [0.25, 0.0, 0.0, 0.0],
        };
        assert_eq!(place.shown(), [0.625, 0.0, 1.0, 0.5]);
        let (chain, x, y) = place.filter(1920, 1080).unwrap();
        assert_eq!(
            chain,
            "crop=iw*0.7500:ih*1.0000:iw*0.2500:ih*0.0000,scale=720:540"
        );
        assert_eq!((x, y), (1200, 0));
        // Tidy keeps some picture and a usable size.
        let wild = Placement {
            scale: 0.0,
            crop: [0.7, 0.0, 0.7, 2.0],
            ..full
        }
        .tidy();
        assert_eq!(wild.scale, MIN_SCALE);
        assert!(wild.crop[0] + wild.crop[2] <= 1.0 - MIN_KEPT + 1e-6);
        assert!(wild.crop[3] <= 1.0 - MIN_KEPT);
    }

    #[test]
    fn tracks_below_a_placed_clip_show_until_one_fills_the_frame() {
        let (mut project, video) = project_with(10.0);
        let below = project.place(&video, None, 0.0).unwrap();
        let top = project.add_track(TrackKind::Video);
        let upper = project.place(&video, Some(top), 0.0).unwrap();
        let lower = project
            .tracks
            .iter()
            .position(|t| t.clips.iter().any(|c| c.id == below))
            .unwrap();
        assert_eq!(
            project.layers_at(1.0),
            vec![top],
            "a full clip hides what's below"
        );
        project.clip_mut(&upper).unwrap().place.scale = 0.5;
        assert_eq!(project.layers_at(1.0), vec![top, lower]);
        assert_eq!(project.clip_on(lower, 1.0).unwrap().0.id, below);
        project.tracks[lower].hidden = true;
        assert_eq!(
            project.layers_at(1.0),
            vec![top],
            "hidden tracks don't show"
        );
    }

    #[test]
    fn media_in_use_goes_with_its_clips_and_their_captions() {
        let (mut project, video) = project_with(10.0);
        let other = project.add_media(media(MediaKind::Video, 4.0));
        let first = project.place(&video, None, 0.0).unwrap();
        let second = project.place(&video, None, 10.0).unwrap();
        let sound = project.detach_sound(&first);
        let keep = project.place(&other, None, 20.0).unwrap();
        let caption = |id: &str, clip: &str, start: f64| Caption {
            id: id.into(),
            start,
            end: start + 1.0,
            text: "words".into(),
            words: Vec::new(),
            clip: Some(clip.into()),
        };
        project.add_captions(
            0.0,
            30.0,
            vec![caption("c1", &second, 11.0), caption("c2", &keep, 21.0)],
        );
        assert_eq!(project.clips_using(&video), 2 + sound.is_some() as usize);
        let removed = project.remove_media_with_clips(&video).unwrap();
        assert_eq!(removed, 2 + sound.is_some() as usize);
        assert!(project.media(&video).is_none());
        assert_eq!(project.clips_using(&video), 0);
        assert!(project.clip(&keep).is_some(), "other media's clips stay");
        assert_eq!(project.captions.len(), 1);
        assert_eq!(project.captions[0].id, "c2");
        assert_eq!(project.remove_media_with_clips(&video), None);
    }

    #[test]
    fn missing_media_is_only_what_the_timeline_uses() {
        let (mut project, video) = project_with(10.0);
        let unused = project.add_media(media(MediaKind::Video, 5.0));
        assert!(
            project.missing_media().is_empty(),
            "nothing on the timeline yet"
        );
        project.place(&video, None, 0.0).unwrap();
        let missing: Vec<&str> = project
            .missing_media()
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(
            missing,
            vec![video.as_str()],
            "C:/m/... doesn't exist; the unused {unused} doesn't count"
        );
    }

    #[test]
    fn captions_go_with_their_clip() {
        let (mut project, video) = project_with(10.0);
        let a = project.place(&video, None, 0.0).unwrap();
        let b = project.place(&video, None, 10.0).unwrap();
        let caption = |id: &str, start: f64, end: f64, clip: Option<&String>| Caption {
            id: id.into(),
            start,
            end,
            text: id.into(),
            words: vec![Word {
                text: id.into(),
                start,
                end,
            }],
            clip: clip.cloned(),
        };
        // a's caption knows its clip; b's is from an older project and goes by where it sits.
        project.add_captions(
            0.0,
            20.0,
            vec![
                caption("in a", 1.0, 2.0, Some(&a)),
                caption("in b", 12.0, 13.0, None),
            ],
        );
        // A clip on another track over the same time doesn't take a's caption with it.
        let other = project.add_track(TrackKind::Video);
        let c = project.place(&video, Some(other), 0.0).unwrap();
        project.move_clip(&c, 40.0, other);
        assert_eq!(project.captions[0].start, 1.0);
        let track = project.find(&b).unwrap().track;
        project.move_clip(&b, 30.0, track);
        assert_eq!(
            (project.captions[1].start, project.captions[1].words[0].end),
            (32.0, 33.0),
            "b's caption moved with b"
        );
        assert_eq!(project.captions[0].start, 1.0, "a's stayed");
        // Ripple-deleting a takes its caption and pulls b's caption left with b.
        project.ripple_delete(&[a]);
        assert_eq!(project.captions.len(), 1);
        assert_eq!(
            (project.clip(&b).unwrap().start, project.captions[0].start),
            (20.0, 22.0)
        );
    }

    #[test]
    fn trims_stay_inside_the_source_and_the_neighbors() {
        let (mut project, video) = project_with(10.0);
        let a = project.place(&video, None, 0.0).unwrap();
        let b = project.place(&video, None, 10.0).unwrap();
        assert!(project.trim_start(&b, 12.0));
        let clip = project.clip(&b).unwrap().clone();
        assert_eq!(
            (clip.start, clip.source_in, clip.duration),
            (12.0, 2.0, 8.0)
        );
        assert!(project.trim_start(&b, 5.0));
        assert_eq!(
            project.clip(&b).unwrap().start,
            10.0,
            "can't reveal before the source starts or cross clip a"
        );
        assert!(project.trim_end(&a, 15.0));
        assert_eq!(
            project.clip(&a).unwrap().end(),
            10.0,
            "can't run past the source"
        );
        assert!(project.trim_end(&a, 4.0));
        assert!(project.trim_end(&a, 99.0));
        assert_eq!(project.clip(&a).unwrap().end(), 10.0);
    }

    /// When an edge has nowhere to go, its limits cross: the earliest it can be comes after the latest. `f64::clamp`
    /// panics on that, and a panic closes all of Canopy. Here that's every edit that trims, on every kind of clip
    /// that gets there: files of unknown length, pieces shorter than a trim allows, and rounding.
    #[test]
    fn an_edge_with_nowhere_to_go_stays_put() {
        let edits: [(&str, fn(&mut Project, &Clip)); 6] = [
            ("left edge out", |p, c| { p.trim_start(&c.id, c.start - 1.0); }),
            ("left edge in", |p, c| { p.trim_start(&c.id, c.start + 0.05); }),
            ("right edge out", |p, c| { p.trim_end(&c.id, c.end() + 4.0); }),
            ("right edge in", |p, c| { p.trim_end(&c.id, c.end() - 0.05); }),
            ("more before", |p, c| { p.extend_start(&c.id, 5.0); }),
            ("more after", |p, c| { p.extend_end(&c.id, 5.0); }),
        ];
        let try_all = |project: &Project, id: &str, case: &str| {
            let clip = project.clip(id).unwrap().clone();
            for (edit, run) in edits {
                let mut edited = project.clone();
                run(&mut edited, &clip);
                for track in &edited.tracks {
                    let mut clips: Vec<&Clip> = track.clips.iter().collect();
                    clips.sort_by(|a, b| a.start.total_cmp(&b.start));
                    assert!(
                        clips.iter().all(|c| c.duration > 0.0 && c.start > -1e-9 && c.source_in > -1e-9),
                        "{case}, {edit}: {clips:?}"
                    );
                    assert!(
                        clips.windows(2).all(|w| w[0].end() < w[1].start + 1e-6),
                        "{case}, {edit}: clips overlap"
                    );
                }
            }
        };

        // Rounding differs from place to place, so each goes in many places.
        for start in (0..400).map(|i| i as f64 * 0.1) {
            for (case, kind, length) in [
                ("a video of unknown length", MediaKind::Video, 0.0),
                ("sound of unknown length", MediaKind::Audio, 0.0),
                ("a one-frame video", MediaKind::Video, 0.04),
            ] {
                let mut project = Project::new("Test");
                let id = project.add_media(media(kind, length));
                let clip = project.place(&id, None, start).unwrap();
                try_all(&project, &clip, case);
                // Two of them side by side, and the cut between them rolled.
                let next = project.place(&id, None, start + MIN_CLIP).unwrap();
                project.roll(&clip, &next, start + 1.0);
                try_all(&project, &next, case);
            }
            let (mut project, video) = project_with(10.0);
            let clip = project.place(&video, None, start).unwrap();
            project.trim_end(&clip, start);
            assert!((project.clip(&clip).unwrap().duration - MIN_CLIP).abs() < 1e-9);
            try_all(&project, &clip, "a clip trimmed as short as it goes");
        }

        // An ordinary video split two frames from either end: shorter than a trim allows.
        let frames = 2.0 / 30.0;
        let (mut project, video) = project_with(10.0);
        let first = project.place(&video, None, 0.0).unwrap();
        let rest = project.split(&first, frames).unwrap();
        let last = project.split(&rest, 10.0 - frames).unwrap();
        for id in [&first, &last] {
            assert!(project.clip(id).unwrap().duration < MIN_CLIP);
            try_all(&project, id, "a two-frame piece");
        }
        // There's footage to show past the first piece and before the last one, so their cuts still roll.
        let mut rolled = project.clone();
        assert!(rolled.roll(&first, &rest, 3.0) && rolled.roll(&rest, &last, 7.0));
        assert_eq!(rolled.clip(&rest).map(|c| (c.start, c.end())), Some((3.0, 7.0)));

        // With nowhere to go, the edge is where it was.
        let before = project.clip(&first).unwrap().clone();
        assert!(project.trim_end(&first, 4.0));
        assert!(project.trim_start(&first, 0.02));
        assert_eq!(project.clip(&first), Some(&before));
        // With room again, the same short piece still grows.
        project.delete(&[rest.clone()]);
        assert!(project.trim_end(&first, 4.0));
        assert_eq!(project.clip(&first).unwrap().end(), 4.0);

        // One frame left behind by a cut (as Codex's cuts make).
        let (mut project, video) = project_with(10.0);
        let clip = project.place(&video, None, 0.0).unwrap();
        assert!(project.remove_range(1.0 / 30.0, 4.0));
        try_all(&project, &clip, "a frame left by a cut");
    }

    /// An SVG in a project from before StreamCuts could draw them: a video of no length, in clips of 0.1 s.
    #[test]
    fn an_svg_saved_as_a_video_becomes_a_picture() {
        let (mut project, video) = project_with(10.0);
        let svg = project.add_media(Media {
            path: PathBuf::from("C:/m/logo.svg"),
            width: 0,
            height: 0,
            has_audio: false,
            frame_rate: 25.0,
            ..media(MediaKind::Video, 0.0)
        });
        let free = project.place(&svg, Some(0), 0.0).unwrap();
        let next = project.place(&svg, Some(0), 20.0).unwrap();
        project.place(&video, Some(0), 22.0).unwrap();
        // Slowed down to make it last longer, as someone might have tried.
        let slowed = project.place(&svg, Some(0), 40.0).unwrap();
        project.set_speed(&slowed, 0.1);
        assert_eq!(project.clip(&free).unwrap().duration, MIN_CLIP);

        assert!(project.make_picture(&svg, 2160, 1296));
        let media = project.media(&svg).unwrap();
        assert_eq!((media.kind, media.width, media.height), (MediaKind::Image, 2160, 1296));
        assert_eq!((media.duration, media.frame_rate, media.has_audio), (0.0, 0.0, false));
        assert_eq!(project.clip(&free).unwrap().duration, STILL_SECONDS);
        assert_eq!(project.clip(&next).unwrap().end(), 22.0, "up to the next clip, not into it");
        let slowed = project.clip(&slowed).unwrap().clone();
        assert_eq!((slowed.speed, slowed.duration), (1.0, 1.0), "keeps the length it was given");
        // Like any picture, it can now be as long as you like.
        assert!(project.trim_end(&free, 15.0));
        assert_eq!(project.clip(&free).unwrap().end(), 15.0);
        // Only once, and never anything that's a picture already.
        assert!(!project.make_picture(&svg, 1, 1));
    }

    #[test]
    fn moving_lands_against_neighbors_and_keeps_track_kinds() {
        let (mut project, video) = project_with(4.0);
        let a = project.place(&video, None, 0.0).unwrap();
        let b = project.place(&video, None, 10.0).unwrap();
        let track = project.find(&a).unwrap().track;
        assert!(project.move_clip(&b, 2.0, track));
        assert_eq!(
            project.clip(&b).unwrap().start,
            4.0,
            "lands right after clip a"
        );
        assert!(project.move_clip(&b, 20.0, track));
        assert_eq!(project.clip(&b).unwrap().start, 20.0);
        let audio_track = project.track_of_kind(TrackKind::Audio);
        assert!(
            !project.move_clip(&b, 0.0, audio_track),
            "video stays on video tracks"
        );
        let upper = project.add_track(TrackKind::Video);
        assert!(project.move_clip(&a, 0.0, upper));
        assert_eq!(
            project.front_clip(1.0).unwrap().0.id,
            a,
            "the top video track is in front"
        );
    }

    #[test]
    fn hidden_and_muted_tracks_drop_out() {
        let (mut project, video) = project_with(4.0);
        let clip = project.place(&video, None, 0.0).unwrap();
        assert_eq!(project.audible_clips().len(), 1);
        let track = project.find(&clip).unwrap().track;
        project.tracks[track].muted = true;
        assert!(project.audible_clips().is_empty());
        project.tracks[track].hidden = true;
        assert!(project.front_clip(1.0).is_none());
    }

    #[test]
    fn undo_and_redo_restore_whole_projects() {
        let (mut project, video) = project_with(4.0);
        let mut history = History::default();
        history.record(&project);
        project.place(&video, None, 0.0);
        assert!(history.undo(&mut project));
        assert_eq!(project.duration(), 0.0);
        assert!(history.redo(&mut project));
        assert_eq!(project.duration(), 4.0);
        assert!(!history.redo(&mut project));
    }

    #[test]
    fn projects_round_trip_through_json() {
        let (mut project, video) = project_with(4.0);
        project.place(&video, None, 1.5);
        let json = serde_json::to_string(&project).unwrap();
        assert!(json.contains("\"sourceIn\""));
        let back: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(back, project);
    }
}
