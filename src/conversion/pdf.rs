//! Apertura e interpretación/renderizado Hayro de PDFs.
//!
//! La apertura se separa del renderizado para que el flujo de streaming
//! ([`crate::conversion::stream`]) pueda reportar errores de apertura de
//! forma temprana y renderizar página a página con backpressure.

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf};
use hayro::{render, PixmapSettings, RenderCache, RenderSettings};
use image::codecs::jpeg::JpegEncoder;
use image::ExtendedColorType;
use indicatif::ProgressBar;
use std::fs;
use std::io::Cursor;
use std::path::Path;

use crate::config::ConversionSettings;
use crate::error::{AppError, ErrorKind, Result};
use crate::image::filters::{
    adjust_brightness_contrast_gamma, binarize, invert_colors_preserving_range,
    meets_threshold, to_grayscale,
};

/// Abre un PDF y devuelve su documento Hayro.
///
/// Traduce los errores de carga al dominio: PDF cifrado/protegido y PDF
/// inválido o dañado producen [`ErrorKind::Pdf`] con un mensaje accionable.
pub fn open_pdf(pdf_path: &Path) -> Result<Pdf> {
    let data = fs::read(pdf_path).map_err(|e| {
        AppError::with_source(
            ErrorKind::Io,
            e,
            format!("Leer {}", pdf_path.display()),
        )
    })?;
    match Pdf::new(data) {
        Ok(pdf) => Ok(pdf),
        // detectar PDFs protegidos/cifrados y reportarlo.
        Err(LoadPdfError::Decryption(dec_error)) => {
            Err(AppError::with_source(
                ErrorKind::Pdf,
                dec_error,
                format!(
                    "Abrir {}: PDF protegido/cifrado ({}): se omite este archivo.",
                    pdf_path.display(),
                    encryption_reason(dec_error)
                ),
            ))
        }
        Err(e) => {
            Err(AppError::with_source(
                ErrorKind::Pdf,
                e,
                format!("Abrir {} (PDF inválido o dañado)", pdf_path.display()),
            ))
        }
    }
}

/// Renderiza una sola página a JPEG en memoria.
///
/// `cache` debe ser un [`RenderCache`] con alcance de una página (paralelo) o
/// de todo el PDF (serie): la caché no es `Send`/`Sync` porque internamente
/// usa `Rc<RefCell<_>>`, así que no puede compartirse entre hilos. Los
/// settings (`interpreter_settings`, `render_settings`, `pixmap_settings`) sí
/// pueden compartirse entre páginas de un mismo PDF.
pub(crate) fn render_page<'a>(
    index: usize,
    page: &'a Page<'a>,
    cache: &RenderCache<'a>,
    interpreter_settings: &InterpreterSettings,
    render_settings: &RenderSettings,
    pixmap_settings: &PixmapSettings,
    conversion: &ConversionSettings,
    progress: Option<&ProgressBar>,
) -> Result<(String, Vec<u8>)> {
    let pixmap = render(
        page,
        cache,
        interpreter_settings,
        render_settings,
        pixmap_settings,
    );
    let mut rgb: Vec<u8> = pixmap
        .data_as_u8_slice()
        .chunks_exact(4)
        .flat_map(|pixel| pixel[..3].iter().copied())
        .collect();

    // Filtros de calidad de imagen (aplicados antes de la inversión).
    let filters = &conversion.filters;
    if filters.grayscale {
        to_grayscale(&mut rgb);
    }
    if filters.brightness != 0.0 || filters.contrast != 1.0 || filters.gamma != 1.0 {
        adjust_brightness_contrast_gamma(
            &mut rgb,
            filters.brightness,
            filters.contrast,
            filters.gamma,
        );
    }
    if let Some(t) = filters.threshold {
        binarize(&mut rgb, t);
    }

    let inversion = &conversion.inversion;
    let page_number = index + 1;
    let should_invert = inversion.enabled
        && (inversion.pages.is_empty() || inversion.pages.contains(&page_number))
        && meets_threshold(&rgb, inversion.luminance_threshold);

    if should_invert {
        rgb = invert_colors_preserving_range(&rgb, pixmap.width() as u32, pixmap.height() as u32);
    }

    // La salida sigue siendo JPEG (CBZ es un ZIP de imágenes; no se sustituye
    // por WebP/PNG ni se re-comprime sin medición).
    let mut jpeg = Cursor::new(Vec::new());
    JpegEncoder::new_with_quality(&mut jpeg, conversion.quality)
        .encode(
            &rgb,
            pixmap.width() as u32,
            pixmap.height() as u32,
            ExtendedColorType::Rgb8,
        )
        .map_err(|e| {
            AppError::with_source(
                ErrorKind::Encoding,
                e,
                format!("Codificar página {}", index + 1),
            )
        })?;

    if let Some(pb) = progress {
        pb.inc(1);
    }

    Ok((format!("page-{:03}.jpg", index + 1), jpeg.into_inner()))
}

/// Descripción de por qué un PDF cifrado no puede leerse.
fn encryption_reason(error: DecryptionError) -> &'static str {
    match error {
        DecryptionError::PasswordProtected => {
            "requiere contraseña (o la contraseña proporcionada es incorrecta)"
        }
        DecryptionError::InvalidEncryption => "cifrado no válido o dañado",
        DecryptionError::UnsupportedAlgorithm => "algoritmo de cifrado no soportado",
    }
}
