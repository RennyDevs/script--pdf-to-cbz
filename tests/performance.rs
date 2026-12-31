//! Pruebas de rendimiento de CBZForge.
//!
//! Miden escenarios representativos y registran tiempo, throughput y una
//! aproximación de la memoria máxima del pipeline (bytes de JPEG en vuelo,
//! medidos por `cbzforge::conversion::stream`) más la RSS actual del proceso
//! cuando el sistema lo permite (Linux).
//!
//! Los resultados se AÑADEN a `perf.log` en la raíz del proyecto (el CWD de
//! `cargo test`) y se resumen por pantalla.
//!
//! Ejecución (los tests están `#[ignore]` porque tardan):
//!
//! ```bash
//! cargo test --release --test performance -- --ignored --nocapture
//! ```
//!
//! Escenarios:
//!
//! - `small_pdf`: PDF pequeño con pocas páginas (3) y 1 worker.
//! - `large_pdf`: PDF grande con muchas páginas (40) y 4 workers.
//! - `high_res`: páginas de alta resolución (600 DPI).
//! - `batch_small_pdfs`: lote de muchos PDFs pequeños (16 × 2 páginas).

mod common;

use cbzforge::Args;
use cbzforge::conversion::stream::{peak_inflight_bytes, reset_stream_metrics};
use common::{build_pdf, temp_dir};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Serializa los escenarios: comparten las métricas globales del pipeline y
/// los pools que crea `run`, así que no deben solaparse aunque `cargo test`
/// ejecute los tests en paralelo.
static PERF_LOCK: Mutex<()> = Mutex::new(());

/// Resultado de medir un escenario.
struct ScenarioResult {
    name: &'static str,
    pdfs: usize,
    pages: usize,
    dpi: u32,
    workers: usize,
    elapsed: Duration,
    exit_code: i32,
    peak_pipeline_bytes: usize,
    rss_bytes: Option<usize>,
    cbz_bytes: u64,
}

impl ScenarioResult {
    fn pages_per_second(&self) -> f64 {
        let secs = self.elapsed.as_secs_f64();
        if secs > 0.0 {
            self.pages as f64 / secs
        } else {
            0.0
        }
    }

    fn to_log_block(&self) -> String {
        let rss = match self.rss_bytes {
            Some(bytes) => format!("{}", bytes),
            None => "n/d".to_string(),
        };
        format!(
            "[{}] scenario={name} exit={exit}\n  pdfs={pdfs} pages={pages} dpi={dpi} workers={workers}\n  time={time:.3}s throughput={pps:.1} pages/s\n  peak_pipeline_bytes={peak} ({mib:.2} MiB)\n  rss_actual={rss}\n  cbz_bytes={cbz}\n",
            timestamp(),
            name = self.name,
            exit = self.exit_code,
            pdfs = self.pdfs,
            pages = self.pages,
            dpi = self.dpi,
            workers = self.workers,
            time = self.elapsed.as_secs_f64(),
            pps = self.pages_per_second(),
            peak = self.peak_pipeline_bytes,
            mib = self.peak_pipeline_bytes as f64 / (1024.0 * 1024.0),
            rss = rss,
            cbz = self.cbz_bytes,
        )
    }
}

/// Mide un escenario: convierte los PDFs de `input` (ruta o directorio) con
/// los ajustes dados, registra tiempo/memoria y añade el bloque al log.
fn measure(
    name: &'static str,
    input: &Path,
    pdfs: usize,
    pages: usize,
    dpi: u32,
    workers: usize,
    log_path: &Path,
) -> ScenarioResult {
    let _guard = PERF_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let out = temp_dir(&format!("perf-{name}")).join("salida");
    reset_stream_metrics();

    let start = Instant::now();
    let args = Args {
        input: Some(input.to_path_buf()),
        output: Some(out.clone()),
        dpi: Some(dpi),
        workers: Some(workers),
        // Configuración inexistente a propósito: el escenario no debe
        // verse influido por un cbzforge.toml del directorio.
        config: out.join("no-existe.toml"),
        ..Args::default()
    };
    let exit_code = cbzforge::run(&args)
        .expect("run() solo falla ante errores estructurales inesperados");
    let elapsed = start.elapsed();

    let peak_pipeline_bytes = peak_inflight_bytes();
    let rss_bytes = current_rss_bytes();
    let cbz_bytes = sum_cbz_bytes(&out);

    let result = ScenarioResult {
        name,
        pdfs,
        pages,
        dpi,
        workers,
        elapsed,
        exit_code,
        peak_pipeline_bytes,
        rss_bytes,
        cbz_bytes,
    };

    // Append al log básico de rendimiento (se conserva el histórico).
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .expect("abrir perf.log para añadir");
    log.write_all(result.to_log_block().as_bytes())
        .expect("escribir perf.log");

    println!(
        "📊 {name}: {pdfs} PDF(s), {pages} páginas, {dpi} DPI, {workers} workers \
         => {:.3}s ({:.1} páginas/s), pico pipeline {:.2} MiB, CBZ {} bytes, exit {exit_code}",
        result.elapsed.as_secs_f64(),
        result.pages_per_second(),
        peak_pipeline_bytes as f64 / (1024.0 * 1024.0),
        cbz_bytes,
    );
    assert_eq!(exit_code, 0, "el escenario {name} debe convertir sin errores");
    result
}

/// Suma el tamaño de todos los CBZ generados en `dir`.
fn sum_cbz_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "cbz") {
                total += fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    total
}

/// RSS actual del proceso en bytes, cuando el sistema lo expone.
///
/// En Linux se lee `/proc/self/statm` (campo de páginas residentes); el
/// tamaño de página se asume 4096 (x86_64/arm64). En el resto de sistemas
/// devuelve `None` y el log registra `n/d`: es una métrica aproximada y
/// portátil a propósito, sin dependencias nuevas.
fn current_rss_bytes() -> Option<usize> {
    #[cfg(target_os = "linux")]
    {
        let statm = fs::read_to_string("/proc/self/statm").ok()?;
        let resident_pages: usize = statm.split_whitespace().nth(1)?.parse().ok()?;
        Some(resident_pages * 4096)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Marca de tiempo UTC básica (`YYYY-MM-DDTHH:MM:SSZ`) sin dependencias
/// externas: segundos desde el epoch convertidos a calendario gregorio.
fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86400) as i64;
    let time_of_day = secs % 86400;
    let (h, min, s) = (time_of_day / 3600, (time_of_day % 3600) / 60, time_of_day % 60);

    // Algoritmo de Howard Hinnant para días->fecha (civil_from_days).
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if month <= 2 { y + 1 } else { y };

    format!("{y:04}-{month:02}-{d:02}T{h:02}:{min:02}:{s:02}Z")
}

/// Crea un directorio con `count` PDFs de `pages` páginas cada uno y
/// devuelve la ruta del directorio.
fn make_batch(dir: &Path, count: usize, pages: usize) -> PathBuf {
    let batch_dir = dir.join("lote");
    fs::create_dir_all(&batch_dir).unwrap();
    for i in 0..count {
        fs::write(
            batch_dir.join(format!("cap-{:02}.pdf", i + 1)),
            build_pdf(pages, Some((180, 180, 180))),
        )
        .unwrap();
    }
    batch_dir
}

fn log_path() -> PathBuf {
    // `cargo test` ejecuta con CWD = raíz del paquete: el log queda allí.
    PathBuf::from("perf.log")
}

// ---------------------------------------------------------------------------
// Escenarios (fase 5.1: medir antes de cambiar)
// ---------------------------------------------------------------------------

/// PDF pequeño con pocas páginas: caso base de latencia fija (apertura,
/// primer render, escritura).
#[test]
#[ignore = "prueba de rendimiento: ejecutar con --release y --ignored"]
fn perf_small_pdf() {
    let dir = temp_dir("perf-small");
    let pdf = dir.join("small.pdf");
    fs::write(&pdf, build_pdf(3, None)).unwrap();

    let result = measure("small_pdf", &pdf, 1, 3, 150, 1, &log_path());
    assert!(result.cbz_bytes > 0, "el CBZ generado no está vacío");
    fs::remove_dir_all(&dir).ok();
}

/// PDF grande con muchas páginas: ejerce la cola acotada (capacidad 8 con
/// workers=4) y el throughput sostenido.
///
/// Para acotar el pico sin depender del tamaño de cada JPEG se calibra antes
/// con una página suelta: el pico de un PDF de 1 página es exactamente el
/// tamaño de un JPEG de esta página. Los documentos de 40 y 80 páginas no
/// deben retener más de ~(capacidad + 1) de esos JPEG, y el pico NO debe
/// duplicarse al duplicar las páginas (con la estrategia anterior —acumular
/// todas las páginas antes de escribir— sí lo habría hecho).
#[test]
#[ignore = "prueba de rendimiento: ejecutar con --release y --ignored"]
fn perf_large_pdf() {
    let dir = temp_dir("perf-large");
    let fill = Some((128, 128, 128));

    // Calibración: JPEG de una página con el mismo contenido y DPI.
    let calib_pdf = dir.join("calib.pdf");
    fs::write(&calib_pdf, build_pdf(1, fill)).unwrap();
    let calib_out = dir.join("calib-salida");
    reset_stream_metrics();
    let code = cbzforge::run(&Args {
        input: Some(calib_pdf.clone()),
        output: Some(calib_out.clone()),
        dpi: Some(200),
        workers: Some(4),
        config: calib_out.join("no-existe.toml"),
        ..Args::default()
    })
    .expect("run()");
    assert_eq!(code, 0, "la calibración debe convertir: {code}");
    let one_page_jpeg = peak_inflight_bytes();
    assert!(one_page_jpeg > 0, "la calibración midió 0 bytes");

    // Medición 1: 40 páginas con la misma capacidad (8).
    let pdf40 = dir.join("large.pdf");
    fs::write(&pdf40, build_pdf(40, fill)).unwrap();
    let r40 = measure("large_pdf", &pdf40, 1, 40, 200, 4, &log_path());
    assert!(r40.cbz_bytes > 0);

    // Con capacidad 8, como mucho ~9 JPEG en vuelo a la vez (8 de ventana +
    // solape). El pico NO debe crecer con las 40 páginas del documento.
    let limit = one_page_jpeg * 9;
    assert!(
        r40.peak_pipeline_bytes <= limit,
        "pico {} bytes supera el límite acotado de {limit} bytes \
         (1 página ≈ {} bytes)",
        r40.peak_pipeline_bytes,
        one_page_jpeg
    );

    // Medición 2: el mismo documento con 80 páginas. La ventana se satura en
    // la misma capacidad, así que el pico no debe duplicarse respecto al caso
    // de 40 páginas (crecimiento sublineal: criterio de aceptación 5).
    let pdf80 = dir.join("large80.pdf");
    fs::write(&pdf80, build_pdf(80, fill)).unwrap();
    let r80 = measure("large_pdf_80pages", &pdf80, 1, 80, 200, 4, &log_path());
    assert!(r80.cbz_bytes > 0);
    assert!(
        r80.peak_pipeline_bytes <= limit,
        "pico de 80 páginas {} bytes supera el límite acotado de {limit} bytes",
        r80.peak_pipeline_bytes
    );
    assert!(
        r80.peak_pipeline_bytes <= 2 * r40.peak_pipeline_bytes + one_page_jpeg,
        "el pico no debe crecer linealmente con las páginas: \
         40p = {} bytes, 80p = {} bytes",
        r40.peak_pipeline_bytes,
        r80.peak_pipeline_bytes
    );
    println!(
        "   ↳ pico acotado y sublineal: 40p = {} bytes, 80p = {} bytes \
         (1 página ≈ {} bytes, capacidad 8)",
        r40.peak_pipeline_bytes,
        r80.peak_pipeline_bytes,
        one_page_jpeg
    );
    fs::remove_dir_all(&dir).ok();
}

/// Páginas de alta resolución (600 DPI): cada página ocupa decenas de MB en
/// el pipeline; la ventana acotada es la que evita retenerlas todas.
#[test]
#[ignore = "prueba de rendimiento: ejecutar con --release y --ignored"]
fn perf_high_resolution_pages() {
    let dir = temp_dir("perf-hires");
    let pdf = dir.join("hires.pdf");
    fs::write(&pdf, build_pdf(4, Some((60, 60, 60)))).unwrap();

    let result = measure("high_res", &pdf, 1, 4, 600, 4, &log_path());
    assert!(result.cbz_bytes > 0);
    fs::remove_dir_all(&dir).ok();
}

/// Lote de muchos PDFs pequeños: el paralelismo por PDF del `batch_pool`
/// domina; cada PDF contribuye con 1-2 páginas al pool de renderizado.
#[test]
#[ignore = "prueba de rendimiento: ejecutar con --release y --ignored"]
fn perf_batch_of_small_pdfs() {
    let dir = temp_dir("perf-batch");
    let batch = make_batch(&dir, 16, 2);

    let result = measure("batch_small_pdfs", &batch, 16, 32, 150, 4, &log_path());
    assert!(result.cbz_bytes > 0);
    fs::remove_dir_all(&dir).ok();
}
