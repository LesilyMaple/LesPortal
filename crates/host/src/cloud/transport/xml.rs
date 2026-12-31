//! Bounded parser for DAV multistatus and S3 listing responses. Only built-in
//! XML entities and character references are accepted. Never resolve a DTD.
use super::{INCOMPLETE, Outcome};
use quick_xml::{Reader, escape::resolve_xml_entity, events::Event};

pub(super) fn read(
    body: &[u8],
    root: &str,
    mut element: impl FnMut(&str, &str) -> Outcome<()>,
) -> Outcome<()> {
    let mut reader = Reader::from_reader(body);
    reader.config_mut().expand_empty_elements = true;
    let mut path = String::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut started = false;
    loop {
        let mut text = String::new();
        match reader.read_event().map_err(|_| INCOMPLETE)? {
            Event::Start(tag) => {
                let name = tag.local_name();
                let name = std::str::from_utf8(name.as_ref()).map_err(|_| INCOMPLETE)?;
                if stack.len() >= 24 || name.len() > 128 || name.is_empty() {
                    return Err(INCOMPLETE.into());
                }
                if stack.is_empty() {
                    if started || name != root {
                        return Err(INCOMPLETE.into());
                    }
                    started = true;
                }
                stack.push((path.len(), String::new()));
                if !path.is_empty() {
                    path.push('/');
                }
                path.push_str(name);
                continue;
            }
            Event::End(_) => {
                let (length, value) = stack.pop().ok_or(INCOMPLETE)?;
                element(&path, &value)?;
                path.truncate(length);
                continue;
            }
            Event::Text(s) => text.push_str(&s.decode().map_err(|_| INCOMPLETE)?),
            Event::CData(s) => text.push_str(&s.decode().map_err(|_| INCOMPLETE)?),
            Event::GeneralRef(entity) => {
                if let Some(c) = entity.resolve_char_ref().map_err(|_| INCOMPLETE)? {
                    text.push(c);
                } else {
                    text.push_str(
                        resolve_xml_entity(&entity.decode().map_err(|_| INCOMPLETE)?)
                            .ok_or(INCOMPLETE)?,
                    );
                }
            }
            Event::Decl(_) if !started => continue,
            Event::Comment(_) => continue,
            Event::Eof if started && stack.is_empty() => return Ok(()),
            _ => return Err(INCOMPLETE.into()),
        }
        if let Some((_, value)) = stack.last_mut() {
            if value.len() + text.len() > 32 * 1024 {
                return Err(INCOMPLETE.into());
            }
            value.push_str(&text);
        } else if !text.trim().is_empty() {
            return Err(INCOMPLETE.into());
        }
    }
}
