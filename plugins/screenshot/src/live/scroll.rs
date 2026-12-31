use crate::geometry::{Area, Pt};
use image::RgbaImage;
use std::{
    cell::RefCell,
    cmp::Reverse,
    ptr::{null, null_mut},
    sync::mpsc,
    thread,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::WindowsAndMessaging::*,
};

thread_local! {static OBSERVER:RefCell<Option<(Area,mpsc::SyncSender<()>)>>=const{RefCell::new(None)};}

unsafe extern "system" fn wheel(code: i32, msg: WPARAM, event: LPARAM) -> LRESULT {
    if code >= 0 && msg == WM_MOUSEWHEEL as usize {
        let p = unsafe { (*(event as *const MSLLHOOKSTRUCT)).pt };
        OBSERVER.with(|slot| {
            if let Some((region, wake)) = &*slot.borrow()
                && region.has(Pt::new(p.x, p.y))
            {
                // Coalesce wheel pulses without ever waiting inside the hook.
                let _ = wake.try_send(());
            }
        });
    }
    // The target application receives the original event including its native scroll delta.
    unsafe { CallNextHookEx(null_mut(), code, msg, event) }
}

pub struct Observer {
    pub wheels: mpsc::Receiver<()>,
    tid: u32,
    worker: Option<thread::JoinHandle<()>>,
}
impl Observer {
    pub fn start(region: Area) -> Result<Self, String> {
        let (wake, wheels) = mpsc::sync_channel(1);
        let (tx, rx) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("screenshot-scroll-observer".into())
            .spawn(move || unsafe {
                OBSERVER.with(|slot| *slot.borrow_mut() = Some((region, wake)));
                let mut message = MSG::default();
                PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
                let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(wheel), GetModuleHandleW(null()), 0);
                if hook.is_null() {
                    let cause = std::io::Error::last_os_error();
                    let _ = tx.send(Err(format!("无法监听选区内的滚动 · {cause}")));
                    return;
                }
                if tx.send(Ok(GetCurrentThreadId())).is_ok() {
                    while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                        DispatchMessageW(&message);
                    }
                }
                UnhookWindowsHookEx(hook);
            })
            .map_err(|e| e.to_string())?;
        let tid = rx.recv().map_err(|e| e.to_string())??;
        Ok(Self {
            wheels,
            tid,
            worker: Some(worker),
        })
    }
}
impl Drop for Observer {
    fn drop(&mut self) {
        unsafe {
            PostThreadMessageW(self.tid, WM_QUIT, 0, 0);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub enum Progress {
    Extend(Join),
    Duplicate,
    Gap,
}

pub struct Join {
    keep_bytes: usize,
    frame_start: usize,
}

const MAX_BYTES: usize = 512 * 1024 * 1024;
const TEMPLATE_ROWS: usize = 96;
const MIN_TEMPLATE_ROWS: usize = 24;
const FALLBACK_SHIFT: usize = 16;
const MAX_MEAN_DIFF: u64 = 9;
const PROFILE_BINS: usize = 16;
const FULL_CANDIDATES: usize = 12;

// Rank candidate rows using the entire width, then evaluate the best positions
// with LesTool's RGB SAD sampled every other row and column. This bounds the
// expensive full-width comparisons independently of the viewport height.
struct RowProfile {
    mean: [[u8; 3]; PROFILE_BINS],
    fingerprint: u64,
}
impl RowProfile {
    fn new(row: &[u8]) -> Self {
        let width = row.len() / 4;
        let samples = width.div_ceil(2);
        let mut mean = [[0; 3]; PROFILE_BINS];
        let mut fingerprint: u64 = 0xcbf29ce484222325;
        for (bin, color) in mean.iter_mut().enumerate() {
            let start = bin * samples / PROFILE_BINS;
            let end = (bin + 1) * samples / PROFILE_BINS;
            let mut sum = [0usize; 3];
            for x in start..end {
                let pixel = &row[x * 8..x * 8 + 3];
                for c in 0..3 {
                    sum[c] += usize::from(pixel[c]);
                }
                let rgb = u32::from_le_bytes([pixel[0], pixel[1], pixel[2], 0]);
                fingerprint = (fingerprint ^ u64::from(rgb)).wrapping_mul(0x100000001b3);
            }
            for c in 0..3 {
                color[c] = (sum[c] / (end - start).max(1)) as u8;
            }
        }
        Self { mean, fingerprint }
    }

    fn difference(&self, other: &Self) -> u32 {
        self.mean
            .iter()
            .zip(&other.mean)
            .map(|(a, b)| {
                u32::from(a[0].abs_diff(b[0]))
                    + u32::from(a[1].abs_diff(b[1]))
                    + u32::from(a[2].abs_diff(b[2]))
            })
            .sum()
    }
}

fn sampled_sad(a: &[u8], b: &[u8], stride: usize, limit: u64) -> Option<u64> {
    let mut total = 0u64;
    for (left, right) in a
        .chunks_exact(stride)
        .zip(b.chunks_exact(stride))
        .step_by(2)
    {
        for (p, q) in left.chunks_exact(4).zip(right.chunks_exact(4)).step_by(2) {
            total += u64::from(p[0].abs_diff(q[0]))
                + u64::from(p[1].abs_diff(q[1]))
                + u64::from(p[2].abs_diff(q[2]));
        }
        if total > limit {
            return None;
        }
    }
    Some(total)
}

// A shifted template ends above the true join. Subtract its distance to the
// join before appending, otherwise each fallback would duplicate those rows.
fn match_tail(
    accumulated: &[u8],
    frame: &[u8],
    profile: &[RowProfile],
    stride: usize,
    skip: usize,
) -> Option<usize> {
    let available = profile.len().checked_sub(skip)?;
    let rows = TEMPLATE_ROWS
        .min((profile.len() / 2).max(MIN_TEMPLATE_ROWS))
        .min(available);
    if rows < MIN_TEMPLATE_ROWS {
        return None;
    }
    let end = accumulated.len().checked_sub(skip * stride)?;
    let pattern = &accumulated[end.checked_sub(rows * stride)?..end];
    let template: Vec<_> = pattern
        .chunks_exact(stride)
        .step_by(2)
        .map(RowProfile::new)
        .collect();
    let last = available - rows;
    let mut candidates: Vec<_> = (0..=last)
        .map(|k| {
            let mut score = 0;
            let mut different = 0;
            for (a, b) in template.iter().zip(profile[k..k + rows].iter().step_by(2)) {
                if a.fingerprint != b.fingerprint {
                    different += 1;
                    score += a.difference(b);
                }
            }
            (score, different, Reverse(k))
        })
        .collect();
    if candidates.len() > FULL_CANDIDATES {
        candidates.select_nth_unstable(FULL_CANDIDATES);
        candidates.truncate(FULL_CANDIDATES);
    }
    candidates.sort_unstable();

    let count = rows.div_ceil(2) as u64 * (stride / 4).div_ceil(2) as u64 * 3;
    let mut limit = MAX_MEAN_DIFF * count;
    let mut best = None;
    let mut ambiguous = false;
    for (_, different, Reverse(k)) in candidates {
        if limit == 0 && different > 0 {
            continue;
        }
        let Some(sad) = sampled_sad(
            pattern,
            &frame[k * stride..(k + rows) * stride],
            stride,
            limit,
        ) else {
            continue;
        };
        let shift = last - k;
        if sad == 0 && shift == 0 {
            return Some(0);
        }
        if best.is_some() && sad == limit {
            ambiguous = true;
            best = best.map(|v: usize| v.min(shift));
        } else {
            best = Some(shift);
            limit = sad;
            ambiguous = false;
        }
    }
    // Blank areas and repeated patterns cannot establish how far the page moved.
    if ambiguous && best != Some(0) {
        None
    } else {
        best
    }
}

pub struct Stitcher {
    last: RgbaImage,
    stride: usize,
    data: Vec<u8>,
}
impl Stitcher {
    pub fn new(first: RgbaImage) -> Result<Self, String> {
        let size = first.as_raw().len();
        if first.width() == 0 || first.height() == 0 {
            return Err("长图尺寸无效".into());
        }
        if size > MAX_BYTES {
            return Err("长图首帧超过 512 MiB，请缩小选区".into());
        }
        Ok(Self {
            stride: first.width() as usize * 4,
            last: first,
            data: Vec::new(),
        })
    }

    // Until a join is accepted, the original viewport is the entire result.
    // Keep the last real viewport for duplicate and fixed-footer checks.
    fn accumulated(&self) -> &[u8] {
        if self.data.is_empty() {
            self.last.as_raw()
        } else {
            &self.data
        }
    }

    pub fn height(&self) -> usize {
        self.accumulated().len() / self.stride
    }

    pub fn finish(self) -> Result<RgbaImage, String> {
        if self.data.is_empty() {
            return Ok(self.last);
        }
        RgbaImage::from_raw(self.last.width(), self.height() as u32, self.data)
            .ok_or_else(|| "长图尺寸无效".into())
    }

    pub fn prepare(&mut self, frame: &RgbaImage) -> Result<Progress, String> {
        if self.last.dimensions() != frame.dimensions() {
            return Err("显示设置已改变，请结束本次长截图".into());
        }
        if &self.last == frame {
            return Ok(Progress::Duplicate);
        }

        let height = frame.height() as usize;
        let old_rows = self.last.as_raw().rchunks_exact(self.stride);
        let new_rows = frame.as_raw().rchunks_exact(self.stride);
        let fixed = old_rows
            .zip(new_rows)
            .take(height / 3)
            .take_while(|(a, b)| a == b)
            .count();
        let bottom = height - fixed;
        let pixels = self.accumulated();
        let end = pixels.len() - fixed * self.stride;
        let source = frame.as_raw();
        let profile: Vec<_> = source[..bottom * self.stride]
            .chunks_exact(self.stride)
            .map(RowProfile::new)
            .collect();
        let align = |skip| match_tail(&pixels[..end], source, &profile, self.stride, skip);
        let Some((shift, skip)) = align(0)
            .map(|s| (s, 0))
            .or_else(|| align(FALLBACK_SHIFT).map(|s| (s, FALLBACK_SHIFT)))
        else {
            return Ok(Progress::Gap);
        };
        if shift == 0 {
            return Ok(Progress::Duplicate);
        }
        let required = pixels.len() + shift * self.stride;
        if required > MAX_BYTES {
            return Err("长图达到 512 MiB，请完成并保存已捕获内容".into());
        }
        self.data
            .try_reserve_exact(required - self.data.len())
            .map_err(|_| "可用内存不足，请保存已捕获内容")?;
        Ok(Progress::Extend(Join {
            keep_bytes: end - skip * self.stride,
            frame_start: (bottom - shift - skip) * self.stride,
        }))
    }

    // The matching frame also supplies the rows below a shifted template.
    // This replaces old footer/hover pixels while growing by exactly the shift.
    pub fn append(&mut self, frame: RgbaImage, join: Join) {
        if self.data.is_empty() {
            self.data
                .extend_from_slice(&self.last.as_raw()[..join.keep_bytes]);
        } else {
            self.data.truncate(join.keep_bytes);
        }
        self.data
            .extend_from_slice(&frame.as_raw()[join.frame_start..]);
        self.last = frame;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn viewport(offset: u32, height: u32, footer: u32, footer_color: u8) -> RgbaImage {
        RgbaImage::from_fn(47, height, |x, y| {
            if y >= height - footer {
                return Rgba([footer_color, footer_color, footer_color, 255]);
            }
            // Make distinct rows and columns without external fixtures or random state.
            let n = (offset + y).wrapping_mul(0x9e37_79b9) ^ x.wrapping_mul(0x85eb_ca6b);
            let n = (n ^ (n >> 16)).wrapping_mul(0x27d4_eb2d);
            Rgba([n as u8, (n >> 8) as u8, (n >> 16) as u8, 255])
        })
    }

    fn append(stitch: &mut Stitcher, frame: RgbaImage) {
        let Progress::Extend(join) = stitch.prepare(&frame).unwrap() else {
            panic!("expected an overlapping frame");
        };
        stitch.append(frame, join);
    }

    #[test]
    fn short_viewport_joins_and_exact_repeat_adds_nothing() {
        let mut stitch = Stitcher::new(viewport(0, 64, 0, 0)).unwrap();
        let next = viewport(30, 64, 0, 0);
        append(&mut stitch, next.clone());
        assert!(matches!(stitch.prepare(&next), Ok(Progress::Duplicate)));
        assert_eq!(stitch.finish().unwrap(), viewport(0, 94, 0, 0));
    }

    #[test]
    fn blank_tail_does_not_invent_rows() {
        let first = RgbaImage::from_pixel(32, 64, Rgba([255; 4]));
        let mut next = first.clone();
        next.put_pixel(1, 0, Rgba([0, 0, 0, 255]));
        let mut stitch = Stitcher::new(first.clone()).unwrap();
        assert!(matches!(stitch.prepare(&next), Ok(Progress::Duplicate)));
        assert_eq!(stitch.finish().unwrap(), first);
    }

    #[test]
    fn returning_after_a_gap_joins_against_the_last_accepted_tail() {
        let mut stitch = Stitcher::new(viewport(0, 144, 0, 0)).unwrap();
        append(&mut stitch, viewport(32, 144, 0, 0));
        assert!(matches!(
            stitch.prepare(&viewport(500, 144, 0, 0)),
            Ok(Progress::Gap)
        ));
        append(&mut stitch, viewport(64, 144, 0, 0));
        assert_eq!(stitch.finish().unwrap(), viewport(0, 208, 0, 0));
    }

    #[test]
    fn fixed_footer_appears_once_after_multiple_joins() {
        let mut stitch = Stitcher::new(viewport(0, 128, 19, 30)).unwrap();
        append(&mut stitch, viewport(26, 128, 19, 30));
        append(&mut stitch, viewport(52, 128, 19, 30));
        assert_eq!(stitch.finish().unwrap(), viewport(0, 180, 19, 30));
    }

    #[test]
    fn shifted_template_replaces_changed_footer_without_extra_rows() {
        let mut stitch = Stitcher::new(viewport(0, 128, 16, 0)).unwrap();
        append(&mut stitch, viewport(28, 128, 16, 255));
        assert_eq!(stitch.finish().unwrap(), viewport(0, 156, 16, 255));
    }
}
