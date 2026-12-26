//! CBZForge: biblioteca interna para convertir PDF a CBZ.
//!
//! `src/main.rs` es un adaptador fino de CLI sobre esta biblioteca.
//! La biblioteca permite probar configuración, filtros y conversión sin
//! depender de la ejecución del binario.

pub mod cli;
pub mod config;
pub mod conversion;
pub mod discovery;
pub mod error;
pub mod image;
pub mod reporting;

// Re-exports de uso frecuente desde main.rs y tests.
pub use cli::Args;
pub use config::{
    Config, EffectiveSettings, load_config, parse_dpi_config, resolve_settings, validate_settings,
};
pub use conversion::{
    archive::{temp_cbz_path, write_cbz_atomic},
    pdf::render_pdf_to_images,
    pipeline::pdf_to_cbz,
};
pub use discovery::{detect_output_collisions, find_pdfs, validate_pdf_magic};
pub use image::filters::{
    adjust_brightness_contrast_gamma, average_luminance, binarize, invert_colors_preserving_range,
    meets_threshold, to_grayscale,
};
pub use reporting::{
    create_global_bar, print_batch_header, print_no_pdfs, print_summary, print_walk_errors,
    write_error_report,
};

use anyhow::Result;
use indicatif::MultiProgress;
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use rayon::ThreadPoolBuilder;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

/// Punto de entrada de la aplicación. Encapsula toda la lógica de negocio
/// que antes vivía en `main()`. Devuelve el código de salida que `main.rs`
/// debe usar.
pub fn run(args: &Args) -> Result<i32> {
    // --- Cargar configuración desde cbzforge.toml ---
    let config = match load_config(&args.config) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("⚠️  No se pudo leer el archivo de configuración: {e}");
            None
        }
    };

    // Resolución de valores efectivos: CLI > config TOML > valor por defecto.
    let settings = resolve_settings(args, config.as_ref());

    // Política destructiva: los PDFs se conservan por defecto; la eliminación
    // requiere permiso explícito (--delete-pdf). keep-pdf es obsoleto (no-op),
    // pero combinarlo con delete-pdf es una contradicción que debe fallar.
    if settings.keep_pdf && settings.delete_pdf {
        eprintln!(
            "❌ Configuración contradictoria: keep-pdf y delete-pdf no pueden combinarse."
        );
        return Ok(1);
    }

    // validar todos los valores efectivos (CLI > TOML > defaults) antes
    // de crear directorios o procesar archivos. Un valor inválido termina con
    // código de salida no cero y un mensaje claro.
    if let Err(e) = validate_settings(
        settings.dpi,
        settings.quality,
        settings.workers,
        settings.brightness,
        settings.contrast,
        settings.gamma,
        settings.invert_threshold,
        &settings.invert_pages,
    ) {
        eprintln!("❌ Configuración inválida: {e}");
        return Ok(1);
    }

    let input_path = args
        .input
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap());
    let output_dir = args
        .output
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap());

    if let Err(e) = fs::create_dir_all(&output_dir) {
        eprintln!("❌ No se pudo crear el directorio de salida: {e}");
        return Ok(1);
    }

    // errores de recorrido y lectura explícitos, extensión .pdf sin
    // distinguir mayúsculas/minúsculas y orden determinista.
    let (pdfs, walk_errors) = match find_pdfs(&input_path) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("❌ {e}");
            return Ok(1);
        }
    };

    for err in &walk_errors {
        eprintln!("⚠️  {err}");
    }

    let total = pdfs.len();

    if pdfs.is_empty() {
        print_no_pdfs();
        return Ok(0);
    }

    // detectar colisiones de nombres de salida antes de procesar nada.
    if let Err(e) = detect_output_collisions(&pdfs) {
        eprintln!("❌ {e}");
        return Ok(1);
    }

    print_batch_header(total, settings.dpi, settings.quality, settings.workers);

    // barra de progreso global (PDFs completados).
    let progress = MultiProgress::new();
    let global_bar = create_global_bar(total, &progress);

    let invert_pages_set: HashSet<usize> = settings.invert_pages.iter().copied().collect();

    // Leer configuración de DPI por archivo si se proporciona.
    let dpi_config = match args.dpi_config.as_ref() {
        Some(p) => match parse_dpi_config(p.as_path()) {
            Ok(map) => Some(map),
            Err(e) => {
                eprintln!("⚠️  No se pudo leer el archivo de configuración de DPI: {e}");
                None
            }
        },
        None => None,
    };

    // Conservar las rutas para el procesamiento secuencial de resultados.
    let pdf_paths: Vec<PathBuf> = pdfs.clone();

    // `had_errors` es verdadero si al menos una conversión falló o hubo
    // errores de recorrido; en ese caso el proceso termina con código no cero.
    let had_errors = ThreadPoolBuilder::new()
        .num_threads(settings.workers)
        .build()
        .unwrap()
        .install(|| {
            let results: Vec<Result<bool, String>> = pdfs
                .into_par_iter()
                .map(|pdf| {
                    // --- Validación temprana de magic bytes %PDF ---
                    if let Err(e) = validate_pdf_magic(&pdf) {
                        let msg = e.to_string();
                        progress.suspend(|| eprintln!("❌ {}", msg));
                        return Err(msg);
                    }

                    let dpi_override = dpi_config.as_ref().and_then(|map| {
                        pdf.file_name()
                            .and_then(|n| n.to_str())
                            .and_then(|name| map.get(name).copied())
                    });
                    match pdf_to_cbz(
                        &pdf,
                        &output_dir,
                        settings.dpi,
                        settings.quality,
                        args.force,
                        settings.delete_pdf,
                        settings.invert,
                        &invert_pages_set,
                        settings.invert_threshold,
                        settings.grayscale,
                        settings.threshold,
                        settings.brightness,
                        settings.contrast,
                        settings.gamma,
                        dpi_override,
                        settings.workers,
                        settings.max_retries,
                        &progress,
                    ) {
                        Ok(success) => Ok(success),
                        Err(error) => {
                            progress.suspend(|| {
                                eprintln!("❌ Error procesando {}: {:#}", pdf.display(), error)
                            });
                            Err(error.to_string())
                        }
                    }
                })
                .collect();

            // Procesar resultados de forma secuencial para contar éxitos y
            // colectar errores.
            let mut ok_count = 0;
            let mut errors: Vec<(PathBuf, String)> = Vec::new();
            for (pdf, res) in pdf_paths.iter().zip(results.iter()) {
                match res {
                    Ok(true) => ok_count += 1,
                    Ok(false) => {} // ya existe o sin imágenes, no es error
                    Err(msg) => errors.push((pdf.clone(), msg.clone())),
                }
                global_bar.inc(1);
            }

            global_bar.finish_and_clear();
            print_summary(ok_count, total);
            print_walk_errors(&walk_errors);

            // --- Escribir reporte de errores (errores.log) ---
            write_error_report(&output_dir, &errors);

            // Código de salida no cero si el lote tuvo errores de conversión
            // o de recorrido.
            !errors.is_empty() || !walk_errors.is_empty()
        });

    if had_errors {
        Ok(1)
    } else {
        Ok(0)
    }
}

/// Mapea el resultado de `run()` a un código de salida del proceso.
pub fn exit_code(result: Result<i32>) -> i32 {
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("❌ Error inesperado: {e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    // ------------------------------------------------------------------
    // Tests de colisiones de salida
    // ------------------------------------------------------------------

    #[test]
    fn collisions_detected_when_same_stem() {
        let pdfs = vec![
            PathBuf::from("/a/libro.pdf"),
            PathBuf::from("/b/sub/libro.pdf"),
        ];
        assert!(detect_output_collisions(&pdfs).is_err());
    }

    #[test]
    fn collisions_detected_ignoring_case() {
        let pdfs = vec![PathBuf::from("/a/libro.pdf"), PathBuf::from("/b/LIBRO.pdf")];
        assert!(detect_output_collisions(&pdfs).is_err());
    }

    #[test]
    fn no_collisions_with_distinct_names() {
        let pdfs = vec![
            PathBuf::from("/a/libro1.pdf"),
            PathBuf::from("/b/libro2.PDF"),
        ];
        assert!(detect_output_collisions(&pdfs).is_ok());
    }

    // ------------------------------------------------------------------
    // Tests de validación de configuración
    // ------------------------------------------------------------------

    fn valid_settings() -> (u32, u8, usize, f32, f32, f32, f32, Vec<usize>) {
        (200, 90, 4, 0.0, 1.0, 1.0, 0.0, vec![])
    }

    #[test]
    fn defaults_pass_validation() {
        let (dpi, q, w, b, c, g, t, p) = valid_settings();
        assert!(validate_settings(dpi, q, w, b, c, g, t, &p).is_ok());
    }

    #[test]
    fn zero_dpi_rejected() {
        let (_dpi, q, w, b, c, g, t, p) = valid_settings();
        assert!(validate_settings(0, q, w, b, c, g, t, &p).is_err());
    }

    #[test]
    fn quality_out_of_range_rejected() {
        for bad in [0u8, 101, 255] {
            let (dpi, _, w, b, c, g, t, p) = valid_settings();
            assert!(validate_settings(dpi, bad, w, b, c, g, t, &p).is_err(), "quality={bad}");
        }
        let (dpi, _, w, b, c, g, t, p) = valid_settings();
        assert!(validate_settings(dpi, 1, w, b, c, g, t, &p).is_ok());
        assert!(validate_settings(dpi, 100, w, b, c, g, t, &p).is_ok());
    }

    #[test]
    fn zero_workers_rejected() {
        let (dpi, q, _, b, c, g, t, p) = valid_settings();
        assert!(validate_settings(dpi, q, 0, b, c, g, t, &p).is_err());
    }

    #[test]
    fn brightness_bounds_rejected() {
        let (dpi, q, w, _, c, g, t, p) = valid_settings();
        assert!(validate_settings(dpi, q, w, -100.0, c, g, t, &p).is_ok());
        assert!(validate_settings(dpi, q, w, 100.0, c, g, t, &p).is_ok());
        assert!(validate_settings(dpi, q, w, -100.1, c, g, t, &p).is_err());
        assert!(validate_settings(dpi, q, w, 100.1, c, g, t, &p).is_err());
        assert!(validate_settings(dpi, q, w, f32::NAN, c, g, t, &p).is_err());
    }

    #[test]
    fn contrast_and_gamma_must_be_positive() {
        let (dpi, q, w, b, _, g, t, p) = valid_settings();
        assert!(validate_settings(dpi, q, w, b, 0.0, g, t, &p).is_err());
        assert!(validate_settings(dpi, q, w, b, -1.0, g, t, &p).is_err());
        assert!(validate_settings(dpi, q, w, b, f32::NAN, g, t, &p).is_err());
        assert!(validate_settings(dpi, q, w, b, 1.0, 0.0, t, &p).is_err());
        assert!(validate_settings(dpi, q, w, b, 1.0, -0.5, t, &p).is_err());
        assert!(validate_settings(dpi, q, w, b, 1.0, f32::NAN, t, &p).is_err());
    }

    #[test]
    fn invert_threshold_bounds_rejected() {
        let (dpi, q, w, b, c, g, _, p) = valid_settings();
        assert!(validate_settings(dpi, q, w, b, c, g, 0.0, &p).is_ok());
        assert!(validate_settings(dpi, q, w, b, c, g, 1.0, &p).is_ok());
        assert!(validate_settings(dpi, q, w, b, c, g, -0.1, &p).is_err());
        assert!(validate_settings(dpi, q, w, b, c, g, 1.1, &p).is_err());
        assert!(validate_settings(dpi, q, w, b, c, g, f32::NAN, &p).is_err());
    }

    #[test]
    fn invert_pages_are_one_indexed() {
        let (dpi, q, w, b, c, g, t, _) = valid_settings();
        assert!(validate_settings(dpi, q, w, b, c, g, t, &[1, 3, 5]).is_ok());
        assert!(validate_settings(dpi, q, w, b, c, g, t, &[0]).is_err());
    }

    // ------------------------------------------------------------------
    // Tests de las funciones puras de imagen
    // ------------------------------------------------------------------

    #[test]
    fn grayscale_maps_channels_to_weighted_luminance() {
        // 0.299*100 + 0.587*150 + 0.114*200 = 140.75 -> trunca a 140
        let mut rgb = vec![100, 150, 200];
        to_grayscale(&mut rgb);
        assert_eq!(rgb, vec![140, 140, 140]);
    }

    #[test]
    fn grayscale_preserves_extremes_and_stays_in_channel_range() {
        let mut white = vec![255, 255, 255];
        to_grayscale(&mut white);
        assert_eq!(white, vec![255, 255, 255]);

        let mut black = vec![0, 0, 0];
        to_grayscale(&mut black);
        assert_eq!(black, vec![0, 0, 0]);

        // El gris resultante queda entre el canal mínimo y máximo, y los
        // tres canales quedan iguales.
        let mut rgb = vec![10, 200, 50];
        to_grayscale(&mut rgb);
        assert_eq!(rgb[0], rgb[1]);
        assert_eq!(rgb[1], rgb[2]);
        assert!((10..=200).contains(&(rgb[0] as i32)));
    }

    #[test]
    fn adjust_identity_for_neutral_values() {
        // brillo 0, contraste 1 y gamma 1 no deben alterar ningún valor.
        // La función cortocircuita en este caso para que el contrato sea
        // exacto en todas las plataformas (sin deriva de redondeo f32).
        let mut rgb: Vec<u8> = (0..=255u8).flat_map(|v| [v, v, v]).collect();
        let original = rgb.clone();
        adjust_brightness_contrast_gamma(&mut rgb, 0.0, 1.0, 1.0);
        assert_eq!(rgb, original);
    }

    #[test]
    fn adjust_brightness_saturates_at_extremes() {
        let mut up = vec![10, 128, 250];
        adjust_brightness_contrast_gamma(&mut up, 100.0, 1.0, 1.0);
        assert_eq!(up, vec![255, 255, 255]);

        let mut down = vec![10, 128, 250];
        adjust_brightness_contrast_gamma(&mut down, -100.0, 1.0, 1.0);
        assert_eq!(down, vec![0, 0, 0]);
    }

    #[test]
    fn adjust_contrast_zero_flattens_to_midpoint() {
        // contraste 0 colapsa toda la imagen al punto medio (0.5 * 255 = 127).
        let mut rgb = vec![0, 128, 255];
        adjust_brightness_contrast_gamma(&mut rgb, 0.0, 0.0, 1.0);
        assert_eq!(rgb, vec![127, 127, 127]);
    }

    #[test]
    fn adjust_gamma_direction_on_midtones() {
        // gamma > 1 aclara medios tonos; gamma < 1 los oscurece.
        let mut lighter = vec![128, 128, 128];
        adjust_brightness_contrast_gamma(&mut lighter, 0.0, 1.0, 2.0);
        assert_eq!(lighter[0], 180);

        let mut darker = vec![128, 128, 128];
        adjust_brightness_contrast_gamma(&mut darker, 0.0, 1.0, 0.5);
        assert_eq!(darker[0], 64);
    }

    #[test]
    fn binarize_threshold_edges() {
        // Luminancia justo debajo, igual y encima del umbral (128).
        let mut below = vec![127, 127, 127];
        binarize(&mut below, 128);
        assert_eq!(below, vec![0, 0, 0]);

        let mut equal = vec![128, 128, 128];
        binarize(&mut equal, 128);
        assert_eq!(equal, vec![255, 255, 255]); // >= umbral => blanco

        let mut above = vec![129, 129, 129];
        binarize(&mut above, 128);
        assert_eq!(above, vec![255, 255, 255]);
    }

    #[test]
    fn binarize_extreme_thresholds() {
        let mut px = vec![0, 0, 0];
        binarize(&mut px, 0);
        assert_eq!(px, vec![255, 255, 255]); // umbral 0 => todo blanco

        px = vec![254, 254, 254];
        binarize(&mut px, 255);
        assert_eq!(px, vec![0, 0, 0]);

        px = vec![255, 255, 255];
        binarize(&mut px, 255);
        assert_eq!(px, vec![255, 255, 255]);
    }

    #[test]
    fn average_luminance_endpoints_and_empty() {
        let white = vec![255, 255, 255];
        assert!((average_luminance(&white) - 1.0).abs() < 1e-6);

        let black = vec![0, 0, 0];
        assert_eq!(average_luminance(&black), 0.0);

        // Contrato con buffer vacío: 0.0 (no hay píxeles que promediar).
        assert_eq!(average_luminance(&[]), 0.0);
    }

    #[test]
    fn average_luminance_mid_gray() {
        let mid = vec![128, 128, 128];
        assert!((average_luminance(&mid) - 128.0 / 255.0).abs() < 1e-6);
    }

    #[test]
    fn meets_threshold_zero_always_true() {
        assert!(meets_threshold(&[0, 0, 0], 0.0));
        assert!(meets_threshold(&[255, 255, 255], 0.0));
        assert!(meets_threshold(&[], 0.0));
    }

    #[test]
    fn meets_threshold_compares_strictly() {
        let dark = vec![50, 50, 50];
        let bright = vec![200, 200, 200];
        assert!(!meets_threshold(&dark, 0.5));
        assert!(meets_threshold(&bright, 0.5));

        // La comparación es estricta (>): luminancia exactamente igual al
        // umbral no cumple (una imagen blanca pura tiene luminancia 1.0).
        let white = vec![255, 255, 255];
        assert!(!meets_threshold(&white, 1.0));
    }

    #[test]
    fn invert_two_tone_channel_preserves_range() {
        // Canal R con dos tonos (0 y 255) se invierte manteniendo el rango;
        // G y B uniformes no cambian.
        let rgb = vec![0, 100, 100, 255, 100, 100];
        let out = invert_colors_preserving_range(&rgb, 2, 1);
        assert_eq!(out, vec![255, 100, 100, 0, 100, 100]);
    }

    #[test]
    fn invert_preserves_channel_min_max_range() {
        // R con rango 10..200: los extremos se intercambian y el rango se
        // conserva; G y B uniformes en 0 quedan sin cambios.
        let rgb = vec![10, 0, 0, 200, 0, 0];
        let out = invert_colors_preserving_range(&rgb, 2, 1);
        assert_eq!(out[0], 200);
        assert_eq!(out[3], 10);
        assert_eq!(out[1], 0);
        assert_eq!(out[4], 0);
    }

    #[test]
    fn invert_uniform_image_is_unchanged() {
        // Canales sin contraste (uniformes) se dejan intactos.
        let rgb = vec![42, 99, 200, 42, 99, 200];
        let out = invert_colors_preserving_range(&rgb, 2, 1);
        assert_eq!(out, rgb);
    }

    #[test]
    fn invert_empty_buffer_returns_empty() {
        // Contrato: buffer vacío con dimensiones 0x0 produce salida vacía.
        let out = invert_colors_preserving_range(&[], 0, 0);
        assert!(out.is_empty());
    }

    // ------------------------------------------------------------------
    // Tests de configuración y precedencia
    // ------------------------------------------------------------------

    static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Crea un directorio temporal único por test y lo limpia al final.
    fn test_dir(tag: &str) -> PathBuf {
        let seq = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "cbzforge-unit-{}-{}-{}",
            tag,
            std::process::id(),
            seq
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn load_config_missing_file_is_not_error() {
        // Un archivo de configuración por defecto ausente NO es un error:
        // se devuelve None y se usan los defaults.
        let dir = test_dir("cfg-missing");
        let missing = dir.join("no-existe.toml");
        assert!(load_config(&missing).unwrap().is_none());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_config_empty_file_has_all_none() {
        let dir = test_dir("cfg-empty");
        let path = dir.join("cbzforge.toml");
        fs::write(&path, "").unwrap();
        let cfg = load_config(&path).unwrap().unwrap();
        assert_eq!(cfg, Config::default());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_config_parses_values_and_aliases() {
        let dir = test_dir("cfg-valid");
        let path = dir.join("cbzforge.toml");
        fs::write(
            &path,
            "dpi = 300\nquality = 80\nkeep-pdf = true\ndelete_pdf = false\ninvert-pages = [1, 3]\ninvert-threshold = 0.4\nmax_retries = 5\n",
        )
        .unwrap();
        let cfg = load_config(&path).unwrap().unwrap();
        assert_eq!(cfg.dpi, Some(300));
        assert_eq!(cfg.quality, Some(80));
        assert_eq!(cfg.keep_pdf, Some(true)); // alias con guion "keep-pdf"
        assert_eq!(cfg.delete_pdf, Some(false)); // alias "delete-pdf" / clave con underscore
        assert_eq!(cfg.invert_pages, Some(vec![1, 3]));
        assert_eq!(cfg.invert_threshold, Some(0.4));
        assert_eq!(cfg.max_retries, Some(5));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_config_invalid_toml_is_error() {
        let dir = test_dir("cfg-invalid");
        let path = dir.join("cbzforge.toml");
        // Valor con tipo equivocado.
        fs::write(&path, "dpi = \"no-es-un-numero\"\n").unwrap();
        assert!(load_config(&path).is_err());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_config_ignores_unknown_keys() {
        // Comportamiento actual: serde ignora claves no declaradas (no hay
        // deny_unknown_fields). Un typo en el TOML pasa desapercibido; si se
        // quiere endurecer.
        let dir = test_dir("cfg-unknown");
        let path = dir.join("cbzforge.toml");
        fs::write(&path, "clave-desconocida = 1\ndpi = 300\n").unwrap();
        let cfg = load_config(&path).unwrap().unwrap();
        assert_eq!(cfg.dpi, Some(300));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn dpi_config_missing_file_is_empty() {
        let dir = test_dir("dpi-missing");
        let map = parse_dpi_config(&dir.join("no-existe.txt")).unwrap();
        assert!(map.is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn dpi_config_parses_comments_and_entries() {
        let dir = test_dir("dpi-valid");
        let path = dir.join("dpi.txt");
        fs::write(&path, "# comentario\n\nlibro.pdf=300\n  otro.pdf = 150  \nsin-igual\n").unwrap();
        let map = parse_dpi_config(&path).unwrap();
        assert_eq!(map.get("libro.pdf"), Some(&300));
        assert_eq!(map.get("otro.pdf"), Some(&150));
        assert_eq!(map.len(), 2); // líneas sin '=' se ignoran
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn dpi_config_rejects_invalid_values() {
        let dir = test_dir("dpi-invalid");
        let path = dir.join("dpi.txt");
        fs::write(&path, "libro.pdf=0\n").unwrap();
        assert!(parse_dpi_config(&path).is_err()); // DPI 0 es inválido
        fs::write(&path, "libro.pdf=abc\n").unwrap();
        assert!(parse_dpi_config(&path).is_err()); // DPI no numérico
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_uses_defaults_when_nothing_else() {
        let s = resolve_settings(&Args::default(), None);
        assert_eq!(s.dpi, 200);
        assert_eq!(s.quality, 90);
        assert_eq!(s.workers, 4);
        assert_eq!(s.invert_threshold, 0.0);
        assert_eq!(s.brightness, 0.0);
        assert_eq!(s.contrast, 1.0);
        assert_eq!(s.gamma, 1.0);
        assert_eq!(s.max_retries, 3);
        assert!(!s.keep_pdf && !s.delete_pdf && !s.invert && !s.grayscale);
        assert!(s.threshold.is_none());
        assert!(s.invert_pages.is_empty());
    }

    #[test]
    fn resolve_toml_overrides_defaults() {
        let cfg = Config {
            dpi: Some(300),
            quality: Some(50),
            workers: Some(2),
            invert: Some(true),
            grayscale: Some(true),
            threshold: Some(200),
            ..Default::default()
        };
        let s = resolve_settings(&Args::default(), Some(&cfg));
        assert_eq!(s.dpi, 300);
        assert_eq!(s.quality, 50);
        assert_eq!(s.workers, 2);
        assert!(s.invert);
        assert!(s.grayscale);
        assert_eq!(s.threshold, Some(200));
    }

    #[test]
    fn resolve_cli_overrides_toml() {
        let cfg = Config {
            dpi: Some(300),
            invert_pages: Some(vec![1, 2]),
            ..Default::default()
        };

        // CLI gana sobre TOML.
        let args = Args {
            dpi: Some(600),
            invert_pages: vec![7],
            ..Args::default()
        };
        let s = resolve_settings(&args, Some(&cfg));
        assert_eq!(s.dpi, 600);
        assert_eq!(s.invert_pages, vec![7]); // lista CLI no vacía gana

        // Lista CLI vacía (omitida) -> conserva el valor TOML.
        let args = Args {
            dpi: Some(600),
            ..Args::default()
        };
        let s = resolve_settings(&args, Some(&cfg));
        assert_eq!(s.invert_pages, vec![1, 2]);
    }

    #[test]
    fn resolve_boolean_flags_from_toml_and_cli() {
        // TOML puede activar los booleanos.
        let cfg = Config {
            keep_pdf: Some(true),
            delete_pdf: Some(true),
            invert: Some(true),
            ..Default::default()
        };
        let s = resolve_settings(&Args::default(), Some(&cfg));
        assert!(s.keep_pdf && s.delete_pdf && s.invert);

        // CLI también puede activarlos (sin TOML).
        let args = Args {
            delete_pdf: true,
            ..Args::default()
        };
        let s = resolve_settings(&args, None);
        assert!(s.delete_pdf && !s.keep_pdf);

        // Limitación conocida: un flag de CLI en falso no puede desactivar un
        // valor verdadero del TOML, porque el bool de Clap con default false
        // no distingue "omitido" de "explícito en falso".
        let args = Args::default();
        let s = resolve_settings(&args, Some(&cfg));
        assert!(s.keep_pdf);
    }
}
