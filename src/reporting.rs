//! Progreso, resumen y reporte de fallos.

use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use std::fs;
use std::path::Path;

/// Crea una barra de progreso global para el conteo de PDFs.
pub fn create_global_bar(total: usize, progress: &MultiProgress) -> ProgressBar {
    let bar = progress.add(ProgressBar::new(total as u64));
    bar.set_style(
        ProgressStyle::default_bar()
            .template("[{elapsed_precise}] {bar:40.green/white} {pos}/{len} PDFs ({msg})")
            .unwrap()
            .progress_chars("#>-"),
    );
    bar
}

/// Escribe el reporte de errores en `errores.log` dentro del directorio de
/// salida. Si no hay errores, no escribe nada.
pub fn write_error_report(output_dir: &Path, errors: &[(std::path::PathBuf, String)]) {
    if errors.is_empty() {
        return;
    }
    let log_path = output_dir.join("errores.log");
    let mut log_content = String::new();
    log_content.push_str("Reporte de errores de conversión CBZForge\n");
    log_content.push_str("==========================================\n\n");
    for (pdf_path, err_msg) in errors {
        log_content.push_str(&format!("Archivo: {}\n", pdf_path.display()));
        log_content.push_str(&format!("Error:  {}\n\n", err_msg));
    }
    if let Err(e) = fs::write(&log_path, log_content) {
        eprintln!("⚠️  No se pudo escribir el reporte de errores: {}", e);
    } else {
        println!(
            "📝 Se escribió el reporte de fallos en {} ({} errores)",
            log_path.display(),
            errors.len()
        );
    }
}

/// Imprime el resumen final de conversiones exitosas.
pub fn print_summary(ok_count: usize, total: usize) {
    println!("✅ {} convertidos de {}", ok_count, total);
}

/// Imprime un aviso de errores de recorrido de directorios.
pub fn print_walk_errors(walk_errors: &[String]) {
    if !walk_errors.is_empty() {
        println!(
            "⚠️  {} errores de recorrido de directorios (ver avisos en stderr)",
            walk_errors.len()
        );
    }
}

/// Imprime el mensaje de ausencia de PDFs.
pub fn print_no_pdfs() {
    println!("No se encontraron archivos PDF para procesar.");
}

/// Imprime la cabecera del lote.
pub fn print_batch_header(total: usize, dpi: u32, quality: u8, workers: usize) {
    println!(
        "Procesando {} PDFs (dpi={}, quality={}, workers={})",
        total, dpi, quality, workers
    );
}
