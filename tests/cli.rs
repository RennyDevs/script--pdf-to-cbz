//! Tests de la interfaz CLI: ejecutan el binario real como proceso para
//! verificar `--help`, `--version`, códigos de salida, argumentos inválidos,
//! configuración contradictoria, salida de resumen, fallo parcial del lote,
//! ausencia de PDFs y opciones de configuración.

mod common;

use common::{build_pdf, run, temp_dir};
use std::fs;

#[test]
fn help_lists_options_and_exits_zero() {
    let dir = temp_dir("cli-help");
    let res = run(&dir, &["--help"]);
    assert_eq!(res.code, Some(0));
    for expected in [
        "--delete-pdf",
        "--keep-pdf",
        "--no-delete-pdf",
        "--force",
        "--invert",
        "--no-invert",
        "--grayscale",
        "--dpi-config",
        "--config",
        "--max-retries",
    ] {
        assert!(res.stdout.contains(expected), "falta {} en --help", expected);
    }
    // La ayuda describe --keep-pdf como obsoleto.
    assert!(res.stdout.to_lowercase().contains("obsoleto"), "stdout: {}", res.stdout);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn version_exits_zero() {
    let dir = temp_dir("cli-version");
    let res = run(&dir, &["--version"]);
    assert_eq!(res.code, Some(0));
    assert!(
        res.stdout.contains(env!("CARGO_PKG_VERSION")),
        "stdout: {}",
        res.stdout
    );
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn invalid_argument_types_exit_nonzero() {
    let dir = temp_dir("cli-badargs");
    // Valor que no parsea al tipo esperado: error de Clap.
    let res = run(&dir, &["--dpi", "no-es-numero"]);
    assert_ne!(res.code, Some(0));
    assert!(!res.stderr.is_empty());

    // Flag inexistente.
    let res = run(&dir, &["--flag-que-no-existe"]);
    assert_ne!(res.code, Some(0));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn invalid_effective_settings_exit_one() {
    let dir = temp_dir("cli-invalid");
    // Valores dentro del tipo pero fuera del rango válido: validate_settings.
    let res = run(&dir, &["--quality", "0"]);
    assert_eq!(res.code, Some(1), "stderr: {}", res.stderr);
    assert!(res.stderr.contains("Configuración inválida"), "stderr: {}", res.stderr);

    let res = run(&dir, &["--workers", "0"]);
    assert_eq!(res.code, Some(1));

    // Sintaxis --clave=valor para negativos.
    let res = run(&dir, &["--brightness=-200"]);
    assert_eq!(res.code, Some(1));
    assert!(res.stderr.contains("Configuración inválida"), "stderr: {}", res.stderr);

    let res = run(&dir, &["--contrast=-1"]);
    assert_eq!(res.code, Some(1));

    let res = run(&dir, &["--invert-threshold=1.5"]);
    assert_eq!(res.code, Some(1));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn contradictory_keep_and_delete_pdf_exit_one() {
    let dir = temp_dir("cli-contradiction");
    let res = run(&dir, &["--keep-pdf", "--delete-pdf"]);
    assert_eq!(res.code, Some(1));
    assert!(res.stderr.contains("contradictoria"), "stderr: {}", res.stderr);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn contradictory_invert_and_no_invert_exit_one() {
    let dir = temp_dir("cli-invert-contradiction");
    // --invert y --no-invert a la vez es contradictorio: no se elige
    // arbitrariamente entre ambos.
    let res = run(&dir, &["--invert", "--no-invert"]);
    assert_eq!(res.code, Some(1));
    assert!(res.stderr.contains("contradictoria"), "stderr: {}", res.stderr);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn contradictory_grayscale_and_no_grayscale_exit_one() {
    let dir = temp_dir("cli-grayscale-contradiction");
    let res = run(&dir, &["--grayscale", "--no-grayscale"]);
    assert_eq!(res.code, Some(1));
    assert!(res.stderr.contains("contradictoria"), "stderr: {}", res.stderr);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn success_summary_and_exit_zero() {
    let dir = temp_dir("cli-summary");
    let pdf = dir.join("unico.pdf");
    fs::write(&pdf, build_pdf(1, None)).unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[pdf.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(res.code, Some(0));
    assert!(res.stdout.contains("✅ 1 convertidos de 1"), "stdout: {}", res.stdout);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn glob_input_converts_only_matching_pdfs() {
    let dir = temp_dir("cli-glob");
    fs::write(dir.join("cap1.pdf"), build_pdf(1, None)).unwrap();
    fs::write(dir.join("cap2.pdf"), build_pdf(1, None)).unwrap();
    fs::write(dir.join("otra.pdf"), build_pdf(1, None)).unwrap();

    let out = dir.join("salida");
    // El patrón se pasa literal (no hay shell intermedio): solo se
    // convierten los PDFs que lo cumplen.
    let res = run(&dir, &["cap*.pdf", out.to_str().unwrap()]);
    assert_eq!(res.code, Some(0), "stderr: {}", res.stderr);
    assert!(res.stdout.contains("2 convertidos de 2"), "stdout: {}", res.stdout);
    assert!(out.join("cap1.cbz").exists());
    assert!(out.join("cap2.cbz").exists());
    assert!(!out.join("otra.cbz").exists());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn no_glob_treats_wildcards_as_literal_path() {
    let dir = temp_dir("cli-noglob");
    fs::write(dir.join("cap[1].pdf"), build_pdf(1, None)).unwrap();

    // Sin --no-glob, `cap[1].pdf` se interpreta como glob: la clase [1]
    // solo casaría "cap1.pdf", que no existe => 0 PDFs y código 0.
    let out1 = dir.join("salida1");
    let res = run(&dir, &["cap[1].pdf", out1.to_str().unwrap()]);
    assert_eq!(res.code, Some(0), "stderr: {}", res.stderr);
    assert!(!out1.join("cap[1].cbz").exists());

    // Con --no-glob se trata como ruta literal y se convierte.
    let out2 = dir.join("salida2");
    let res = run(&dir, &["--no-glob", "cap[1].pdf", out2.to_str().unwrap()]);
    assert_eq!(res.code, Some(0), "stderr: {}", res.stderr);
    assert!(out2.join("cap[1].cbz").exists());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn partial_batch_failure_exit_one_with_report() {
    let dir = temp_dir("cli-partial");
    fs::write(dir.join("bueno.pdf"), build_pdf(1, None)).unwrap();
    fs::write(dir.join("malo.pdf"), b"no es un pdf").unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[dir.to_str().unwrap(), out.to_str().unwrap()]);
    // Contrato verificable: éxito parcial => código no cero y reporte escrito.
    assert_eq!(res.code, Some(1));
    assert!(res.stdout.contains("1 convertidos de 2"), "stdout: {}", res.stdout);
    assert!(out.join("errores.log").exists());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn missing_default_config_is_tolerated() {
    // Sin cbzforge.toml en el directorio de trabajo no debe fallar.
    let dir = temp_dir("cli-noconfig");
    let pdf = dir.join("unico.pdf");
    fs::write(&pdf, build_pdf(1, None)).unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[pdf.to_str().unwrap(), out.to_str().unwrap()]);
    assert_eq!(res.code, Some(0), "stderr: {}", res.stderr);
    assert!(out.join("unico.cbz").exists());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn invalid_toml_config_warns_and_uses_defaults() {
    let dir = temp_dir("cli-badtoml");
    fs::write(
        dir.join("cbzforge.toml"),
        "dpi = \"esto-no-es-un-dpi\"\n",
    )
    .unwrap();
    let pdf = dir.join("unico.pdf");
    fs::write(&pdf, build_pdf(1, None)).unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[pdf.to_str().unwrap(), out.to_str().unwrap()]);
    // El TOML inválido se informa pero no aborta: se continúa con defaults.
    assert_eq!(res.code, Some(0), "stderr: {}", res.stderr);
    assert!(
        res.stderr.contains("No se pudo leer el archivo de configuración"),
        "stderr: {}",
        res.stderr
    );
    assert!(out.join("unico.cbz").exists());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn explicit_config_file_is_applied() {
    let dir = temp_dir("cli-config");
    // DPI 72 => página de 200x200 pt a ~200 px, distinguible del default 200.
    fs::write(dir.join("custom.toml"), "dpi = 72\nworkers = 1\n").unwrap();
    let pdf = dir.join("unico.pdf");
    fs::write(&pdf, build_pdf(1, None)).unwrap();

    let out = dir.join("salida");
    let res = run(&dir, &[
        pdf.to_str().unwrap(),
        out.to_str().unwrap(),
        "--config",
        dir.join("custom.toml").to_str().unwrap(),
    ]);
    assert_eq!(res.code, Some(0), "stderr: {}", res.stderr);

    let file = fs::File::open(out.join("unico.cbz")).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let mut img_bytes = Vec::new();
    std::io::Read::read_to_end(&mut archive.by_index(0).unwrap(), &mut img_bytes).unwrap();
    let img = image::load_from_memory(&img_bytes).unwrap();
    assert!(
        (195..=205).contains(&img.width()),
        "el TOML con dpi=72 no surtió efecto ({} px)",
        img.width()
    );
    fs::remove_dir_all(&dir).ok();
}
