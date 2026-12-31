use std::{
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};

const PREVIEW_PATHS: usize = 3;

pub(crate) struct Terms {
    phrase: String,
}

impl Terms {
    pub fn new(raw: &str) -> Self {
        Self {
            phrase: raw.trim().to_uppercase(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.phrase.is_empty()
    }

    pub fn phrase(&self) -> &str {
        &self.phrase
    }

    // Return the original chunk offset and the byte offset within its uppercase
    // copy. One original scalar takes at most four bytes and folds to at least one.
    fn locate(&self, text: &str, valid: Option<&AtomicBool>) -> Option<(usize, usize)> {
        if self.is_empty() {
            return None;
        }
        let overlap = self.phrase.len().saturating_mul(4);
        let chunk = (32 * 1024).max(overlap.saturating_mul(2));
        let mut base = 0;
        while base < text.len() {
            if valid.is_some_and(|v| !v.load(Ordering::Acquire)) {
                break;
            }
            let rest = &text[base..];
            let end = rest.floor_char_boundary(chunk);
            if let Some(hit) = rest[..end].to_uppercase().find(&self.phrase) {
                return Some((base, hit));
            }
            if end == rest.len() {
                break;
            }
            base += rest.floor_char_boundary(end - overlap);
        }
        None
    }

    // Case conversion may expand (ß→SS) or change UTF-8 byte offsets. Return
    // whole original characters for both the excerpt and the displayed label.
    pub fn range(&self, text: &str, valid: Option<&AtomicBool>) -> Option<Range<usize>> {
        let (base, hit) = self.locate(text, valid)?;
        let mut pos = 0;
        let mut start = 0;
        for (index, ch) in text[base..].char_indices() {
            if pos <= hit {
                start = index;
            }
            pos += ch.to_uppercase().map(char::len_utf8).sum::<usize>();
            if pos >= hit + self.phrase.len() {
                return Some(base + start..base + index + ch.len_utf8());
            }
        }
        None
    }

    // Each field is searched independently. Spaces and quotes are literal.
    pub(super) fn metadata(&self, origin: &str, files: &[String]) -> bool {
        if self.is_empty() {
            return true;
        }
        let source = origin.to_uppercase();
        source.contains(&self.phrase)
            || super::source_alias(&source).is_some_and(|s| self.locate(s, None).is_some())
            || files.iter().any(|p| self.locate(p, None).is_some())
    }

    pub(super) fn matches(
        &self,
        text: &str,
        origin: &str,
        files: &[String],
        valid: &AtomicBool,
    ) -> bool {
        self.metadata(origin, files) || self.locate(text, Some(valid)).is_some()
    }

    pub fn preview_paths(&self, mut files: Vec<String>) -> Vec<String> {
        if files.len() <= PREVIEW_PATHS {
            return files;
        }
        let mut selected = Vec::with_capacity(PREVIEW_PATHS);
        if !self.is_empty() {
            for (index, path) in files.iter().enumerate() {
                if self.locate(path, None).is_some() {
                    selected.push(index);
                    if selected.len() == PREVIEW_PATHS {
                        break;
                    }
                }
            }
        }
        for index in 0..PREVIEW_PATHS {
            if selected.len() < PREVIEW_PATHS && !selected.contains(&index) {
                selected.push(index);
            }
        }
        selected.sort_unstable();
        selected
            .into_iter()
            .map(|i| std::mem::take(&mut files[i]))
            .collect()
    }
}
