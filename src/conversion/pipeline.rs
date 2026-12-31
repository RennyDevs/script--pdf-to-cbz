//! Coordinación por PDF, workers y reintentos.

use indicatif::MultiProgress;
use rayon::ThreadPool;
use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::config::{ConversionSettings, RuntimeSettings};
use crate::conversion::archive::{temp_cbz_path, CbzArchiveWriter};
use crate::conversion::stream::{page_capacity, stream_pdf_to_writer};
use crate::error::{AppError, ErrorKind, Result};

/// Retardo entre reintentos: backoff acotado (50 ms por intento, tope
/// 200 ms). Justificado para errores transitorios de E/S (bloqueos
/// temporales, montajes de red) sin penalizar lotes grandes.
fn retry_backoff(attempt: usize) -> Duration {
    Duration::from_millis(50 * attempt.min(4) as u64)
}

/// Ejecuta una operación con una política de reintentos acotada.
///
/// El número total de intentos es sin ambigüedad: `max_retries + 1`. Solo se
/// reintentan los errores recuperables ([`ErrorKind::is_retryable`]); los
/// errores permanentes (configuración inválida, archivo no PDF, cifrado no
/// soportado, fallos de escritura o codificación) no se repiten y se
/// devuelven de inmediato. Cada reintento se informa mediante
/// `on_retry(intento_actual, total_intentos, error)` antes de esperar el
/// backoff; si todos los intentos fallan, se devuelve intacto el último
/// error.
pub fn retry_operation<T, F, G>(
    max_retries: usize,
    mut operation: F,
    mut on_retry: G,
) -> Result<T>
where
    F: FnMut(usize) -> Result<T>,
    G: FnMut(usize, usize, &AppError),
{
    let total_attempts = max_retries + 1;
    let mut attempt = 0;
    loop {
        attempt += 1;
        match operation(attempt) {
            Ok(value) => return Ok(value),
            Err(error) => {
                if error.kind.is_retryable() && attempt < total_attempts {
                    on_retry(attempt, total_attempts, &error);
                    std::thread::sleep(retry_backoff(attempt));
                } else {
                    return Err(error);
                }
            }
        }
    }
}

/// Procesa un único PDF: renderiza las páginas con streaming (cola acotada) y
/// escribe el CBZ de forma atómica, publicándolo solo si todo quedó completo;
/// opcionalmente elimina el original después.
///
/// La renderización y la escritura del CBZ se ejecutan con la política de
/// reintentos de [`retry_operation`]: solo los errores recuperables se
/// repiten. Las páginas se entregan al escritor ZIP en el orden original
/// aunque se rendericen fuera de orden, y como mucho [`page_capacity`]
/// páginas por PDF permanecen en memoria a la vez.
///
/// `pool` es el pool de renderizado compartido por todo el lote:
/// el paralelismo de páginas se reparte entre todos los PDFs del lote en vez
/// de crear un pool por PDF.
///
/// La eliminación del original ocurre después de publicar el CBZ final y
/// fuera del bucle de reintentos: si falla, el CBZ ya existe y volver a
/// renderizar la conversión completa sería incorrecto.
pub fn pdf_to_cbz(
    pdf_path: &Path,
    output_dir: &Path,
    conversion: &ConversionSettings,
    runtime: &RuntimeSettings,
    dpi_override: Option<u32>,
    progress: &MultiProgress,
    pool: &ThreadPool,
) -> Result<bool> {
    let stem = pdf_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .ok_or_else(|| {
            AppError::new(
                ErrorKind::Io,
                format!("Obtener nombre de archivo para {}", pdf_path.display()),
            )
        })?;

    let cbz_name = format!("{}.cbz", stem);
    let cbz_path = output_dir.join(&cbz_name);

    if cbz_path.exists() && !runtime.force {
        progress
            .suspend(|| eprintln!("⚠️  {} ya existe. Usa --force para sobrescribir.", cbz_name));
        return Ok(false);
    }

    // Sobrescribir DPI por archivo si hay una entrada en la configuración.
    let mut conversion = conversion.clone();
    if let Some(dpi) = dpi_override {
        conversion.dpi = dpi;
    }

    let capacity = page_capacity(runtime.workers);

    // Fase 1 (reintentable): renderizar con streaming y escribir el CBZ de
    // forma atómica (temporal único + rename). El escritor se crea de forma
    // anticipada; si el PDF no produce entradas (sin páginas o fallo), su
    // `Drop` elimina el temporal sin publicar nada.
    let produced = retry_operation(
        runtime.max_retries,
        |_| -> Result<bool> {
            let temp_path = temp_cbz_path(output_dir, &stem);
            let mut writer = CbzArchiveWriter::create(&temp_path)?;

            let written = stream_pdf_to_writer(
                pdf_path,
                &conversion,
                runtime.workers > 1,
                capacity,
                pool,
                progress,
                &mut |name: &str, bytes: &[u8]| writer.add_entry(name, bytes),
            )?;

            if written == 0 {
                // PDF sin páginas: no se publica un CBZ vacío; el `Drop` del
                // escritor borra el temporal.
                return Ok(false);
            }
            writer.finish(&cbz_path)?;
            Ok(true)
        },
        |attempt, total_attempts, error| {
            progress.suspend(|| {
                eprintln!(
                    "⚠️  Intento {attempt}/{total_attempts} falló para {}: {error}; reintentando...",
                    pdf_path.display()
                );
            });
        },
    )?;

    if !produced {
        progress.suspend(|| {
            eprintln!("⚠️  El PDF {} no generó imágenes.", pdf_path.display())
        });
        return Ok(false);
    }

    // El PDF original se elimina únicamente después de publicar el CBZ final
    // y solo si la política de borrado lo autoriza. Este paso es permanente:
    // si falla, el CBZ ya está publicado y reintentar la conversión completa
    // no tendría sentido.
    if runtime.delete_pdf {
        fs::remove_file(pdf_path).map_err(|e| {
            AppError::with_source(
                ErrorKind::Io,
                e,
                format!("Eliminar {}", pdf_path.display()),
            )
        })?;
    }

    progress.suspend(|| println!("📦 Comprimido: {}", cbz_name));
    Ok(true)
}
