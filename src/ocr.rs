use crate::local;
use anyhow::{Result, anyhow, ensure};
use std::path::Path;
use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform, ColorManagementMode,
        ExifOrientationMode,
    },
    Media::Ocr::OcrEngine,
    Storage::{StorageFile, Streams::InMemoryRandomAccessStream},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::HSTRING,
};

pub const FORMATS: &[&str] = &[
    "jpg", "jpeg", "png", "bmp", "tif", "tiff", "webp", "heic", "pdf",
];

pub fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| FORMATS.iter().any(|s| s.eq_ignore_ascii_case(ext)))
}

pub fn check_reference(path: &Path) -> Result<()> {
    local::local_path(path)?;
    ensure!(supported(path), "Select a receipt photo or PDF");
    ensure!(
        path.to_str().is_some(),
        "Rename this file using standard Unicode characters"
    );
    ensure!(
        path.is_file(),
        "This receipt file is unavailable. Choose it again in the editor."
    );
    Ok(())
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

pub fn recognize(path: &Path) -> Result<String> {
    check_reference(path)?;
    ensure!(
        path.metadata()?.len() <= 32 * 1024 * 1024,
        "OCR accepts up to 32 MiB. Attach the reference without OCR or choose a smaller copy."
    );
    // Each read runs on a fresh worker. Release all WinRT objects before the apartment.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
        .map_err(|_| anyhow!("Cannot start the Windows OCR runtime"))?;
    let _apartment = Apartment;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| anyhow!("Windows OCR is unavailable. Check installed language OCR support or enter the receipt manually."))?;
    let limit = OcrEngine::MaxImageDimension()?.clamp(1, 4096);
    let text = read(&engine, path, limit)?;
    ensure!(
        !text.trim().is_empty(),
        "No text recognized. Try a clearer, upright image or enter the details manually."
    );
    Ok(text)
}

fn step<T>(name: &str, run: impl FnOnce() -> windows::core::Result<T>) -> Result<T> {
    run().map_err(|e| anyhow!("Windows could not {name} (0x{:08X}). Try an unlocked PDF or a clear JPG or PNG with an installed OCR language.", e.code().0))
}

fn read(engine: &OcrEngine, path: &Path, limit: u32) -> Result<String> {
    let file = step("open the receipt file", || {
        StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))?.join()
    })?;
    let decoder = if path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("pdf"))
    {
        let pdf = step("open the PDF", || {
            PdfDocument::LoadFromFileAsync(&file)?.join()
        })?;
        let stream = step("render page one", || {
            let page = pdf.GetPage(0)?;
            let stream = InMemoryRandomAccessStream::new()?;
            let size = page.Size()?;
            let options = PdfPageRenderOptions::new()?;
            let ratio = limit.min(2600) as f32 / size.Width.max(size.Height).max(1.);
            options.SetDestinationWidth((size.Width * ratio).max(1.) as u32)?;
            options.SetDestinationHeight((size.Height * ratio).max(1.) as u32)?;
            page.RenderWithOptionsToStreamAsync(&stream, &options)?
                .join()?;
            page.Close()?;
            stream.Seek(0)?;
            Ok(stream)
        })?;
        step("decode page one", || {
            BitmapDecoder::CreateAsync(&stream)?.join()
        })?
    } else {
        step("decode the photo", || {
            let stream = file.OpenReadAsync()?.join()?;
            BitmapDecoder::CreateAsync(&stream)?.join()
        })?
    };
    let bitmap = step("prepare the bitmap", || {
        let width = decoder.PixelWidth()?;
        let height = decoder.PixelHeight()?;
        let largest = width.max(height);
        let transform = BitmapTransform::new()?;
        if largest > limit {
            let fit = |n: u32| (u64::from(n) * u64::from(limit) / u64::from(largest)).max(1) as u32;
            transform.SetScaledWidth(fit(width))?;
            transform.SetScaledHeight(fit(height))?;
        }
        decoder
            .GetSoftwareBitmapTransformedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Premultiplied,
                &transform,
                ExifOrientationMode::RespectExifOrientation,
                ColorManagementMode::DoNotColorManage,
            )?
            .join()
    })?;
    let result = step("recognize text", || engine.RecognizeAsync(&bitmap)?.join())?;
    let lines = result.Lines()?;
    let mut text = String::new();
    for i in 0..lines.Size()? {
        text.push_str(&lines.GetAt(i)?.Text()?.to_string_lossy());
        text.push('\n');
    }
    Ok(text)
}
