//! Apertura e interpretación/renderizado Hayro de PDFs.

use anyhow::{Context, Result};
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::{DecryptionError, Pdf};
use hayro::{render, PixmapSettings, RenderCache, RenderSettings};
use image::codecs::jpeg::JpegEncoder;
use image::ExtendedColorType;
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use rayon::iter::{IndexedParallelIterator, IntoParallelRefIterator, ParallelIterator};
use std::collections::HashSet;
use std::error::Error;
use std::fs;
use std::io::Cursor;
use std::path::Path;
use hayro::vello_cpu::color::palette::css::WHITE;

use crate::image::filters::{
    adjust_brightness_contrast_gamma, binarize, invert_colors_preserving_range,
    meets_threshold, to_grayscale,
};

/// Renderiza una sola página a JPEG en memoria.
fn render_page<'a>(
    index: usize,
    page: &'a Page<'a>,
    cache: &RenderCache<'a>,
    interpreter_settings: &InterpreterSettings,
    render_settings: &RenderSettings,
    pixmap_settings: &PixmapSettings,
    quality: u8,
    invert: bool,
    invert_pages: &HashSet<usize>,
    invert_threshold: f32,
    grayscale: bool,
    threshold: Option<u8>,
    brightness: f32,
    contrast: f32,
    gamma: f32,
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
    if grayscale {
        to_grayscale(&mut rgb);
    }
    if brightness != 0.0 || contrast != 1.0 || gamma != 1.0 {
        adjust_brightness_contrast_gamma(&mut rgb, brightness, contrast, gamma);
    }
    if let Some(t) = threshold {
        binarize(&mut rgb, t);
    }

    let page_number = index + 1;
    let should_invert = invert
        && (invert_pages.is_empty() || invert_pages.contains(&page_number))
        && meets_threshold(&rgb, invert_threshold);

    if should_invert {
        rgb = invert_colors_preserving_range(&rgb, pixmap.width() as u32, pixmap.height() as u32);
    }

    let mut jpeg = Cursor::new(Vec::new());
    JpegEncoder::new_with_quality(&mut jpeg, quality)
        .encode(
            &rgb,
            pixmap.width() as u32,
            pixmap.height() as u32,
            ExtendedColorType::Rgb8,
        )
        .with_context(|| format!("Codificar página {}", index + 1))?;

    if let Some(pb) = progress {
        pb.inc(1);
    }

    Ok((format!("page-{:03}.jpg", index + 1), jpeg.into_inner()))
}

/// Renderiza todas las páginas de un PDF a imágenes JPEG en memoria.
pub fn render_pdf_to_images(
    pdf_path: &Path,
    dpi: u32,
    quality: u8,
    invert: bool,
    invert_pages: &HashSet<usize>,
    invert_threshold: f32,
    grayscale: bool,
    threshold: Option<u8>,
    brightness: f32,
    contrast: f32,
    gamma: f32,
    parallel: bool,
    progress: &MultiProgress,
) -> Result<Vec<(String, Vec<u8>)>> {
    let data = fs::read(pdf_path).with_context(|| format!("Leer {}", pdf_path.display()))?;
    let pdf = match Pdf::new(data) {
        Ok(pdf) => pdf,
        Err(e) => {
            // detectar PDFs protegidos/cifrados y reportarlo.
            let dec_error = e
                .source()
                .and_then(|source| source.downcast_ref::<DecryptionError>().copied());
            if let Some(error) = dec_error {
                return Err(anyhow::anyhow!(
                    "PDF protegido/cifrado ({}): se omite este archivo.",
                    encryption_reason(error)
                ))
                .with_context(|| format!("Abrir {}", pdf_path.display()));
            }
            return Err(e).with_context(|| format!("Abrir {}", pdf_path.display()));
        }
    };
    let pages = pdf.pages();

    if pages.is_empty() {
        return Ok(Vec::new());
    }

    // barra de progreso por PDF (páginas renderizadas).
    let page_bar = progress.add(ProgressBar::new(pages.len() as u64));
    page_bar.set_style(
        ProgressStyle::default_bar()
            .template("[{elapsed_precise}] {bar:40.cyan/blue} {pos}/{len} páginas ({msg})")
            .unwrap()
            .progress_chars("#>-"),
    );
    page_bar.set_message(
        pdf_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string(),
    );

    let interpreter_settings = InterpreterSettings::default();
    let render_settings = RenderSettings::default();
    let scale = dpi as f32 / 72.0;
    let pixmap_settings = PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: WHITE,
    };

    if parallel {
        let result = pages
            .par_iter()
            .enumerate()
            .map(|(index, page)| {
                let cache = RenderCache::new();
                render_page(
                    index,
                    page,
                    &cache,
                    &interpreter_settings,
                    &render_settings,
                    &pixmap_settings,
                    quality,
                    invert,
                    invert_pages,
                    invert_threshold,
                    grayscale,
                    threshold,
                    brightness,
                    contrast,
                    gamma,
                    Some(&page_bar),
                )
            })
            .collect::<Vec<_>>()
            .into_iter()
            .collect();
        page_bar.finish_and_clear();
        result
    } else {
        let cache = RenderCache::new();
        let result = pages
            .iter()
            .enumerate()
            .map(|(index, page)| {
                render_page(
                    index,
                    page,
                    &cache,
                    &interpreter_settings,
                    &render_settings,
                    &pixmap_settings,
                    quality,
                    invert,
                    invert_pages,
                    invert_threshold,
                    grayscale,
                    threshold,
                    brightness,
                    contrast,
                    gamma,
                    Some(&page_bar),
                )
            })
            .collect();
        page_bar.finish_and_clear();
        result
    }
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
