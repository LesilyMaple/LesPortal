//! Data only. Link the identity from the same invocation into the executable.
//! The release checker reads this section directly without loading the image.
#![no_std]

const RECORD: &str = concat!(
    "LesPortal.UI/2\n",
    env!("CARGO_PKG_NAME"),
    "\n",
    env!("CARGO_BIN_NAME"),
    "\n",
    env!("LESPORTAL_UI_INPUTS"),
    "\n"
);

#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".lpui")]
pub static LESPORTAL_UI_BUILD: [u8; RECORD.len()] = *RECORD.as_bytes().first_chunk().unwrap();
