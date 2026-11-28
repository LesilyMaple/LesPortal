use crate::geometry::{Area, Pt};
use image::{Rgba, RgbaImage};
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::WindowsAndMessaging::*,
};

thread_local! {static OBSERVER:RefCell<Option<(Area,Arc<AtomicU64>)>>=const{RefCell::new(None)};}

unsafe extern "system" fn wheel(code: i32, msg: WPARAM, event: LPARAM) -> LRESULT {
    if code >= 0 && msg == WM_MOUSEWHEEL as usize {
        let p = unsafe { (*(event as *const MSLLHOOKSTRUCT)).pt };
        OBSERVER.with(|slot| {
            if let Some((region, epoch)) = &*slot.borrow()
                && region.has(Pt::new(p.x, p.y))
            {
                epoch.fetch_add(1, Ordering::Release);
            }
        });
    }
    // The target application receives the original event including its native scroll delta.
    unsafe { CallNextHookEx(null_mut(), code, msg, event) }
}

pub struct Observer {
    pub epoch: Arc<AtomicU64>,
    tid: u32,
    worker: Option<thread::JoinHandle<()>>,
}
impl Observer {
    pub fn start(region: Area) -> Result<Self, String> {
        let epoch = Arc::new(AtomicU64::new(0));
        let serial = epoch.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("screenshot-scroll-observer".into())
            .spawn(move || unsafe {
                OBSERVER.with(|slot| *slot.borrow_mut() = Some((region, serial)));
                let mut message = MSG::default();
                PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
                let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(wheel), GetModuleHandleW(null()), 0);
                if hook.is_null() {
                    let _ = tx.send(Err("无法监听选区内的滚动".to_owned()));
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
            epoch,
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
    Added,
    Duplicate,
    Gap,
}
pub struct Stitcher {
    last: RgbaImage,
    w: usize,
    data: Vec<u8>,
}
impl Stitcher {
    pub fn new(first: RgbaImage) -> Self {
        Self {
            w: first.width() as usize,
            data: first.as_raw().clone(),
            last: first,
        }
    }
    pub fn height(&self) -> usize {
        self.data.len() / (self.w * 4)
    }
    pub fn thumbnail(&self) -> RgbaImage {
        let scale = (96. / self.w as f64)
            .min(64. / self.height() as f64)
            .min(1.);
        let w = (self.w as f64 * scale).round().max(1.) as u32;
        let h = (self.height() as f64 * scale).round().max(1.) as u32;
        RgbaImage::from_fn(w, h, |x, y| {
            let col = x as usize * self.w / w as usize;
            let row = y as usize * self.height() / h as usize;
            let offset = (row * self.w + col) * 4;
            Rgba(self.data[offset..offset + 4].try_into().unwrap())
        })
    }
    pub fn finish(self) -> Result<RgbaImage, String> {
        RgbaImage::from_raw(self.w as u32, self.height() as u32, self.data)
            .ok_or_else(|| "长图尺寸无效".into())
    }
    fn row_diff(&self, old_y: usize, frame: &RgbaImage, new_y: usize) -> f64 {
        let mut diff = 0u32;
        let mut n = 0;
        let step = (self.w / 64).max(1);
        for x in (self.w / 20..self.w - self.w / 20).step_by(step) {
            let a = self.last.get_pixel(x as u32, old_y as u32);
            let b = frame.get_pixel(x as u32, new_y as u32);
            diff += u32::from(a[0].abs_diff(b[0]))
                + u32::from(a[1].abs_diff(b[1]))
                + u32::from(a[2].abs_diff(b[2]));
            n += 3;
        }
        diff as f64 / n.max(1) as f64
    }
    pub fn append(&mut self, frame: RgbaImage) -> Result<Progress, String> {
        if self.last.dimensions() != frame.dimensions() {
            return Err("显示设置已改变，请结束本次长截图".into());
        }
        let h = frame.height() as usize;
        if self.last == frame {
            return Ok(Progress::Duplicate);
        }
        // Identify a fixed footer without letting an unchanged, blank viewport consume the search.
        let sticky = (0..h / 3)
            .take_while(|n| self.row_diff(h - 1 - n, &frame, h - 1 - n) < 0.5)
            .count();
        let bottom = h - sticky;
        let band = (bottom / 3).clamp(16, 96);
        let mut best = (f64::MAX, 0usize);
        for shift in 0..=bottom - band {
            let start = bottom - band;
            let mut sum = 0.;
            let mut n = 0;
            for y in (start..bottom).step_by((band / 16).max(1)) {
                sum += self.row_diff(y, &frame, y - shift);
                n += 1;
            }
            let score = sum / n as f64;
            if score < best.0 {
                best = (score, shift);
            }
        }
        if best.0 > 9. {
            return Ok(Progress::Gap);
        }
        let shift = best.1;
        if shift == 0 {
            return Ok(Progress::Duplicate);
        }
        // Verify a second, separated band to avoid guessing when the footer is a repeating pattern.
        let overlap = bottom - shift;
        let sample = shift + overlap / 3;
        if self.row_diff(sample, &frame, sample - shift) > 22. {
            return Ok(Progress::Gap);
        }
        let row = self.w * 4;
        let extra = shift * row;
        if self.data.len().saturating_add(extra) > 512 * 1024 * 1024 {
            return Err("长图达到 512 MiB，请完成并保存已捕获内容".into());
        }
        self.data
            .try_reserve_exact(extra)
            .map_err(|_| "可用内存不足，请保存已捕获内容")?;
        self.data.truncate(self.data.len() - sticky * row);
        self.data
            .extend_from_slice(&frame.as_raw()[(bottom - shift) * row..]);
        self.last = frame;
        Ok(Progress::Added)
    }
}
