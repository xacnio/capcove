//! Thumbnail fallback for recordings without a cached one.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use capcove::media::VideoReader;
use gpui::RenderImage;

const THUMB_WIDTH: u32 = 320;

pub struct Probe {
    pub image: Option<Arc<RenderImage>>,
    pub duration_secs: Option<f64>,
    pub resolution: Option<(u32, u32)>,
}

pub fn probe(path: &Path, want_image: bool) -> anyhow::Result<Probe> {
    let mut reader = VideoReader::open(path)?;
    let info = reader.info();
    let duration_secs = info.duration.map(|d| d.as_secs_f64());
    let resolution = Some((info.width, info.height));
    let image = if want_image {
        let frame = match reader.seek(Duration::from_secs(1))? {
            Some(frame) => Some(frame),
            None => {
                reader.seek(Duration::ZERO)?;
                reader.next_frame()?
            }
        };
        frame.and_then(|frame| downscale(frame.width, frame.height, &frame.pixels))
    } else {
        None
    };
    Ok(Probe {
        image,
        duration_secs,
        resolution,
    })
}

/// GPUI render images are BGRA, same as the decoder output.
fn downscale(width: u32, height: u32, pixels: &[u8]) -> Option<Arc<RenderImage>> {
    if width == 0 || height == 0 {
        return None;
    }
    let out_w = THUMB_WIDTH.min(width);
    let out_h = (height as u64 * out_w as u64 / width as u64).max(1) as u32;
    let mut out = vec![0u8; (out_w * out_h * 4) as usize];
    for y in 0..out_h {
        let y0 = y * height / out_h;
        let y1 = ((y + 1) * height / out_h).max(y0 + 1);
        for x in 0..out_w {
            let x0 = x * width / out_w;
            let x1 = ((x + 1) * width / out_w).max(x0 + 1);
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                let row = (sy * width) as usize * 4;
                for sx in x0..x1 {
                    let i = row + sx as usize * 4;
                    for c in 0..4 {
                        sum[c] += pixels[i + c] as u32;
                    }
                }
            }
            let count = (y1 - y0) * (x1 - x0);
            let o = ((y * out_w + x) * 4) as usize;
            for c in 0..4 {
                out[o + c] = (sum[c] / count) as u8;
            }
        }
    }
    let buffer = image::RgbaImage::from_raw(out_w, out_h, out)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}
