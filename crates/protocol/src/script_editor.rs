use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{fmt, io};

pub const FEATURE: &str = "scriptActions.editor.v1";
const CHUNK: usize = 24 * 1024;
pub const OVERSIZED: &str = "此动作的定义过大，编辑页仅支持导出或删除。";
pub const MAX_DOCUMENT: usize = 256 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    offset: usize,
    last: bool,
    text: String,
}

impl fmt::Debug for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorPart")
            .field("bytes", &self.text.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editor_chunks_preserve_unicode_and_reject_out_of_order_parts() {
        let original = "甲\\\n😀".repeat(CHUNK);
        let mut parts = Vec::new();
        send(&original, |p| {
            parts.push(p);
            Ok(())
        })
        .unwrap();
        assert!(parts.len() > 1);
        let mut input = Assembly::default();
        assert!(input.push::<String>(parts[1].clone()).is_err());
        let mut output = None;
        for p in parts {
            output = input.push::<String>(p).unwrap();
        }
        assert_eq!(output.unwrap(), original);
    }

    #[test]
    fn outbound_documents_wait_for_previous_credit() {
        let mut output = Outbox::default();
        let mut input = Assembly::default();
        let first = output.enqueue(&"first").unwrap().unwrap();
        assert!(output.enqueue(&"second").unwrap().is_none());
        assert_eq!(
            input.push::<String>(first).unwrap().as_deref(),
            Some("first")
        );
        assert_eq!(
            input
                .push::<String>(output.next().unwrap())
                .unwrap()
                .as_deref(),
            Some("second")
        );
        assert!(output.next().is_none());
    }
}

pub fn send<T: Serialize>(
    value: &T,
    mut emit: impl FnMut(Part) -> io::Result<()>,
) -> io::Result<()> {
    let text = serde_json::to_string(value)?;
    if text.len() > MAX_DOCUMENT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "脚本编辑数据超过本次传输上限，请减少选择的动作数量或缩短本次脚本。",
        ));
    }
    let mut offset = 0;
    while offset < text.len() {
        let end = text.floor_char_boundary((offset + CHUNK).min(text.len()));
        emit(Part {
            offset,
            last: end == text.len(),
            text: text[offset..end].to_owned(),
        })?;
        offset = end;
    }
    Ok(())
}

#[derive(Default)]
pub struct Assembly(String);

impl Assembly {
    pub fn push<T: DeserializeOwned>(&mut self, part: Part) -> io::Result<Option<T>> {
        if part.offset != self.0.len()
            || part.text.is_empty()
            || part.text.len() > CHUNK
            || self.0.len().saturating_add(part.text.len()) > MAX_DOCUMENT
        {
            self.0.clear();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "脚本编辑数据接收不完整。",
            ));
        }
        self.0.push_str(&part.text);
        if part.last {
            return Ok(Some(serde_json::from_str(&std::mem::take(&mut self.0))?));
        }
        Ok(None)
    }
}

#[derive(Default)]
pub struct Outbox {
    parts: std::collections::VecDeque<Part>,
    buffered: usize,
    in_flight: bool,
}

impl Outbox {
    pub fn enqueue<T: Serialize>(&mut self, value: &T) -> io::Result<Option<Part>> {
        let mut parts = Vec::new();
        let mut bytes = 0;
        send(value, |p| {
            bytes += p.text.len();
            if bytes + self.buffered > MAX_DOCUMENT {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "编辑数据正在传输，请稍后重试。",
                ));
            }
            parts.push(p);
            Ok(())
        })?;
        self.parts.extend(parts);
        self.buffered += bytes;
        if self.in_flight {
            Ok(None)
        } else {
            Ok(self.next())
        }
    }
    pub fn next(&mut self) -> Option<Part> {
        let p = self.parts.pop_front();
        self.in_flight = p.is_some();
        if let Some(part) = &p {
            self.buffered -= part.text.len();
        }
        p
    }
}
