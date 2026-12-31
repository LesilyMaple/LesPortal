use super::{Result, picture::Picture};
use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: acquired on this worker by render(), after a successful RoInitialize.
        unsafe { RoUninitialize() }
    }
}

pub(super) fn render(source: Vec<u8>, page: usize) -> Result<Picture> {
    // SAFETY: preview decoding runs on a background thread. The guard
    // outlives every WinRT object, including on errors and early returns.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|_| "pdf")?;
    let _apartment = Apartment;
    render_page(source, page).ok_or("pdf")
}

fn render_page(source: Vec<u8>, page: usize) -> Option<Picture> {
    // The parser only sees a snapshot of the already checked file. No shell
    // extension, filename-based second open, or temporary PDF is involved.
    let input = InMemoryRandomAccessStream::new().ok()?;
    {
        let writer = DataWriter::CreateDataWriter(&input.GetOutputStreamAt(0).ok()?).ok()?;
        for chunk in source.chunks(1024 * 1024) {
            writer.WriteBytes(chunk).ok()?;
            if writer.StoreAsync().ok()?.join().ok()? as usize != chunk.len() {
                return None;
            }
        }
        writer.DetachStream().ok()?;
    }
    drop(source);
    input.Seek(0).ok()?;
    let doc = PdfDocument::LoadFromStreamAsync(&input).ok()?.join().ok()?;
    let pages = doc.PageCount().ok()? as usize;
    if page >= pages {
        return None;
    }
    let pdf_page = doc.GetPage(page as u32).ok()?;
    let size = pdf_page.Size().ok()?;
    if !size.Width.is_finite()
        || !size.Height.is_finite()
        || size.Width <= 0.0
        || size.Height <= 0.0
    {
        return None;
    }
    let options = PdfPageRenderOptions::new().ok()?;
    let scale = 2304.0 / size.Width.max(size.Height);
    options
        .SetDestinationWidth((size.Width * scale).round().clamp(1., 2304.) as u32)
        .ok()?;
    options
        .SetDestinationHeight((size.Height * scale).round().clamp(1., 2304.) as u32)
        .ok()?;
    let output = InMemoryRandomAccessStream::new().ok()?;
    pdf_page
        .RenderWithOptionsToStreamAsync(&output, &options)
        .ok()?
        .join()
        .ok()?;
    pdf_page.Close().ok()?;

    let len = output.Size().ok()?;
    if len == 0 || len > 32 << 20 {
        return None;
    }
    let reader = DataReader::CreateDataReader(&output.GetInputStreamAt(0).ok()?).ok()?;
    if reader.LoadAsync(len as u32).ok()?.join().ok()? != len as u32 {
        return None;
    }
    let mut bytes = vec![0u8; len as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    let mut image = Picture::still(image::load_from_memory(&bytes).ok()?.into_rgba8());
    image.page = page;
    image.pages = pages;
    Some(image)
}
