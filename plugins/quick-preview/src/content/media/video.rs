use image::RgbaImage;
use windows::{
    Graphics::{
        DirectX::DirectXPixelFormat,
        Imaging::{BitmapAlphaMode, BitmapPixelFormat},
    },
    Media::{Playback::MediaPlayer, VideoFrame},
    Storage::Streams::{Buffer, DataReader},
    Win32::Foundation::{E_INVALIDARG, E_UNEXPECTED},
    core::Result,
};

pub(super) struct Video {
    frames: Option<Frames>,
}

struct Frames {
    size: (u32, u32),
    surface: Frame,
    software: Frame,
    pixels: Buffer,
}

// The frame owns its surface or bitmap. Close it only after the worker's last
// transfer, including on resize, partial construction and playback errors.
struct Frame(VideoFrame);

impl Drop for Frame {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

impl Video {
    pub(super) fn new() -> Result<Self> {
        Ok(Self { frames: None })
    }

    pub(super) fn frame(
        &mut self,
        player: &MediaPlayer,
        width: u32,
        height: u32,
    ) -> Result<RgbaImage> {
        if width == 0 || height == 0 {
            return Err(E_INVALIDARG.into());
        }
        // Scale in MediaPlayer, before readback. Round the short edge to the nearest pixel.
        let longest = u64::from(width.max(height));
        let scale =
            |n: u32| ((u64::from(n) * longest.min(1280) + longest / 2) / longest).max(1) as u32;
        let size = (scale(width), scale(height));
        if let Some(frames) = &self.frames
            && frames.size == size
        {
            player.CopyFrameToVideoSurface(&frames.surface.0.Direct3DSurface()?)?;
            frames.surface.copy_into(&frames.software)?;
            return frames.read();
        }
        self.frames.insert(Frames::first(player, size)?).read()
    }
}

impl Frames {
    fn first(player: &MediaPlayer, size: (u32, u32)) -> Result<Self> {
        let (width, height) = (size.0 as i32, size.1 as i32);
        let surface = Frame(VideoFrame::CreateAsDirect3D11SurfaceBacked(
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            width,
            height,
        )?);
        player.CopyFrameToVideoSurface(&surface.0.Direct3DSurface()?)?;

        // CopyToAsync requires matching dimensions, pixel format and alpha mode.
        // The system surface doesn't expose its alpha mode. Probe once per size.
        let copy = |alpha| -> Result<Frame> {
            let software = Frame(VideoFrame::CreateWithAlpha(
                BitmapPixelFormat::Bgra8,
                width,
                height,
                alpha,
            )?);
            surface.copy_into(&software)?;
            Ok(software)
        };
        let software = match copy(BitmapAlphaMode::Ignore) {
            Err(error) if error.code() == E_INVALIDARG => copy(BitmapAlphaMode::Premultiplied)?,
            result => result?,
        };
        let length = size.0 * size.1 * 4;
        let pixels = Buffer::Create(length)?;
        pixels.SetLength(length)?;
        Ok(Self {
            size,
            surface,
            software,
            pixels,
        })
    }

    fn read(&self) -> Result<RgbaImage> {
        // SoftwareBitmap copies the active pixels into the buffer, handling row padding.
        self.software
            .0
            .SoftwareBitmap()?
            .CopyToBuffer(&self.pixels)?;
        let (width, height) = self.size;
        if self.pixels.Length()? != width * height * 4 {
            return Err(E_UNEXPECTED.into());
        }
        let mut output = RgbaImage::new(width, height);
        let reader = DataReader::FromBuffer(&self.pixels)?;
        let read = reader.ReadBytes(&mut output);
        let _ = reader.Close();
        read?;
        for pixel in output.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        Ok(output)
    }
}

impl Frame {
    fn copy_into(&self, target: &Self) -> Result<()> {
        // Only the MTA media worker waits for the transfer.
        let action = self.0.CopyToAsync(&target.0)?;
        let result = action.join();
        let _ = action.Close();
        result
    }
}
