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
    Config, ConversionSettings, EffectiveSettings, ImageFilters, InversionSettings,
    RuntimeSettings, load_config, parse_dpi_config, resolve_settings, validate_settings,
};
pub use conversion::{
    archive::{temp_cbz_path, CbzArchiveWriter},
    pipeline::pdf_to_cbz,
    stream::{page_capacity, peak_inflight_bytes, reset_stream_metrics, stream_pdf_to_writer},
};
pub use discovery::{detect_output_collisions, find_pdfs, find_pdfs_glob, validate_pdf_magic};
pub use image::filters::{
    adjust_brightness_contrast_gamma, average_luminance, binarize, invert_colors_preserving_range,
    meets_threshold, to_grayscale,
};
pub use reporting::{
    create_global_bar, print_batch_header, print_no_pdfs, print_summary, print_walk_errors,
    write_error_report,
};

use crate::error::Result as DomainResult;
use anyhow::Result;
use indicatif::MultiProgress;
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use rayon::ThreadPoolBuilder;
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
            eprintln!("⚠️  No se pudo leer el archivo de configuración: {}", e.full_message());
            None
        }
    };

    // Resolución de valores efectivos: CLI > TOML > valor por defecto. Las
    // combinaciones contradictorias (keep-pdf con delete-pdf, --invert con
    // --no-invert, etc.) son errores aquí. La política destructiva es
    // explícita: los PDFs se conservan por defecto y la eliminación requiere
    // permiso (--delete-pdf); keep-pdf es obsoleto (no-op).
    let settings = match resolve_settings(args, config.as_ref()) {
        Ok(settings) => settings,
        Err(e) => {
            eprintln!("❌ {}", e.full_message());
            return Ok(1);
        }
    };

    // validar todos los valores efectivos (CLI > TOML > defaults) antes
    // de crear directorios o procesar archivos. Un valor inválido termina con
    // código de salida no cero y un mensaje claro.
    if let Err(e) = validate_settings(&settings) {
        eprintln!("❌ Configuración inválida: {}", e.full_message());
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

    // Si la entrada contiene comodines de shell (*, ?, [) y --no-glob no
    // está activo, se interpreta como patrón glob en vez de ruta literal.
    let raw_input = input_path.to_string_lossy().into_owned();
    let has_wildcards =
        raw_input.contains('*') || raw_input.contains('?') || raw_input.contains('[');

    // errores de recorrido y lectura explícitos, extensión .pdf sin
    // distinguir mayúsculas/minúsculas y orden determinista.
    let (pdfs, walk_errors) = if has_wildcards && !args.no_glob {
        match find_pdfs_glob(&raw_input) {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("❌ {}", e.full_message());
                return Ok(1);
            }
        }
    } else {
        match find_pdfs(&input_path) {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("❌ {}", e.full_message());
                return Ok(1);
            }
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
        eprintln!("❌ {}", e.full_message());
        return Ok(1);
    }

    print_batch_header(
        total,
        settings.conversion.dpi,
        settings.conversion.quality,
        settings.runtime.workers,
    );

    // barra de progreso global (PDFs completados).
    let progress = MultiProgress::new();
    let global_bar = create_global_bar(total, &progress);

    // Estrategia de paralelismo: dos pools explícitos de `--workers` hilos
    // cada uno, en vez del pool global de Rayon:
    //
    // - `batch_pool`: coordina la conversión de los PDFs del lote en
    //   paralelo (un PDF por hilo); su hilo ejecuta además el consumidor
    //   que escribe el CBZ.
    // - `render_pool`: renderiza las páginas. Al ser compartido por todos
    //   los PDFs del lote, `--workers` es el presupuesto global de hilos de
    //   renderizado (no se crean pools redundantes por PDF) y la memoria del
    //   pipeline queda acotada (ver `conversion::stream`).
    //
    // Los hilos del consumidor/escritura y del renderizado solapan trabajo:
    // en régimen el programa usa hasta ~2×workers hilos activos más un hilo
    // productor por PDF en curso (que queda aparcado esperando su pool).
    let batch_pool = match build_pool("coordinación de PDFs", settings.runtime.workers) {
        Some(pool) => pool,
        None => return Ok(1),
    };
    let render_pool = match build_pool("renderizado de páginas", settings.runtime.workers) {
        Some(pool) => pool,
        None => return Ok(1),
    };

    // Leer configuración de DPI por archivo si se proporciona.
    let dpi_config = match args.dpi_config.as_ref() {
        Some(p) => match parse_dpi_config(p.as_path()) {
            Ok(map) => Some(map),
            Err(e) => {
                eprintln!("⚠️  No se pudo leer el archivo de configuración de DPI: {}", e.full_message());
                None
            }
        },
        None => None,
    };

    // Conservar las rutas para el procesamiento secuencial de resultados.
    let pdf_paths: Vec<PathBuf> = pdfs.clone();

    // `had_errors` es verdadero si al menos una conversión falló o hubo
    // errores de recorrido; en ese caso el proceso termina con código no cero.
    let had_errors = batch_pool
        .install(|| {
            let results: Vec<DomainResult<bool>> = pdfs
                .into_par_iter()
                .map(|pdf| {
                    // --- Validación temprana de magic bytes %PDF ---
                    if let Err(e) = validate_pdf_magic(&pdf) {
                        let message = e.full_message();
                        progress.suspend(|| eprintln!("❌ {}", message));
                        return Err(e);
                    }

                    let dpi_override = dpi_config.as_ref().and_then(|map| {
                        pdf.file_name()
                            .and_then(|n| n.to_str())
                            .and_then(|name| map.get(name).copied())
                    });
                    match pdf_to_cbz(
                        &pdf,
                        &output_dir,
                        &settings.conversion,
                        &settings.runtime,
                        dpi_override,
                        &progress,
                        &render_pool,
                    ) {
                        Ok(success) => Ok(success),
                        Err(error) => {
                            let message = error.full_message();
                            let display = pdf.display().to_string();
                            progress
                                .suspend(|| eprintln!("❌ Error procesando {}: {}", display, message));
                            Err(error)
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
                    Err(error) => errors.push((pdf.clone(), error.full_message())),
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

/// Construye un pool de Rayon con `threads` hilos.
///
/// Devuelve `None` (con un mensaje en stderr) si el sistema no permite crear
/// el pool; el llamante debe terminar con código de salida no cero.
fn build_pool(name: &str, threads: usize) -> Option<rayon::ThreadPool> {
    match ThreadPoolBuilder::new().num_threads(threads).build() {
        Ok(pool) => Some(pool),
        Err(e) => {
            eprintln!(
                "❌ No se pudo crear el pool de {name} ({threads} workers): {e}"
            );
            None
        }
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
    use crate::conversion::pipeline::retry_operation;
    use crate::error::{AppError, ErrorKind};
    use std::cell::{Cell, RefCell};
    use std::collections::HashSet;
    use std::fs;
    use std::path::{Path, PathBuf};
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
    // Tests de descubrimiento por glob
    // ------------------------------------------------------------------

    /// Crea un archivo (con magic bytes de PDF) en `path`, creando los
    /// directorios padre que falten.
    fn write_pdf_file(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"%PDF-1.4\n").unwrap();
    }

    #[test]
    fn glob_star_matches_pdf_files_only() {
        let dir = test_dir("glob-star");
        write_pdf_file(&dir.join("cap1.pdf"));
        write_pdf_file(&dir.join("cap2.PDF"));
        write_pdf_file(&dir.join("nota.txt"));

        let (pdfs, errors) = find_pdfs_glob(&format!("{}/*cap*", dir.display())).unwrap();
        assert!(errors.is_empty());
        // nota.txt se ignora; cap2.PDF entra porque la extensión no
        // distingue mayúsculas.
        assert_eq!(pdfs, vec![dir.join("cap1.pdf"), dir.join("cap2.PDF")]);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn glob_recurses_into_matched_directories() {
        let dir = test_dir("glob-recursion");
        write_pdf_file(&dir.join("cap1.pdf"));
        write_pdf_file(&dir.join("sub").join("cap3.pdf"));
        write_pdf_file(&dir.join("sub").join("nota.txt"));

        // El comodín también casa el directorio `sub`: se recursa dentro y
        // se toman solo sus PDFs.
        let (pdfs, errors) = find_pdfs_glob(&format!("{}/*", dir.display())).unwrap();
        assert!(errors.is_empty());
        assert_eq!(
            pdfs,
            vec![dir.join("cap1.pdf"), dir.join("sub").join("cap3.pdf")]
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn glob_question_mark_and_char_class() {
        let dir = test_dir("glob-classes");
        write_pdf_file(&dir.join("vol1.pdf"));
        write_pdf_file(&dir.join("vol2.pdf"));
        write_pdf_file(&dir.join("vol10.pdf"));

        // `?` casa exactamente un carácter: vol10.pdf queda fuera.
        let (pdfs, _) = find_pdfs_glob(&format!("{}/vol?.pdf", dir.display())).unwrap();
        assert_eq!(pdfs, vec![dir.join("vol1.pdf"), dir.join("vol2.pdf")]);

        // Clase de caracteres con enumeración.
        let (pdfs, _) = find_pdfs_glob(&format!("{}/vol[12].pdf", dir.display())).unwrap();
        assert_eq!(pdfs, vec![dir.join("vol1.pdf"), dir.join("vol2.pdf")]);

        // Clase negada: ningún archivo coincide.
        let (pdfs, errors) =
            find_pdfs_glob(&format!("{}/vol[!12].pdf", dir.display())).unwrap();
        assert!(pdfs.is_empty());
        assert!(errors.is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn glob_wildcards_in_directory_components() {
        let dir = test_dir("glob-dircomp");
        write_pdf_file(&dir.join("capeta1").join("cap-01.pdf"));
        write_pdf_file(&dir.join("capeta2").join("otro.pdf"));

        // Los comodines también valen para componentes de directorio.
        let (pdfs, errors) =
            find_pdfs_glob(&format!("{}/capeta*/*cap*", dir.display())).unwrap();
        assert!(errors.is_empty());
        assert_eq!(pdfs, vec![dir.join("capeta1").join("cap-01.pdf")]);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn glob_invalid_pattern_is_config_error() {
        // Corchete sin cerrar: error de configuración, no de E/S.
        let err = find_pdfs_glob("abc[def").unwrap_err();
        assert_eq!(err.kind, ErrorKind::Config);
        assert!(err.to_string().contains("abc[def"));
    }

    #[test]
    fn glob_no_matches_returns_empty_list() {
        let dir = test_dir("glob-nomatch");
        write_pdf_file(&dir.join("cap1.pdf"));
        let (pdfs, errors) = find_pdfs_glob(&format!("{}/*nada*", dir.display())).unwrap();
        assert!(pdfs.is_empty());
        assert!(errors.is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    // ------------------------------------------------------------------
    // Tests de validación de configuración
    // ------------------------------------------------------------------

    fn valid_settings() -> EffectiveSettings {
        resolve_settings(&Args::default(), None).expect("los defaults son válidos")
    }

    #[test]
    fn defaults_pass_validation() {
        assert!(validate_settings(&valid_settings()).is_ok());
    }

    #[test]
    fn zero_dpi_rejected() {
        let mut s = valid_settings();
        s.conversion.dpi = 0;
        assert!(validate_settings(&s).is_err());
    }

    #[test]
    fn quality_out_of_range_rejected() {
        for bad in [0u8, 101, 255] {
            let mut s = valid_settings();
            s.conversion.quality = bad;
            assert!(validate_settings(&s).is_err(), "quality={bad}");
        }
        let mut s = valid_settings();
        s.conversion.quality = 1;
        assert!(validate_settings(&s).is_ok());
        s.conversion.quality = 100;
        assert!(validate_settings(&s).is_ok());
    }

    #[test]
    fn zero_workers_rejected() {
        let mut s = valid_settings();
        s.runtime.workers = 0;
        assert!(validate_settings(&s).is_err());
    }

    #[test]
    fn brightness_bounds_rejected() {
        for bad in [-100.1f32, 100.1, f32::NAN] {
            let mut s = valid_settings();
            s.conversion.filters.brightness = bad;
            assert!(validate_settings(&s).is_err(), "brightness={bad}");
        }
        let mut s = valid_settings();
        s.conversion.filters.brightness = 100.0;
        assert!(validate_settings(&s).is_ok());
        s.conversion.filters.brightness = -100.0;
        assert!(validate_settings(&s).is_ok());
    }

    #[test]
    fn contrast_and_gamma_must_be_positive() {
        for bad in [0.0f32, -1.0, f32::NAN] {
            let mut s = valid_settings();
            s.conversion.filters.contrast = bad;
            assert!(validate_settings(&s).is_err(), "contrast={bad}");
            let mut s = valid_settings();
            s.conversion.filters.gamma = bad;
            assert!(validate_settings(&s).is_err(), "gamma={bad}");
        }
    }

    #[test]
    fn invert_threshold_bounds_rejected() {
        for bad in [-0.1f32, 1.1, f32::NAN] {
            let mut s = valid_settings();
            s.conversion.inversion.luminance_threshold = bad;
            assert!(validate_settings(&s).is_err(), "threshold={bad}");
        }
        let mut s = valid_settings();
        s.conversion.inversion.luminance_threshold = 0.0;
        assert!(validate_settings(&s).is_ok());
        s.conversion.inversion.luminance_threshold = 1.0;
        assert!(validate_settings(&s).is_ok());
    }

    #[test]
    fn invert_pages_are_one_indexed() {
        let mut s = valid_settings();
        s.conversion.inversion.pages = HashSet::from([1, 3, 5]);
        assert!(validate_settings(&s).is_ok());
        s.conversion.inversion.pages = HashSet::from([0]);
        assert!(validate_settings(&s).is_err());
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
    fn load_config_rejects_unknown_keys() {
        // deny_unknown_fields: un typo en el TOML produce un error de parseo
        // explícito en lugar de ignorarse en silencio.
        let dir = test_dir("cfg-unknown");
        let path = dir.join("cbzforge.toml");
        fs::write(&path, "clave-desconocida = 1\ndpi = 300\n").unwrap();
        let err = load_config(&path).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Config);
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
        let s = resolve_settings(&Args::default(), None).unwrap();
        assert_eq!(s.conversion.dpi, 200);
        assert_eq!(s.conversion.quality, 90);
        assert_eq!(s.runtime.workers, 4);
        assert_eq!(s.conversion.inversion.luminance_threshold, 0.0);
        assert_eq!(s.conversion.filters.brightness, 0.0);
        assert_eq!(s.conversion.filters.contrast, 1.0);
        assert_eq!(s.conversion.filters.gamma, 1.0);
        assert_eq!(s.runtime.max_retries, 3);
        assert!(!s.runtime.keep_pdf && !s.runtime.delete_pdf);
        assert!(!s.conversion.inversion.enabled && !s.conversion.filters.grayscale);
        assert!(s.conversion.filters.threshold.is_none());
        assert!(s.conversion.inversion.pages.is_empty());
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
        let s = resolve_settings(&Args::default(), Some(&cfg)).unwrap();
        assert_eq!(s.conversion.dpi, 300);
        assert_eq!(s.conversion.quality, 50);
        assert_eq!(s.runtime.workers, 2);
        assert!(s.conversion.inversion.enabled);
        assert!(s.conversion.filters.grayscale);
        assert_eq!(s.conversion.filters.threshold, Some(200));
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
        let s = resolve_settings(&args, Some(&cfg)).unwrap();
        assert_eq!(s.conversion.dpi, 600);
        assert_eq!(s.conversion.inversion.pages, HashSet::from([7])); // lista CLI no vacía gana

        // Lista CLI vacía (omitida) -> conserva el valor TOML.
        let args = Args {
            dpi: Some(600),
            ..Args::default()
        };
        let s = resolve_settings(&args, Some(&cfg)).unwrap();
        assert_eq!(s.conversion.inversion.pages, HashSet::from([1, 2]));
    }

    #[test]
    fn resolve_boolean_flags_from_toml_and_cli() {
        // TOML puede activar los booleanos.
        let cfg = Config {
            delete_pdf: Some(true),
            invert: Some(true),
            ..Default::default()
        };
        let s = resolve_settings(&Args::default(), Some(&cfg)).unwrap();
        assert!(s.runtime.delete_pdf && s.conversion.inversion.enabled);

        // CLI también puede activarlos (sin TOML).
        let args = Args {
            delete_pdf: true,
            ..Args::default()
        };
        let s = resolve_settings(&args, None).unwrap();
        assert!(s.runtime.delete_pdf && !s.runtime.keep_pdf);
    }

    #[test]
    fn resolve_no_flags_override_toml_booleans() {
        // La negación explícita de la CLI desactiva un valor verdadero del
        // TOML: precedencia completa CLI explícito > TOML > default.
        let cfg = Config {
            invert: Some(true),
            grayscale: Some(true),
            delete_pdf: Some(true),
            ..Default::default()
        };
        let args = Args {
            no_invert: true,
            no_grayscale: true,
            no_delete_pdf: true,
            ..Args::default()
        };
        let s = resolve_settings(&args, Some(&cfg)).unwrap();
        assert!(!s.conversion.inversion.enabled);
        assert!(!s.conversion.filters.grayscale);
        assert!(!s.runtime.delete_pdf);
    }

    #[test]
    fn resolve_contradictory_flags_are_errors() {
        // --invert con --no-invert.
        let args = Args {
            invert: true,
            no_invert: true,
            ..Args::default()
        };
        let err = resolve_settings(&args, None).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Config);
        assert!(err.to_string().contains("contradictoria"));

        // keep-pdf con delete-pdf (ambos en CLI).
        let args = Args {
            keep_pdf: true,
            delete_pdf: true,
            ..Args::default()
        };
        assert!(resolve_settings(&args, None).is_err());

        // keep-pdf del TOML con delete-pdf de la CLI.
        let cfg = Config {
            keep_pdf: Some(true),
            ..Default::default()
        };
        let args = Args {
            delete_pdf: true,
            ..Args::default()
        };
        assert!(resolve_settings(&args, Some(&cfg)).is_err());

        // --no-keep-pdf cancela el keep-pdf del TOML y permite --delete-pdf.
        let args = Args {
            no_keep_pdf: true,
            delete_pdf: true,
            ..Args::default()
        };
        let s = resolve_settings(&args, Some(&cfg)).unwrap();
        assert!(!s.runtime.keep_pdf && s.runtime.delete_pdf);
    }

    // ------------------------------------------------------------------
    // Tests de errores de dominio y reintentos
    // ------------------------------------------------------------------

    #[test]
    fn error_kind_retryability_classification() {
        // Solo los errores transitorios/IO se reintentan; el resto es
        // determinista y no debe repetirse.
        assert!(!ErrorKind::Config.is_retryable());
        assert!(!ErrorKind::Pdf.is_retryable());
        assert!(!ErrorKind::Encoding.is_retryable());
        assert!(!ErrorKind::Archive.is_retryable());
        assert!(!ErrorKind::Collision.is_retryable());
        assert!(ErrorKind::Io.is_retryable());
        assert!(ErrorKind::Transient.is_retryable());
    }

    #[test]
    fn app_error_keeps_context_and_source_chain() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "no existe");
        let err = AppError::with_source(ErrorKind::Io, io_err, "Leer archivo.pdf");
        // Display es el contexto legible; full_message añade la cadena.
        assert_eq!(err.to_string(), "Leer archivo.pdf");
        let full = err.full_message();
        assert!(full.contains("Leer archivo.pdf"));
        assert!(full.contains("no existe"));
    }

    #[test]
    fn retry_operation_does_not_retry_permanent_errors() {
        let calls = Cell::new(0);
        let retries = Cell::new(0);
        let result: std::result::Result<(), AppError> = retry_operation(
            3,
            |_| {
                calls.set(calls.get() + 1);
                Err(AppError::new(ErrorKind::Pdf, "PDF inválido"))
            },
            |_, _, _| retries.set(retries.get() + 1),
        );
        assert!(result.is_err());
        assert_eq!(calls.get(), 1, "un error permanente no se reintenta");
        assert_eq!(retries.get(), 0);
    }

    #[test]
    fn retry_operation_retries_recoverable_until_success() {
        let calls = Cell::new(0);
        let reported: RefCell<Vec<(usize, usize)>> = RefCell::new(Vec::new());
        let result: std::result::Result<u32, AppError> = retry_operation(
            3,
            |_| {
                let n = calls.get() + 1;
                calls.set(n);
                if n < 3 {
                    Err(AppError::new(ErrorKind::Io, "E/S transitorio"))
                } else {
                    Ok(42)
                }
            },
            |attempt, total, _| reported.borrow_mut().push((attempt, total)),
        );
        assert_eq!(result.unwrap(), 42);
        assert_eq!(calls.get(), 3);
        // Se informa intento actual y total (4 = max_retries + 1).
        assert_eq!(*reported.borrow(), vec![(1, 4), (2, 4)]);
    }

    #[test]
    fn retry_operation_exhausts_and_preserves_final_error() {
        let calls = Cell::new(0);
        let result: std::result::Result<(), AppError> = retry_operation(
            2,
            |_| {
                calls.set(calls.get() + 1);
                Err(AppError::new(
                    ErrorKind::Io,
                    format!("fallo intento {}", calls.get()),
                ))
            },
            |_, _, _| {},
        );
        let err = result.unwrap_err();
        assert_eq!(calls.get(), 3, "max_retries=2 => 3 intentos totales");
        // Se preserva el error final completo, no el primero.
        assert!(
            err.to_string().contains("fallo intento 3"),
            "error final preservado: {err}"
        );
    }

    #[test]
    fn retry_operation_zero_retries_is_single_attempt() {
        let calls = Cell::new(0);
        let result: std::result::Result<(), AppError> = retry_operation(
            0,
            |_| {
                calls.set(calls.get() + 1);
                Err(AppError::new(ErrorKind::Io, "E/S"))
            },
            |_, _, _| panic!("con max_retries=0 no debe reintentar"),
        );
        assert!(result.is_err());
        assert_eq!(calls.get(), 1);
    }
}
