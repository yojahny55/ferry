//! Animated previews: GIF and animated WebP, decoded into plain RGBA frames off the UI thread.
//! app.rs turns the frames into textures as they come due; everything here is pure decoding.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::time::Duration;

use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::metadata::LoopCount;
use image::{AnimationDecoder, Frame, Frames, ImageDecoder, RgbaImage};

/// A decoded animation: frames in display order, how long each is shown, and whether it loops.
pub struct Anim {
    pub frames: Vec<RgbaImage>,
    pub delays: Vec<Duration>,
    pub loop_: bool,
}

/// Decode caps; a file over either keeps its static thumbnail instead.
const MAX_BYTES: u64 = 32 * 1024 * 1024;
const MAX_FRAMES: usize = 300;
/// What all the decoded frames together may take. Each frame is a full canvas of RGBA, so a
/// small file can still expand enormously; the frames are counted against this as they decode.
const MAX_DECODED: u64 = 256 * 1024 * 1024;
/// A GIF delay of 0 means "as fast as possible"; browsers settle on 100 ms, so we do too.
const MIN_DELAY: Duration = Duration::from_millis(100);

/// Whether this file could be an animation Ferry plays.
pub fn supports(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "gif" | "webp"))
}

/// How many frames of a `width`×`height` canvas fit the caps; 0 when not even one does.
fn frame_budget(width: u32, height: u32) -> usize {
    let per_frame = u64::from(width) * u64::from(height) * 4;
    if per_frame == 0 {
        return 0;
    }
    (MAX_DECODED / per_frame).min(MAX_FRAMES as u64) as usize
}

/// Decodes frames one at a time, giving up as soon as there are more than `budget`: nothing
/// past the cap is ever decoded.
fn take_frames(frames: Frames<'_>, budget: usize) -> Option<Vec<Frame>> {
    // Not even one frame fits: don't decode one to find out.
    if budget == 0 {
        return None;
    }
    let mut out = Vec::new();
    for frame in frames {
        out.push(frame.ok()?);
        if out.len() > budget {
            return None;
        }
    }
    Some(out)
}

/// Decode a GIF or an animated WebP. Anything else — plain images, one-shot WebPs, files over
/// the caps, unreadable bytes — is `None`, and the caller keeps the static preview.
pub fn load(path: &Path) -> Option<Anim> {
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    let mut reader = BufReader::new(File::open(path).ok()?);
    let (frames, loop_) = match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "gif" => {
            let decoder = GifDecoder::new(&mut reader).ok()?;
            let looping = matches!(decoder.loop_count(), LoopCount::Infinite);
            let (w, h) = decoder.dimensions();
            (
                take_frames(decoder.into_frames(), frame_budget(w, h))?,
                looping,
            )
        }
        "webp" => {
            let decoder = WebPDecoder::new(&mut reader).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            let looping = matches!(decoder.loop_count(), LoopCount::Infinite);
            let (w, h) = decoder.dimensions();
            (
                take_frames(decoder.into_frames(), frame_budget(w, h))?,
                looping,
            )
        }
        _ => return None,
    };
    if frames.is_empty() {
        return None;
    }
    let mut anim = Anim {
        frames: Vec::with_capacity(frames.len()),
        delays: Vec::with_capacity(frames.len()),
        loop_,
    };
    for frame in frames {
        let (millis, denom) = frame.delay().numer_denom_ms();
        let delay = Duration::from_nanos(u64::from(millis) * 1_000_000 / u64::from(denom.max(1)));
        anim.delays.push(delay.max(MIN_DELAY));
        anim.frames.push(frame.into_buffer());
    }
    Some(anim)
}

/// Which frame to show `elapsed` after playback started: the delays accumulate, a looping
/// animation wraps around, a one-shot one holds its last frame.
pub fn frame_index(anim: &Anim, elapsed: Duration) -> usize {
    let total: Duration = anim.delays.iter().sum();
    let t = if anim.loop_ && !total.is_zero() {
        Duration::from_millis(elapsed.as_millis() as u64 % total.as_millis() as u64)
    } else {
        elapsed.min(total)
    };
    let mut acc = Duration::ZERO;
    for (i, d) in anim.delays.iter().enumerate() {
        acc += *d;
        if t < acc {
            return i;
        }
    }
    anim.delays.len() - 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ferry-anim-{name}-{:?}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn d(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn solid(w: u32, h: u32, px: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(w, h, image::Rgba(px))
    }

    #[test]
    fn frame_budget_counts_decoded_size() {
        assert_eq!(frame_budget(4, 3), MAX_FRAMES);
        assert_eq!(frame_budget(1920, 1080), 32);
        assert_eq!(frame_budget(0, 10), 0);
        // A canvas of 65535×65535 (17 GB a frame) doesn't fit even once.
        assert_eq!(frame_budget(65535, 65535), 0);
    }

    #[test]
    fn a_tiny_gif_with_a_giant_canvas_is_refused_without_decoding() {
        let dir = temp_dir("giant");
        let path = dir.join("giant.gif");
        // A 1×1 image placed on a 65535×65535 logical screen: decoding even one frame would
        // allocate the whole canvas, about 17 GB.
        let mut gif = b"GIF89a\xff\xff\xff\xff\x00\x00\x00".to_vec();
        gif.extend_from_slice(b"\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00");
        gif.extend_from_slice(b"\x02\x02\x44\x01\x00\x3b");
        std::fs::write(&path, gif).unwrap();
        // The file is a valid GIF; it is refused for its size, not for being unreadable.
        let decoder = GifDecoder::new(BufReader::new(File::open(&path).unwrap())).unwrap();
        assert_eq!(decoder.dimensions(), (65535, 65535));
        assert!(load(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_index_walks_and_loops() {
        let frames = vec![solid(1, 1, [0; 4]); 3];
        let anim = Anim {
            frames: frames.clone(),
            delays: vec![d(100), d(200), d(300)],
            loop_: true,
        };
        assert_eq!(frame_index(&anim, d(0)), 0);
        assert_eq!(frame_index(&anim, d(99)), 0);
        assert_eq!(frame_index(&anim, d(100)), 1);
        assert_eq!(frame_index(&anim, d(299)), 1);
        assert_eq!(frame_index(&anim, d(300)), 2);
        // The whole cycle is 600 ms: it wraps, then keeps walking.
        assert_eq!(frame_index(&anim, d(600)), 0);
        assert_eq!(frame_index(&anim, d(750)), 1);
        // A one-shot animation holds its last frame instead of wrapping.
        let once = Anim {
            frames: frames.clone(),
            delays: vec![d(100), d(200), d(300)],
            loop_: false,
        };
        assert_eq!(frame_index(&once, d(10_000)), 2);
    }

    #[test]
    fn supports_only_guesses_by_extension() {
        assert!(supports(Path::new("a.GIF")));
        assert!(supports(Path::new("b.webp")));
        assert!(!supports(Path::new("c.png")));
        assert!(!supports(Path::new("noext")));
    }

    #[test]
    fn load_decodes_a_gif_it_encodes() {
        let dir = temp_dir("gif");
        let path = dir.join("clip.gif");
        // Three full frames, 100 ms each; the GIF keeps the delay in centiseconds, so round
        // trips exactly at 100.
        let frames: Vec<RgbaImage> = (0..3u8).map(|i| solid(4, 3, [i * 40, 0, 0, 255])).collect();
        let file = File::create(&path).unwrap();
        let mut encoder = image::codecs::gif::GifEncoder::new(file);
        encoder
            .encode_frames(frames.iter().map(|f| {
                image::Frame::from_parts(f.clone(), 0, 0, image::Delay::from_numer_denom_ms(100, 1))
            }))
            .unwrap();
        drop(encoder); // flush before reading the file back

        let anim = load(&path).expect("the encoded GIF decodes");
        assert_eq!(anim.frames.len(), 3);
        assert_eq!(anim.delays, vec![d(100); 3]);
        assert_eq!(anim.frames[0].dimensions(), (4, 3));
        // The frames come back as they went in.
        assert_eq!(anim.frames[2].get_pixel(0, 0)[0], 80);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_refuses_plain_images_and_unknown_types() {
        let dir = temp_dir("reject");
        let png = dir.join("still.png");
        solid(2, 2, [0; 4]).save(&png).unwrap();
        assert!(load(&png).is_none());
        let txt = dir.join("notes.txt");
        std::fs::write(&txt, b"hello").unwrap();
        assert!(load(&txt).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }
}
