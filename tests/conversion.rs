//! Tests de integración del flujo completo PDF -> CBZ.
//!
//! Los fixtures PDF se generan en tiempo de ejecución (`common::build_pdf`):
//! son pequeños, deterministas y redistribuibles. Aquí se valida la conversión
//! real: nombres y orden de páginas, contenido JPEG decodificable, `--force`,
//! PDFs inválidos, fallo parcial, política de conservación/borrado del
//! original, colisiones y configuración de DPI por archivo.

mod common;

use common::{build_pdf, run, temp_dir};
use std::fs;
use std::io::Read;
use std::path::Path;

/// Abre el CBZ como ZIP y devuelve sus entradas (nombre, contenido).
fn read_cbz_entries(cbz: &Path) -> Vec<(String, Vec<u8>)> {
    let file = fs::File::open(cbz).expect("abrir el CBZ generado");
    let mut archive = zip::ZipArchive::new(file).expect("el CBZ es un ZIP válido");
    let mut entries = Vec::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).expect("entrada legible");
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).expect("leer entrada");
        entries.push((f.name().to_string(), buf));
    }
    entries
}

/// Comprueba que los bytes de una entrada son una imagen JPEG decodificable.
fn assert_jpeg(bytes: &[u8]) -> image::DynamicImage {
    image::load_from_memory(bytes).expect("la entrada es una imagen JPEG válida")
}

#[test]
fn single_page_pdf_converts_to_cbz_with_valid_jpeg() {
    let dir = temp_dir("single");
    let pdf = dir.join("unico.pdf");
    fs::write(&pdf, build_pdf(1, None)).unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[pdf.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(res.code, Some(0), "stdout: {}", res.stdout);
    assert!(res.stdout.contains("1 convertidos de 1"), "stdout: {}", res.stdout);
    assert!(res.stdout.contains("Comprimido"), "stdout: {}", res.stdout);

    let cbz = out.join("unico.cbz");
    assert!(cbz.exists(), "el CBZ final existe");
    let entries = read_cbz_entries(&cbz);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, "page-001.jpg");
    let img = assert_jpeg(&entries[0].1);
    assert!(img.width() > 0 && img.height() > 0);

    // El PDF original se conserva por defecto.
    assert!(pdf.exists(), "el PDF original se preserva");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn multi_page_pdf_preserves_page_names_and_order() {
    let dir = temp_dir("multi");
    let pdf = dir.join("varias.pdf");
    fs::write(&pdf, build_pdf(3, Some((128, 128, 128)))).unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[pdf.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(res.code, Some(0), "stdout: {}", res.stdout);

    let cbz = out.join("varias.cbz");
    let entries = read_cbz_entries(&cbz);
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, vec!["page-001.jpg", "page-002.jpg", "page-003.jpg"]);
    for (_, bytes) in &entries {
        assert_jpeg(bytes);
    }
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn existing_destination_requires_force() {
    let dir = temp_dir("force");
    let pdf = dir.join("libro.pdf");
    fs::write(&pdf, build_pdf(1, None)).unwrap();
    let out = dir.join("salida");
    fs::create_dir_all(&out).unwrap();

    // Primera conversión.
    let res = run(&dir, &[pdf.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(res.code, Some(0));
    let cbz = out.join("libro.cbz");

    // Destino ya existente sin --force: se omite (no es error) y no se toca.
    fs::write(&cbz, b"basura").unwrap();
    let res = run(&dir, &[pdf.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(res.code, Some(0), "omitir no es un error: {}", res.stderr);
    assert!(res.stderr.contains("ya existe"), "stderr: {}", res.stderr);
    assert_eq!(fs::read(&cbz).unwrap(), b"basura", "el CBZ no se modifica");

    // Con --force se sobrescribe y el resultado vuelve a ser un ZIP válido.
    let res = run(&dir, &[pdf.to_str().unwrap(), out.to_str().unwrap(), "--force"]);
    assert_eq!(res.code, Some(0));
    let entries = read_cbz_entries(&cbz);
    assert_eq!(entries.len(), 1);
    assert_jpeg(&entries[0].1);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn invalid_pdf_fails_without_touching_original() {
    let dir = temp_dir("invalid");
    let pdf = dir.join("malo.pdf");
    fs::write(&pdf, b"esto no es un PDF para nada").unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[pdf.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(res.code, Some(1), "fallo de conversión => exit 1");
    assert!(
        res.stderr.contains("magic bytes") || res.stderr.contains("PDF"),
        "stderr: {}",
        res.stderr
    );
    assert!(!out.join("malo.cbz").exists(), "no se publica CBZ alguno");
    assert!(pdf.exists(), "el original se preserva ante el fallo");

    // Reporte de errores en errores.log.
    let log = fs::read_to_string(out.join("errores.log")).expect("errores.log existe");
    assert!(log.contains("malo.pdf"), "log: {}", log);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn truncated_pdf_fails_and_reports_retries() {
    let dir = temp_dir("truncated");
    let pdf = dir.join("roto.pdf");
    // Pasa la comprobación de magic bytes pero no es un PDF parseable.
    fs::write(&pdf, b"%PDF-1.4\nestructura rotita que no parsea").unwrap();

    let out = dir.join("salida");

    // Con reintentos, cada intento fallido se informa.
    let res = run(&dir, &[pdf.to_str().unwrap(), out.to_str().unwrap(), "--max-retries", "1"]);
    assert_eq!(res.code, Some(1));
    assert!(res.stderr.contains("reintentando"), "stderr: {}", res.stderr);
    assert!(!out.join("roto.cbz").exists());
    assert!(pdf.exists(), "el original se preserva");

    // Con --max-retries 0 hay un único intento y ningún mensaje de reintento.
    let out2 = dir.join("salida2");
    let res = run(&dir, &[pdf.to_str().unwrap(), out2.to_str().unwrap(), "--max-retries", "0"]);
    assert_eq!(res.code, Some(1));
    assert!(!res.stderr.contains("reintentando"), "stderr: {}", res.stderr);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn partial_failure_keeps_good_output_and_reports_error() {
    let dir = temp_dir("partial");
    let bueno = dir.join("bueno.pdf");
    let malo = dir.join("malo.pdf");
    fs::write(&bueno, build_pdf(2, None)).unwrap();
    fs::write(&malo, b"basura que no es pdf").unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[dir.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(res.code, Some(1), "fallo parcial => exit 1");
    assert!(res.stdout.contains("1 convertidos de 2"), "stdout: {}", res.stdout);

    // El bueno se convierte íntegro; el malo no deja rastro como CBZ.
    let entries = read_cbz_entries(&out.join("bueno.cbz"));
    assert_eq!(entries.len(), 2);
    assert!(!out.join("malo.cbz").exists());

    // Los originales se conservan (política por defecto).
    assert!(bueno.exists() && malo.exists());

    // El reporte lista solo el archivo fallido.
    let log = fs::read_to_string(out.join("errores.log")).unwrap();
    assert!(log.contains("malo.pdf"));
    assert!(!log.contains("bueno.pdf"));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn delete_pdf_removes_original_only_after_success() {
    let dir = temp_dir("delete");
    let pdf = dir.join("unico.pdf");
    fs::write(&pdf, build_pdf(1, None)).unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[pdf.to_str().unwrap(), out.to_str().unwrap(), "--delete-pdf"]);
    assert_eq!(res.code, Some(0), "stdout: {}", res.stdout);
    assert!(out.join("unico.cbz").exists());
    assert!(!pdf.exists(), "el original se elimina solo con --delete-pdf");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn keep_pdf_flag_is_obsolete_noop() {
    let dir = temp_dir("keep");
    let pdf = dir.join("unico.pdf");
    fs::write(&pdf, build_pdf(1, None)).unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[pdf.to_str().unwrap(), out.to_str().unwrap(), "--keep-pdf"]);
    assert_eq!(res.code, Some(0), "stdout: {}", res.stdout);
    assert!(out.join("unico.cbz").exists());
    assert!(pdf.exists(), "--keep-pdf es un no-op obsoleto: se conserva");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn name_collisions_abort_the_batch() {
    let dir = temp_dir("collision");
    fs::create_dir_all(dir.join("a")).unwrap();
    fs::create_dir_all(dir.join("b")).unwrap();
    // Colisión por mayúsculas/minúsculas: mismo CBZ de salida.
    fs::write(dir.join("a").join("libro.pdf"), build_pdf(1, None)).unwrap();
    fs::write(dir.join("b").join("LIBRO.pdf"), build_pdf(1, None)).unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[dir.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(res.code, Some(1), "colisión aborta el lote");
    assert!(res.stderr.contains("Colisiones"), "stderr: {}", res.stderr);
    assert!(!out.join("libro.cbz").exists(), "ningún worker escribe el destino");
    assert!(dir.join("a").join("libro.pdf").exists());
    assert!(dir.join("b").join("LIBRO.pdf").exists());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn empty_directory_reports_no_pdfs_and_succeeds() {
    let dir = temp_dir("empty");
    let out = dir.join("salida");
    let res = run(&dir, &[dir.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(res.code, Some(0), "sin PDFs no es un error: {}", res.stderr);
    assert!(
        res.stdout.contains("No se encontraron archivos PDF"),
        "stdout: {}",
        res.stdout
    );
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn per_file_dpi_config_changes_render_size() {
    let dir = temp_dir("dpi-config");
    let pdf = dir.join("unico.pdf");
    fs::write(&pdf, build_pdf(1, None)).unwrap();

    let dpi_cfg = dir.join("dpi.txt");
    fs::write(&dpi_cfg, "unico.pdf=72\n").unwrap();

    // Con DPI 72 una página de 200x200 pt se renderiza a ~200 px.
    let out = dir.join("salida72");
    let res = run(&dir, &[
        pdf.to_str().unwrap(),
        out.to_str().unwrap(),
        "--dpi-config",
        dpi_cfg.to_str().unwrap(),
    ]);
    assert_eq!(res.code, Some(0), "stdout: {}", res.stdout);
    let entries = read_cbz_entries(&out.join("unico.cbz"));
    let img = assert_jpeg(&entries[0].1);
    assert!(
        (195..=205).contains(&img.width()),
        "esperado ~200 px con 72 dpi, obtenido {}",
        img.width()
    );

    // Sin configuración por archivo, el DPI efectivo es 200 (~556 px).
    let out2 = dir.join("salida200");
    let res = run(&dir, &[pdf.to_str().unwrap(), out2.to_str().unwrap()]);
    assert_eq!(res.code, Some(0));
    let entries = read_cbz_entries(&out2.join("unico.cbz"));
    let img = assert_jpeg(&entries[0].1);
    assert!(
        (500..=620).contains(&img.width()),
        "esperado ~556 px con 200 dpi, obtenido {}",
        img.width()
    );
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn invalid_dpi_config_warns_and_continues_with_defaults() {
    let dir = temp_dir("dpi-invalid");
    let pdf = dir.join("unico.pdf");
    fs::write(&pdf, build_pdf(1, None)).unwrap();

    let dpi_cfg = dir.join("dpi.txt");
    fs::write(&dpi_cfg, "unico.pdf=0\n").unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[
        pdf.to_str().unwrap(),
        out.to_str().unwrap(),
        "--dpi-config",
        dpi_cfg.to_str().unwrap(),
    ]);
    // Comportamiento actual: el error se informa por stderr y la conversión
    // continúa con el DPI por defecto.
    assert_eq!(res.code, Some(0), "stderr: {}", res.stderr);
    assert!(
        res.stderr.contains("configuración de DPI"),
        "stderr: {}",
        res.stderr
    );
    assert!(out.join("unico.cbz").exists());
    fs::remove_dir_all(&dir).ok();
}
