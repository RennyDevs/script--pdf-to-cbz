//! Codificación y escritura CBZ.
//!
//! El CBZ se escribe de forma atómica con [`CbzArchiveWriter`]: las entradas
//! se añaden a un archivo temporal (idealmente conforme llegan del pipeline
//! de renderizado, sin acumular el documento entero en memoria) y solo se
//! publica con `rename` cuando la escritura terminó sin error.

use crate::error::{AppError, ErrorKind, Result};
use std::fs;
use std::io::Write;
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

/// Escritor incremental de un CBZ atómico.
///
/// Ciclo de vida:
///
/// 1. [`CbzArchiveWriter::create`] crea el archivo temporal y el `ZipWriter`.
/// 2. [`CbzArchiveWriter::add_entry`] añade entradas en el orden en que se
///    llame (el pipeline de streaming las entrega en el orden de páginas
///    original).
/// 3. [`CbzArchiveWriter::finish`] cierra el ZIP correctamente, retira el
///    destino si existe (caso `--force`) y renombra el temporal al nombre
///    final. Solo publica si la escritura terminó bien.
///
/// El `Drop` garantiza que ningún camino (error de entrada o de publicación,
/// PDF sin páginas, pánico) deje el archivo temporal atrás: el temporal solo
/// sobrevive hasta que `finish` lo publica con éxito.
pub struct CbzArchiveWriter {
    temp_path: PathBuf,
    zip: Option<zip::ZipWriter<fs::File>>,
    options: FileOptions,
    /// `true` cuando el temporal ya se publicó con `rename`: el `Drop` no
    /// debe borrar nada.
    published: bool,
}

impl CbzArchiveWriter {
    /// Crea el archivo temporal y el escritor ZIP asociado.
    pub fn create(temp_path: &Path) -> Result<Self> {
        let file = fs::File::create(temp_path).map_err(|e| {
            AppError::with_source(
                ErrorKind::Archive,
                e,
                format!("Crear temporal {}", temp_path.display()),
            )
        })?;
        Ok(Self {
            temp_path: temp_path.to_path_buf(),
            zip: Some(zip::ZipWriter::new(file)),
            options: FileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            published: false,
        })
    }

    /// Añade una entrada al CBZ temporal con los bytes dados.
    ///
    /// Los JPEG ya vienen comprimidos; el método `Deflated` del ZIP se
    /// mantiene tal cual (no cambiar formato ni compresión sin medición y
    /// decisión de compatibilidad con lectores).
    pub fn add_entry(&mut self, name: &str, data: &[u8]) -> Result<()> {
        let zip = self.zip.as_mut().expect("el escritor no ha finalizado");
        zip.start_file(name, self.options).map_err(|e| {
            AppError::with_source(
                ErrorKind::Archive,
                e,
                format!("Añadir entrada {name} al CBZ"),
            )
        })?;
        zip.write_all(data).map_err(|e| {
            AppError::with_source(
                ErrorKind::Archive,
                e,
                format!("Escribir entrada {name} en el CBZ"),
            )
        })
    }

    /// Finaliza el ZIP y lo publica en `final_path` de forma atómica.
    ///
    /// Si el destino ya existe se retira primero (solo se llega aquí con
    /// `--force`, la existencia sin `--force` se rechaza antes). Si algo
    /// falla, el `Drop` elimina el temporal y el error se propaga sin
    /// publicar nada: el destino nunca queda truncado ni parcial.
    pub fn finish(mut self, final_path: &Path) -> Result<()> {
        let result = (|| -> Result<()> {
            // `finish` cierra el archivo y verifica que la escritura terminó bien.
            let mut zip = self
                .zip
                .take()
                .expect("el escritor no ha finalizado antes");
            zip.finish().map_err(|e| {
                AppError::with_source(ErrorKind::Archive, e, "Finalizar CBZ".to_string())
            })?;
            if final_path.exists() {
                // Solo se llega aquí con --force (la existencia sin --force ya
                // se rechazó antes). El retiro ocurre tras una escritura completa.
                fs::remove_file(final_path).map_err(|e| {
                    AppError::with_source(
                        ErrorKind::Archive,
                        e,
                        format!("Retirar {}", final_path.display()),
                    )
                })?;
            }
            fs::rename(&self.temp_path, final_path).map_err(|e| {
                AppError::with_source(
                    ErrorKind::Archive,
                    e,
                    format!("Publicar {}", final_path.display()),
                )
            })?;
            Ok(())
        })();

        if result.is_ok() {
            self.published = true;
        }
        result
    }

    fn cleanup_file(path: &Path) {
        if let Err(cleanup) = fs::remove_file(path) {
            if cleanup.kind() != std::io::ErrorKind::NotFound {
                eprintln!("⚠️  No se pudo eliminar el temporal {}: {}", path.display(), cleanup);
            }
        }
    }
}

impl Drop for CbzArchiveWriter {
    /// Elimina el archivo temporal si no se publicó. Los fallos de limpieza
    /// se informan pero no sustituyen al error original.
    fn drop(&mut self) {
        if !self.published {
            Self::cleanup_file(&self.temp_path);
        }
    }
}
