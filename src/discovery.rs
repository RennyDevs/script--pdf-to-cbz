//! Validación de entrada y enumeración determinista de PDFs.

use crate::error::{AppError, ErrorKind, Result};
use glob::glob;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Enumera los PDFs de forma determinista (orden estable por ruta).
///
/// Acepta la extensión `.pdf` sin distinguir mayúsculas/minúsculas. Los
/// errores de recorrido (permisos, rutas inaccesibles) NO se descartan en
/// silencio: se devuelven como una lista de diagnósticos junto con los PDFs
/// encontrados.
pub fn find_pdfs(path: &Path) -> Result<(Vec<PathBuf>, Vec<String>)> {
    let mut pdfs: Vec<PathBuf> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    let metadata = fs::metadata(path).map_err(|e| {
        AppError::with_source(
            ErrorKind::Io,
            e,
            format!("Entrada no accesible {}", path.display()),
        )
    })?;

    if metadata.is_file() {
        if path
            .extension()
            .map_or(false, |ext| ext.eq_ignore_ascii_case("pdf"))
        {
            pdfs.push(path.to_path_buf());
        } else {
            return Err(AppError::new(
                ErrorKind::Io,
                format!(
                    "El archivo de entrada {} no tiene extensión .pdf",
                    path.display()
                ),
            ));
        }
    } else if metadata.is_dir() {
        for entry in WalkDir::new(path).into_iter() {
            match entry {
                Ok(entry) => {
                    // Comprobar explícitamente el tipo de entrada en vez de
                    // asumir que todo lo recorrible es un archivo.
                    if !entry.file_type().is_file() {
                        continue;
                    }
                    let p = entry.path();
                    if p.extension()
                        .map_or(false, |ext| ext.eq_ignore_ascii_case("pdf"))
                    {
                        pdfs.push(p.to_path_buf());
                    }
                }
                // El Display de walkdir::Error ya incluye la ruta afectada.
                Err(e) => errors.push(format!("Error de recorrido: {e}")),
            }
        }
    } else {
        return Err(AppError::new(
            ErrorKind::Io,
            format!("La entrada {} no es un archivo ni un directorio", path.display()),
        ));
    }

    pdfs.sort();
    Ok((pdfs, errors))
}

/// Enumera los PDFs que cumple un patrón glob de shell (`*`, `?`, `[...]`,
/// `**`), con la misma semántica que la expansión de patrones de un shell:
/// los comodines no cruzan el separador de ruta, el patrón se evalúa
/// componente a componente y `**` (como componente completo) recorre de
/// forma recursiva.
///
/// Cada coincidencia se clasifica así:
///
/// - archivo con extensión `.pdf` (sin distinguir mayúsculas): se incluye;
/// - directorio: se recursa dentro con [`find_pdfs`];
/// - cualquier otro archivo: se ignora.
///
/// Un patrón sintácticamente inválido (p. ej. un `[` sin cerrar) es un
/// error de configuración. Los errores de lectura durante la expansión (y
/// los de recorrido de los directorios casados) se devuelven como
/// diagnósticos, igual que en [`find_pdfs`]. El resultado se ordena de
/// forma determinista y sin duplicados.
pub fn find_pdfs_glob(pattern: &str) -> Result<(Vec<PathBuf>, Vec<String>)> {
    let mut pdfs: Vec<PathBuf> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    let paths = glob(pattern).map_err(|e| {
        AppError::new(
            ErrorKind::Config,
            format!("Patrón de búsqueda inválido '{pattern}': {e}"),
        )
    })?;

    for entry in paths {
        match entry {
            Ok(path) => {
                if path.is_dir() {
                    match find_pdfs(&path) {
                        Ok((found, dir_errors)) => {
                            pdfs.extend(found);
                            errors.extend(dir_errors);
                        }
                        Err(e) => errors.push(e.to_string()),
                    }
                } else if path
                    .extension()
                    .map_or(false, |ext| ext.eq_ignore_ascii_case("pdf"))
                {
                    pdfs.push(path);
                }
            }
            Err(e) => errors.push(format!("Error de expansión del patrón: {e}")),
        }
    }

    pdfs.sort();
    pdfs.dedup();
    Ok((pdfs, errors))
}

/// Verifica que un archivo tenga los magic bytes de PDF (`%PDF`).
///
/// Es solo una validación temprana de entrada: NO constituye una validación
/// completa del formato PDF (la estructura se comprueba al abrir el archivo
/// con Hayro).
///
/// Devuelve `Ok(())` si parece un PDF válido, o un `Err` con un mensaje
/// claro si no lo es.
pub fn validate_pdf_magic(path: &Path) -> Result<()> {
    let data = match fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            return Err(AppError::with_source(
                ErrorKind::Io,
                e,
                format!("No se puede leer {}", path.display()),
            ))
        }
    };
    if data.len() < 5 || !data.starts_with(b"%PDF") {
        return Err(AppError::new(
            ErrorKind::Pdf,
            format!(
                "{} no es un archivo PDF válido (faltan los magic bytes '%PDF')",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Detecta colisiones de nombres de salida ANTES de procesar: dos PDFs que
/// generarían el mismo archivo CBZ, incluyendo colisiones que solo se
/// aprecian ignorando mayúsculas/minúsculas (sistemas de archivos que no
/// distinguen el caso). Aborta el lote con un diagnóstico que enumera las
/// entradas en conflicto.
pub fn detect_output_collisions(pdfs: &[PathBuf]) -> Result<()> {
    let mut groups: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for pdf in pdfs {
        let stem = pdf
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .ok_or_else(|| {
                AppError::new(
                    ErrorKind::Io,
                    format!("Obtener nombre de archivo para {}", pdf.display()),
                )
            })?;
        groups.entry(stem).or_default().push(pdf.clone());
    }

    let mut conflicts: Vec<&Vec<PathBuf>> = groups
        .values()
        .filter(|group| group.len() > 1)
        .collect();
    if conflicts.is_empty() {
        return Ok(());
    }
    // Orden determinista del diagnóstico.
    conflicts.sort_by_key(|group| group.first().map(|p| p.display().to_string()));

    let mut msg = String::from(
        "Colisiones de nombres de salida detectadas (varios PDFs producirían el mismo CBZ):",
    );
    for group in conflicts {
        msg.push_str("\n  Mismo CBZ de salida para:\n");
        for p in group {
            msg.push_str(&format!("    - {}\n", p.display()));
        }
    }
    Err(AppError::new(ErrorKind::Collision, msg))
}
