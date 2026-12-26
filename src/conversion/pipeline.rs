//! Coordinación por PDF, workers y reintentos.

use anyhow::{Context, Result};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use indicatif::MultiProgress;

use crate::conversion::archive::{temp_cbz_path, write_cbz_atomic};
use crate::conversion::pdf::render_pdf_to_images;

/// Procesa un único PDF: renderiza, escribe CBZ atómicamente y opcionalmente
/// elimina el original. Reintenta hasta `max_retries` veces en caso de error
/// transitorio.
pub fn pdf_to_cbz(
    pdf_path: &Path,
    output_dir: &Path,
    dpi: u32,
    quality: u8,
    force: bool,
    delete_pdf: bool,
    invert: bool,
    invert_pages: &HashSet<usize>,
    invert_threshold: f32,
    grayscale: bool,
    threshold: Option<u8>,
    brightness: f32,
    contrast: f32,
    gamma: f32,
    dpi_override: Option<u32>,
    workers: usize,
    max_retries: usize,
    progress: &MultiProgress,
) -> Result<bool> {
    let stem = pdf_path
        .file_stem()
        .context("Obtener nombre del archivo")?
        .to_string_lossy();

    let cbz_name = format!("{}.cbz", stem);
    let cbz_path = output_dir.join(&cbz_name);

    if cbz_path.exists() && !force {
        progress
            .suspend(|| eprintln!("⚠️  {} ya existe. Usa --force para sobrescribir.", cbz_name));
        return Ok(false);
    }

    // Sobrescribir DPI por archivo si hay una entrada en la configuración.
    let effective_dpi = dpi_override.unwrap_or(dpi);

    let invert_pages_set: HashSet<usize> = invert_pages.iter().copied().collect();

    // Reintentar hasta max_retries veces en caso de error transitorio.
    let mut last_error: Option<anyhow::Error> = None;
    for attempt in 0..=max_retries {
        let result = (|| -> Result<Vec<(String, Vec<u8>)>> {
            render_pdf_to_images(
                pdf_path,
                effective_dpi,
                quality,
                invert,
                &invert_pages_set,
                invert_threshold,
                grayscale,
                threshold,
                brightness,
                contrast,
                gamma,
                workers > 1,
                progress,
            )
        })();

        match result {
            Ok(images) => {
                if images.is_empty() {
                    progress.suspend(|| {
                        eprintln!("⚠️  El PDF {} no generó imágenes.", pdf_path.display())
                    });
                    return Ok(false);
                }

                // Escritura atómica del CBZ: temporal único + rename.
                let temp_path = temp_cbz_path(output_dir, &stem);
                write_cbz_atomic(&temp_path, &cbz_path, &images)?;

                // El PDF original se elimina únicamente después de publicar el
                // CBZ final y solo si la política de borrado lo autoriza.
                if delete_pdf {
                    fs::remove_file(pdf_path)
                        .with_context(|| format!("Eliminar {}", pdf_path.display()))?;
                }

                progress.suspend(|| println!("📦 Comprimido: {}", cbz_name));
                return Ok(true);
            }
            Err(e) => {
                last_error = Some(e);
                if attempt < max_retries {
                    progress.suspend(|| {
                        eprintln!(
                            "⚠️  Intento {}/{} falló para {}, reintentando...",
                            attempt + 1,
                            max_retries + 1,
                            pdf_path.display()
                        )
                    });
                }
            }
        }
    }

    Err(last_error
        .unwrap_or_else(|| anyhow::anyhow!("Error desconocido procesando {}", pdf_path.display())))
}
