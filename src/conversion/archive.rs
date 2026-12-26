//! Codificación y escritura CBZ.

use crate::error::{AppError, ErrorKind, Result};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use zip::write::FileOptions;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Genera la ruta de un archivo temporal único en el mismo directorio del
/// CBZ final.
pub fn temp_cbz_path(output_dir: &Path, stem: &str) -> PathBuf {
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    output_dir.join(format!(".{}.cbz.{}.{}.tmp", stem, std::process::id(), seq))
}

/// Escribe el CBZ de forma atómica:
///
/// 1. Escribe todas las entradas en un archivo temporal único y finaliza el
///    ZIP correctamente.
/// 2. Solo si la escritura terminó sin error, renombra el temporal al nombre
///    final (retirando antes el destino si existe, caso `--force`).
/// 3. Si algo falla, elimina el temporal sin ocultar el error original; el
///    nombre final nunca queda truncado ni parcial.
pub fn write_cbz_atomic(
    temp_path: &Path,
    final_path: &Path,
    images: &[(String, Vec<u8>)],
) -> Result<()> {
    let write = (|| -> Result<()> {
        let file = fs::File::create(temp_path).map_err(|e| {
            AppError::with_source(
                ErrorKind::Archive,
                e,
                format!("Crear temporal {}", temp_path.display()),
            )
        })?;
        let mut zip = zip::ZipWriter::new(file);
        let options =
            FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, content) in images {
            zip.start_file(name.clone(), options).map_err(|e| {
                AppError::with_source(
                    ErrorKind::Archive,
                    e,
                    format!("Añadir entrada {name} al CBZ"),
                )
            })?;
            std::io::copy(&mut Cursor::new(content), &mut zip).map_err(|e| {
                AppError::with_source(
                    ErrorKind::Archive,
                    e,
                    format!("Escribir entrada {name} en el CBZ"),
                )
            })?;
        }
        // `finish` cierra el archivo y verifica que la escritura terminó bien.
        zip.finish()
            .map_err(|e| AppError::with_source(ErrorKind::Archive, e, "Finalizar CBZ".to_string()))?;
        Ok(())
    })();

    if let Err(e) = write {
        // Limpieza del temporal; los fallos de limpieza se informan pero no
        // sustituyen al error original.
        if let Err(cleanup) = fs::remove_file(temp_path) {
            if cleanup.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "⚠️  No se pudo eliminar el temporal {}: {}",
                    temp_path.display(),
                    cleanup
                );
            }
        }
        return Err(e);
    }

    let publish = (|| -> Result<()> {
        if final_path.exists() {
            // Solo se llega aquí con --force (la existencia sin --force ya se
            // rechazó antes). El retiro ocurre tras una escritura completa.
            fs::remove_file(final_path).map_err(|e| {
                AppError::with_source(
                    ErrorKind::Archive,
                    e,
                    format!("Retirar {}", final_path.display()),
                )
            })?;
        }
        fs::rename(temp_path, final_path).map_err(|e| {
            AppError::with_source(
                ErrorKind::Archive,
                e,
                format!("Publicar {}", final_path.display()),
            )
        })?;
        Ok(())
    })();

    if publish.is_err() {
        let _ = fs::remove_file(temp_path);
    }
    publish
}
