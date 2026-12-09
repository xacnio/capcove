//! NV12 frames for the encoders: BT.709, limited range, which is what the
//! encoder output is tagged as. Captured frames are converted on the GPU;
//! the CPU path covers placeholder cards and a GPU that can't do it.

use std::mem::ManuallyDrop;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// Bytes in an NV12 frame of this (even) size.
pub fn frame_len(width: u32, height: u32) -> usize {
    width as usize * height as usize * 3 / 2
}

/// BT.709 limited-range NV12 from BGRA. Chroma is the 2x2 average.
pub fn from_bgra(bgra: &[u8], width: u32, height: u32) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut out = vec![0u8; frame_len(width, height)];
    if bgra.len() < w * h * 4 {
        return out;
    }
    let (luma, chroma) = out.split_at_mut(w * h);
    for (dst, px) in luma.iter_mut().zip(bgra.chunks_exact(4)) {
        let (b, g, r) = (px[0] as i32, px[1] as i32, px[2] as i32);
        *dst = (16 + ((47 * r + 157 * g + 16 * b + 128) >> 8)) as u8;
    }
    for cy in 0..h / 2 {
        for cx in 0..w / 2 {
            let (mut r, mut g, mut b) = (0, 0, 0);
            for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let o = ((cy * 2 + dy) * w + cx * 2 + dx) * 4;
                b += bgra[o] as i32;
                g += bgra[o + 1] as i32;
                r += bgra[o + 2] as i32;
            }
            let (r, g, b) = (r / 4, g / 4, b / 4);
            let o = cy * w + cx * 2;
            chroma[o] = (128 + ((-26 * r - 86 * g + 112 * b + 128) >> 8)).clamp(16, 240) as u8;
            chroma[o + 1] = (128 + ((112 * r - 102 * g - 10 * b + 128) >> 8)).clamp(16, 240) as u8;
        }
    }
    out
}

/// Full-size RGB from NV12.
#[cfg(test)]
pub fn to_rgb(nv12: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    to_rgb_scaled(nv12, width, height, width, height)
}

/// RGB from NV12 at `out_w`x`out_h`, for thumbnails, reading only the nearest source pixels.
pub fn to_rgb_scaled(nv12: &[u8], width: u32, height: u32, out_w: u32, out_h: u32) -> Option<Vec<u8>> {
    let (w, h) = (width as usize, height as usize);
    let (ow, oh) = (out_w as usize, out_h as usize);
    if w == 0 || h == 0 || ow == 0 || oh == 0 || nv12.len() < w * h * 3 / 2 {
        return None;
    }
    let (luma, chroma) = nv12.split_at(w * h);
    let mut rgb = vec![0u8; ow * oh * 3];
    for oy in 0..oh {
        let y = oy * h / oh;
        for ox in 0..ow {
            let x = ox * w / ow;
            let c = (y / 2) * w + (x / 2) * 2;
            let l = 298 * (luma[y * w + x] as i32 - 16);
            let (u, v) = (chroma[c] as i32 - 128, chroma[c + 1] as i32 - 128);
            let o = (oy * ow + ox) * 3;
            rgb[o] = ((l + 459 * v + 128) >> 8).clamp(0, 255) as u8;
            rgb[o + 1] = ((l - 55 * u - 136 * v + 128) >> 8).clamp(0, 255) as u8;
            rgb[o + 2] = ((l + 541 * u + 128) >> 8).clamp(0, 255) as u8;
        }
    }
    Some(rgb)
}

/// Same test as `placeholder::is_mostly_black`, on the luma plane.
pub fn is_mostly_black(nv12: &[u8], width: u32, height: u32) -> bool {
    let px = (width as usize * height as usize).min(nv12.len());
    let step = (px / 2048).max(1);
    (0..px).step_by(step).all(|i| nv12[i] <= 37)
}

/// Crops, scales and converts captured textures to NV12 on the GPU, then
/// reads back only the NV12 bytes (3/8 of the BGRA size).
pub struct GpuConverter {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    video_context: ID3D11VideoContext,
    source_size: (u32, u32),
    output_size: (u32, u32),
    source: ID3D11Texture2D,
    processor: ID3D11VideoProcessor,
    input_view: ID3D11VideoProcessorInputView,
    output: ID3D11Texture2D,
    output_view: ID3D11VideoProcessorOutputView,
    staging: ID3D11Texture2D,
}

// The converter is only used on the capture thread that made it.
unsafe impl Send for GpuConverter {}

impl GpuConverter {
    /// `source_size` is the cropped region, `output_size` the encoder's even size.
    pub fn new(device: &ID3D11Device, source_size: (u32, u32), output_size: (u32, u32)) -> windows::core::Result<Self> {
        unsafe {
            let context = device.GetImmediateContext()?;
            let video_device: ID3D11VideoDevice = device.cast()?;
            let video_context: ID3D11VideoContext = context.cast()?;
            let texture = |width, height, format, bind: D3D11_BIND_FLAG, usage, cpu: D3D11_CPU_ACCESS_FLAG| {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: usage,
                    BindFlags: bind.0 as u32,
                    CPUAccessFlags: cpu.0 as u32,
                    MiscFlags: 0,
                };
                let mut texture = None;
                device.CreateTexture2D(&desc, None, Some(&mut texture))?;
                texture.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
            };
            let (out_w, out_h) = output_size;
            let source = texture(
                source_size.0,
                source_size.1,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
                D3D11_USAGE_DEFAULT,
                D3D11_CPU_ACCESS_FLAG(0),
            )?;
            let output = texture(out_w, out_h, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET, D3D11_USAGE_DEFAULT, D3D11_CPU_ACCESS_FLAG(0))?;
            let staging = texture(out_w, out_h, DXGI_FORMAT_NV12, D3D11_BIND_FLAG(0), D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ)?;

            let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: source_size.0,
                InputHeight: source_size.1,
                OutputFrameRate: rate,
                OutputWidth: out_w,
                OutputHeight: out_h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let enumerator = video_device.CreateVideoProcessorEnumerator(&content)?;
            let support = enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_NV12)?;
            if support & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32 == 0 {
                return Err(windows::core::Error::from(windows::Win32::Foundation::E_NOTIMPL));
            }
            let processor = video_device.CreateVideoProcessor(&enumerator, 0)?;

            let input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
            };
            let mut input_view = None;
            video_device.CreateVideoProcessorInputView(&source, &enumerator, &input_desc, Some(&mut input_view))?;
            let output_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
            };
            let mut output_view = None;
            video_device.CreateVideoProcessorOutputView(&output, &enumerator, &output_desc, Some(&mut output_view))?;

            // Bitfields: RGB_Range (bit 1) 0 = full; YCbCr_Matrix (bit 2) 1 = BT.709;
            // Nominal_Range (bits 4-5) 1 = 16-235.
            video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 });
            video_context.VideoProcessorSetOutputColorSpace(&processor, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0b01_0100 });
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            video_context.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);

            Ok(Self {
                device: device.clone(),
                context,
                video_context,
                source_size,
                output_size,
                source,
                processor,
                input_view: input_view.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?,
                output,
                output_view: output_view.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?,
                staging,
            })
        }
    }

    pub fn fits(&self, device: &ID3D11Device, source_size: (u32, u32), output_size: (u32, u32)) -> bool {
        self.device.as_raw() == device.as_raw() && self.source_size == source_size && self.output_size == output_size
    }

    /// Converts the `crop` region `(x, y, w, h)` of `frame`, stretched to the
    /// output size, and returns the NV12 bytes.
    pub fn convert(&mut self, frame: &ID3D11Texture2D, crop: (u32, u32, u32, u32)) -> windows::core::Result<Vec<u8>> {
        let (x, y, w, h) = crop;
        let region = D3D11_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
        unsafe {
            self.context.CopySubresourceRegion(&self.source, 0, 0, 0, 0, frame, 0, Some(&region));
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(self.input_view.clone())),
                ..Default::default()
            };
            let mut streams = [stream];
            let blt = self.video_context.VideoProcessorBlt(&self.processor, &self.output_view, 0, &streams);
            ManuallyDrop::drop(&mut streams[0].pInputSurface);
            blt?;
            self.context.CopyResource(&self.staging, &self.output);

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let (out_w, out_h) = (self.output_size.0 as usize, self.output_size.1 as usize);
            let pitch = mapped.RowPitch as usize;
            let base = mapped.pData as *const u8;
            let mut out = Vec::with_capacity(out_w * out_h * 3 / 2);
            // Luma rows, then the interleaved chroma rows right after them.
            for row in 0..out_h + out_h / 2 {
                out.extend_from_slice(std::slice::from_raw_parts(base.add(row * pitch), out_w));
            }
            self.context.Unmap(&self.staging, 0);
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_matches_full_conversion_at_sampled_pixels() {
        let (w, h) = (8u32, 4u32);
        let bgra: Vec<u8> = (0..w * h).flat_map(|i| [(i * 7) as u8, (i * 13) as u8, (i * 29) as u8, 255]).collect();
        let nv12 = from_bgra(&bgra, w, h);
        let full = to_rgb(&nv12, w, h).unwrap();
        let half = to_rgb_scaled(&nv12, w, h, 4, 2).unwrap();
        for oy in 0..2usize {
            for ox in 0..4usize {
                let f = ((oy * 2) * w as usize + ox * 2) * 3;
                let o = (oy * 4 + ox) * 3;
                assert_eq!(&half[o..o + 3], &full[f..f + 3]);
            }
        }
    }

    #[test]
    fn converts_primary_colors_to_bt709_limited() {
        let cases = [([0, 0, 0], (16, 128, 128)), ([255, 255, 255], (235, 128, 128)), ([0, 0, 255], (63, 102, 240))];
        for (bgr, (y, u, v)) in cases {
            let px = [bgr[0], bgr[1], bgr[2], 255];
            let bgra: Vec<u8> = px.iter().copied().cycle().take(16).collect();
            let nv12 = from_bgra(&bgra, 2, 2);
            assert!((nv12[0] as i32 - y).abs() <= 1, "{bgr:?} luma {}", nv12[0]);
            assert!((nv12[4] as i32 - u).abs() <= 1 && (nv12[5] as i32 - v).abs() <= 1, "{bgr:?} chroma {:?}", &nv12[4..]);
        }
    }

    #[test]
    fn round_trips_through_rgb() {
        let bgra: Vec<u8> = [40, 120, 200, 255].iter().copied().cycle().take(16).collect();
        let rgb = to_rgb(&from_bgra(&bgra, 2, 2), 2, 2).unwrap();
        for (got, want) in rgb[..3].iter().zip([200, 120, 40]) {
            assert!((*got as i32 - want).abs() <= 3, "{rgb:?}");
        }
        assert!(is_mostly_black(&from_bgra(&[8, 8, 8, 255].repeat(4), 2, 2), 2, 2));
    }
}

