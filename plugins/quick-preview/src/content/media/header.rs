//! Admit only recognizable local media, never a playlist or a reference movie.
//! This checks container boundaries and references, not codec support.
use super::Kind;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    time::{Duration, Instant},
};

#[derive(Default, Clone, Copy)]
pub(super) struct MovieInfo {
    pub duration: f64,
    pub av1: bool,
    pub size: (u32, u32),
}

pub(super) fn check(file: &mut File, len: u64, kind: Kind) -> Option<MovieInfo> {
    let mut probe = Probe {
        file,
        reads: 8192,
        start: Instant::now(),
        moov: None,
    };
    let ok = match kind {
        Kind::Mp3 => probe.mp3(len),
        Kind::Wav => probe.wave(len),
        Kind::Mp4 | Kind::Mov => probe.movie(
            0,
            len,
            &[b"moov", b"trak", b"mdia", b"minf", b"dinf", b"dref"],
        ),
    };
    // Validate every data reference first. Optional metadata uses only the
    // remaining budget and cannot cause an otherwise valid file to fail.
    probe.reads = probe.reads.min(512);
    let info = ok.map(|_| probe.moov.map(|moov| probe.info(moov)).unwrap_or_default());
    probe.file.rewind().ok()?;
    info
}

type Span = (u64, u64);

struct Probe<'a> {
    file: &'a mut File,
    reads: usize,
    start: Instant,
    moov: Option<Span>,
}

impl Probe<'_> {
    // At most 12 bytes per probe. Check the deadline between synchronous reads.
    fn read<const N: usize>(&mut self, at: u64, end: u64) -> Option<[u8; N]> {
        self.reads = self.reads.checked_sub(1)?;
        if at.checked_add(N as u64)? > end || self.start.elapsed() > Duration::from_secs(1) {
            return None;
        }
        self.file.seek(SeekFrom::Start(at)).ok()?;
        let mut bytes = [0; N];
        self.file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }

    fn mp3(&mut self, end: u64) -> Option<()> {
        let mut at = 0;
        // ID3v2.2–2.4 sizes are synchsafe and exclude the header and optional footer.
        for _ in 0..=4 {
            let [a, b, c, d] = self.read(at, end)?;
            if [a, b, c] != *b"ID3" {
                // MPEG 1/2/2.5 Layer III, valid bitrate and sample rate indices.
                return (end - at >= 24
                    && a == 0xff
                    && b & 0xe6 == 0xe2
                    && b & 0x18 != 8
                    && (1..=14).contains(&(c >> 4))
                    && c & 12 != 12)
                    .then_some(());
            }
            let tag = self.read::<6>(at + 4, end)?;
            if !(2..=4).contains(&d) || tag[2..].iter().any(|b| *b >= 128) {
                return None;
            }
            let size = tag[2..].iter().fold(0u64, |n, &b| (n << 7) | u64::from(b));
            at += 10 + size;
            if d == 4 && tag[1] & 0x10 != 0 {
                at += 10;
            }
        }
        None
    }

    fn wave(&mut self, end: u64) -> Option<()> {
        let head = self.read::<12>(0, end)?;
        if !matches!(&head[..4], b"RIFF" | b"RF64") || &head[8..] != b"WAVE" {
            return None;
        }
        let mut at = 12;
        let mut format = false;
        loop {
            let chunk = self.read::<8>(at, end)?;
            let size = u32::from_le_bytes(chunk[4..].try_into().ok()?);
            at += 8;
            match &chunk[..4] {
                b"fmt " => format = size >= 16,
                b"data" => {
                    let large = &head[..4] == b"RF64" && size == u32::MAX;
                    return (format
                        && size != 0
                        && at < end
                        && (large || u64::from(size) <= end - at))
                        .then_some(());
                }
                _ => {}
            }
            at = at.checked_add(u64::from(size) + u64::from(size & 1))?;
        }
    }

    fn atom(&mut self, at: u64, end: u64) -> Option<([u8; 4], Span)> {
        let head = self.read::<8>(at, end)?;
        let name = head[4..].try_into().ok()?;
        let mut body = at + 8;
        let size = match u32::from_be_bytes(head[..4].try_into().ok()?) {
            0 => end - at,
            1 => {
                let size = u64::from_be_bytes(self.read(body, end)?);
                body += 8;
                size
            }
            n => u64::from(n),
        };
        let next = at.checked_add(size)?;
        (body <= next && next <= end).then_some((name, (body, next)))
    }

    // Follow the fixed track hierarchy in every track. Skip media payloads,
    // including when an extended-size mdat precedes a trailing moov.
    fn movie(&mut self, mut at: u64, end: u64, path: &[&[u8; 4]]) -> Option<()> {
        const LEADING: &[&[u8; 4]] = &[
            b"ftyp", b"wide", b"free", b"skip", b"mdat", b"moov", b"uuid", b"pnot", b"styp",
        ];
        let (&wanted, rest) = path.split_first()?;
        let mut found = false;
        let mut media = false;
        while at < end {
            let (tag, (body, next)) = self.atom(at, end)?;
            let name = &tag;
            // Old MOVs need not start with ftyp. Do not accept arbitrary text
            // as an unknown box and seek past a disguised playlist.
            if at == 0 && !LEADING.contains(&name) {
                return None;
            }
            at = next;
            if matches!(name, b"rmra" | b"rmda" | b"rdrf" | b"cmov") {
                return None;
            }
            if name == wanted {
                if name == b"moov" {
                    self.moov.get_or_insert((body, at));
                }
                if rest.is_empty() {
                    self.local_references(body, at)?;
                } else {
                    self.movie(body, at, rest)?;
                }
                found = true;
            } else if name == b"dref" {
                return None;
            } else if name == b"mdat" && at > body {
                media = true;
            }
        }
        (found && (wanted != b"moov" || media)).then_some(())
    }

    fn find(&mut self, (mut at, end): Span, wanted: &[u8; 4]) -> Option<Span> {
        while at < end {
            let (name, span) = self.atom(at, end)?;
            if &name == wanted {
                return Some(span);
            }
            at = span.1;
        }
        None
    }

    fn info(&mut self, moov: Span) -> MovieInfo {
        let mut info = MovieInfo::default();
        let mut first_video = true;
        let (mut at, end) = moov;
        while at < end
            && let Some((name, span)) = self.atom(at, end)
        {
            at = span.1;
            if &name == b"mvhd" {
                info.duration = self.duration(span).unwrap_or_default();
            }
            if &name != b"trak" {
                continue;
            }
            let Some(mdia) = self.find(span, b"mdia") else {
                continue;
            };
            if first_video
                && let Some((handler, limit)) = self.find(mdia, b"hdlr")
                && self
                    .read::<12>(handler, limit)
                    .is_some_and(|data| &data[8..] == b"vide")
            {
                first_video = false;
                info.size = self.track_size(span).unwrap_or_default();
            }
            info.av1 = info.av1 || self.has_av1(mdia).unwrap_or(false);
        }
        info
    }

    fn duration(&mut self, (at, end): Span) -> Option<f64> {
        // mvhd v1 widens both timestamps and the duration. All ones means unknown.
        let (offset, ticks) = match self.read::<1>(at, end)?[0] {
            0 => {
                let n = u32::from_be_bytes(self.read(at.checked_add(16)?, end)?);
                (12, (n != u32::MAX).then_some(u64::from(n))?)
            }
            1 => {
                let n = u64::from_be_bytes(self.read(at.checked_add(24)?, end)?);
                (20, (n != u64::MAX).then_some(n)?)
            }
            _ => return None,
        };
        let scale = u32::from_be_bytes(self.read(at + offset, end)?);
        if scale == 0 {
            return None;
        }
        let seconds = ticks as f64 / f64::from(scale);
        (seconds > 0. && seconds <= 366. * 86400.).then_some(seconds)
    }

    fn track_size(&mut self, track: Span) -> Option<(u32, u32)> {
        let (at, end) = self.find(track, b"tkhd")?;
        let offset = match self.read::<1>(at, end)?[0] {
            0 => 76,
            1 => 88,
            _ => return None,
        };
        // tkhd width and height are unsigned 16.16 fixed-point values.
        let data = self.read::<8>(at.checked_add(offset)?, end)?;
        let w = u32::from_be_bytes(data[..4].try_into().ok()?) >> 16;
        let h = u32::from_be_bytes(data[4..].try_into().ok()?) >> 16;
        (w > 0 && h > 0 && w.max(h) <= 16384).then_some((w, h))
    }

    fn has_av1(&mut self, mdia: Span) -> Option<bool> {
        let minf = self.find(mdia, b"minf")?;
        let stbl = self.find(minf, b"stbl")?;
        let (mut at, end) = self.find(stbl, b"stsd")?;
        let header = self.read::<8>(at, end)?;
        let count = u32::from_be_bytes(header[4..].try_into().ok()?);
        at += 8;
        for _ in 0..count.min(64) {
            let (entry, span) = self.atom(at, end)?;
            if &entry == b"av01" {
                return Some(true);
            }
            at = span.1;
        }
        Some(false)
    }

    fn local_references(&mut self, mut at: u64, end: u64) -> Option<()> {
        let header = self.read::<8>(at, end)?;
        let count = u32::from_be_bytes(header[4..].try_into().ok()?);
        at += 8;
        // ISO BMFF and QuickTime self references have flag 1 and no location.
        if header[..4] != [0; 4] || count == 0 || end - at != u64::from(count) * 12 {
            return None;
        }
        for _ in 0..count {
            let entry = self.read::<12>(at, end)?;
            if entry[..4] != 12u32.to_be_bytes()
                || !matches!(&entry[4..8], b"url " | b"alis")
                || entry[8..] != 1u32.to_be_bytes()
            {
                return None;
            }
            at += 12;
        }
        Some(())
    }
}
