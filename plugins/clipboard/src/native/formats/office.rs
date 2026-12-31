//! Classify advertised formats before asking an owner to render any content.
//! Spreadsheet formats are signals only. Never request their private payloads.
use windows_sys::Win32::System::{
    DataExchange::{EnumClipboardFormats, GetClipboardFormatNameW},
    Ole::{CF_BITMAP, CF_DIB, CF_DIBV5, CF_DIF, CF_OEMTEXT, CF_SYLK, CF_TEXT, CF_UNICODETEXT},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Primary {
    Cells,
    Text,
    Picture,
}

fn sheet_format(format: u32, wps: bool) -> bool {
    if format == u32::from(CF_SYLK) || format == u32::from(CF_DIF) {
        return true;
    }
    if format < 0xc000 {
        return false;
    }
    let mut buf = [0u16; 256];
    let size = unsafe { GetClipboardFormatNameW(format, buf.as_mut_ptr(), buf.len() as i32) };
    if size <= 0 {
        return false;
    }
    let name = String::from_utf16_lossy(&buf[..size as usize]).to_ascii_lowercase();
    matches!(
        name.as_str(),
        "xml spreadsheet"
            | "biff12"
            | "biff8"
            | "biff5"
            | "biff4"
            | "biff3"
            | "xltable"
            | "wps.et"
            | "wps_et"
            | "etworkbook"
            | "et_sheet"
    ) || name.starts_with("kingsoft.et.")
        || name.starts_with("wps.et.")
        || name.starts_with("wps_et_")
        || (wps && name == "csv")
}

// Called only with Unicode text available and an already checked owner.
// Plain WPS Writer and arbitrary HTML tables are not spreadsheet evidence.
pub(super) fn primary(source: &str, png: u32) -> Primary {
    if ["excel", "et", "scalc"]
        .iter()
        .any(|s| source.eq_ignore_ascii_case(s))
    {
        return Primary::Cells;
    }
    let wps = source.eq_ignore_ascii_case("wps");
    let mut first = None;
    let mut format = 0;
    loop {
        format = unsafe { EnumClipboardFormats(format) };
        if format == 0 {
            break;
        }
        if sheet_format(format, wps) {
            return Primary::Cells;
        }
        if first.is_none() {
            if [CF_UNICODETEXT, CF_TEXT, CF_OEMTEXT]
                .map(u32::from)
                .contains(&format)
            {
                first = Some(Primary::Text);
            } else if format == png
                || [CF_DIBV5, CF_DIB, CF_BITMAP]
                    .map(u32::from)
                    .contains(&format)
            {
                first = Some(Primary::Picture);
            }
        }
    }
    first.unwrap_or(Primary::Text)
}
